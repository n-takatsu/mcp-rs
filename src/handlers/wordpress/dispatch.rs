//! ツールの名前から、それぞれのツールの処理へ振り分ける

use super::*;

impl WordPressHandler {
    /// ツール名に応じて各ツールを実行する。`call_tool`はこの結果を成功・
    /// 失敗を問わず監査ログに記録するため、各アーム内の`?`や`return`に
    /// よる早期リターンも監査を素通りしない（別メソッドに分けることで
    /// 構造的に保証する）。
    pub(super) async fn dispatch_tool(
        &self,
        mut params: ToolCallParams,
    ) -> Result<serde_json::Value, McpError> {
        // 一覧に出さなくなった、前の版のツールの名前（#926）。今のツールとして
        // 動かし、結果に、次の版でなくなることと、代わりのツールの使い方を
        // 書き添える
        let Some(renamed) = renamed_tool(&params.name) else {
            return self.dispatch_operation(operation_for(params)?).await;
        };
        let old = std::mem::replace(&mut params.name, renamed.current.to_string());
        let args = params.arguments.get_or_insert_with(HashMap::new);
        args.retain(|key, _| renamed.arguments.contains(&key.as_str()));
        // 前の版で必須だった引数が無ければ、代わりのツールの別の動き
        // （一覧等）にせず、前の版と同じく断る
        if let Some(missing) = renamed
            .required
            .iter()
            .find(|key| args.get(**key).is_none_or(|value| value.is_null()))
        {
            return Err(McpError::InvalidParams(format!("Missing {missing}")));
        }
        for (old_key, new_key) in renamed.renamed_arguments {
            if let Some(value) = args.remove(*old_key) {
                args.insert(new_key.to_string(), value);
            }
        }
        for (key, value) in renamed.fixed_arguments {
            args.insert(key.to_string(), value.json());
        }
        let mut result = self.dispatch_operation(operation_for(params)?).await?;
        let note = format!(
            "\n\nNote: the tool {old} will be removed in the next version of mcp-rs. {}",
            renamed.usage()
        );
        if let Some(text) = result["content"][0]["text"].as_str() {
            result["content"][0]["text"] = serde_json::json!(format!("{text}{note}"));
        }
        Ok(result)
    }

    /// もとの処理を、名前に応じて実行する。まとめたツール（#926）は、
    /// `operation_for`が、ここの名前と引数に直してから渡す
    async fn dispatch_operation(
        &self,
        params: ToolCallParams,
    ) -> Result<serde_json::Value, McpError> {
        match params.name.as_str() {
            "wordpress_health_check" => {
                info!("Performing WordPress health check...");
                let health = self.health_check().await;

                let status_emoji = if health.error_details.is_empty() {
                    "✅"
                } else {
                    "⚠️"
                };
                let status_text = if health.error_details.is_empty() {
                    "HEALTHY"
                } else {
                    "ISSUES DETECTED"
                };

                let mut report = format!(
                    "{} WordPress Health Check: {}\n\n",
                    status_emoji, status_text
                );

                // mcp-rs自身のバージョン（#434。詳しい状態はmcp_rs_status）
                report.push_str(&format!(
                    "🏷️ mcp-rs {} (call {} for details)\n",
                    env!("CARGO_PKG_VERSION"),
                    crate::mcp::STATUS_TOOL_NAME
                ));
                // ログのファイルのパスは、HTTPで認証していない呼び出し元には
                // 出さない（#543、`mcp_rs_status`と同じ）
                if crate::mcp::current_caller().is_some_and(|c| c.is_unauthenticated_remote()) {
                    report.push_str(
                        "📄 Log file: shown only to authenticated callers in HTTP mode\n\n",
                    );
                } else {
                    report.push_str(&format!("📄 Log file: {}\n\n", health.log_destination));
                }

                if let Some(site_info) = &health.site_info {
                    report.push_str(&format!(
                        "🌐 Site: {} ({})\n",
                        site_info.name, site_info.url
                    ));
                    report.push_str(&format!("📝 Description: {}\n\n", site_info.description));
                }

                report.push_str("📊 Health Status:\n");
                report.push_str(&format!(
                    "  • Site Accessible: {}\n",
                    if health.site_accessible { "✅" } else { "❌" }
                ));
                // サイトに届かなければ、REST API・サインインは試していない
                // （PR #713のレビュー）
                report.push_str(&format!(
                    "  • REST API Available: {}\n",
                    health_mark_after_reaching_site(&health, health.rest_api_available)
                ));
                report.push_str(&format!(
                    "  • Authentication Valid: {}\n",
                    health_mark_after_reaching_site(&health, health.authentication_valid)
                ));
                // サインインが通らなければ、権限・メディアは確かめていない
                // （#710。以前は❌と出し、失敗したように見えた）
                report.push_str(&format!(
                    "  • Permissions Adequate: {}\n",
                    health_mark_after_sign_in(&health, health.permissions_adequate)
                ));
                // メディアの読み取りだけを確かめる。アップロードの権限
                // （`upload_files`）は確かめていない（#759）
                report.push_str(&format!(
                    "  • Media Readable: {}\n",
                    health_mark_after_sign_in(&health, health.media_upload_possible)
                ));

                if !health.error_details.is_empty() {
                    report.push_str("\n🚨 Issues Found:\n");
                    for (i, error) in health.error_details.iter().enumerate() {
                        report.push_str(&format!("  {}. {}\n", i + 1, error));
                    }
                }

                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": report
                    }],
                    "isError": !health.error_details.is_empty()
                }))
            }
            "get_posts" => {
                let args = params.arguments.unwrap_or_default();
                // 投稿・固定ページ・カスタム投稿タイプ（#642）。`all`は、公開済みの
                // 投稿と固定ページの全部（#876。以前の`get_all_content`）
                let post_type = revision_post_type_arg(&args)?;
                if post_type == "all" {
                    if let Some(other) = args.keys().find(|key| *key != "post_type") {
                        return Err(McpError::InvalidParams(format!(
                            "post_type 'all' lists every published post and page, so it takes no other arguments (not {other}); list one post type to search, filter or read page by page"
                        )));
                    }
                    let (posts, pages) = self.get_all_content().await?;
                    let summary = |items: &[WordPressPost]| {
                        serde_json::to_string_pretty(&summarize_posts(items))
                            .unwrap_or_else(|_| "Failed to serialize the list".to_string())
                    };
                    return Ok(serde_json::json!({
                        "content": [{
                            "type": "text",
                            "text": format!(
                                "Found {} posts and {} pages:\nPosts:\n{}\nPages:\n{}",
                                posts.len(),
                                pages.len(),
                                summary(&posts),
                                summary(&pages)
                            )
                        }],
                        "isError": false
                    }));
                }
                let endpoint = self.post_type_endpoint(post_type).await?;
                // 固定ページには、カテゴリー・タグが無い。menu_orderで並べられる
                let query = post_list_query_arg(&args, post_type != "page")?;
                // その分類を持たない投稿タイプでは、WordPressは絞り込みを
                // 無視し、絞り込んでいない一覧を返す。書き込みと同じく、
                // 送る前に確かめる（#759）
                if post_type != "page" {
                    self.check_terms_taxonomies(
                        post_type,
                        None,
                        Some(&query.categories),
                        Some(&query.tags),
                        false,
                    )
                    .await?;
                }
                let (items, page) = self.list(&endpoint, &query).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": list_result_text(&endpoint, &items, page)
                    }],
                    "isError": false
                }))
            }
            "get_post" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let format = PostContentFormat::parse(args.get("format"))?;

                let post = self
                    .get_post(post_id, post_type, format == PostContentFormat::Raw)
                    .await?;

                // カテゴリ/タグIDを名前に解決する。一覧取得に失敗しても
                // get_post自体は失敗させず、数値IDのまま表示する。IDの無い
                // 分類（固定ページ等）は、サイト全体の一覧を取得しない（#759）
                let category_ids = post.categories.as_deref().unwrap_or_default();
                let categories_names = if category_ids.is_empty() {
                    Vec::new()
                } else {
                    match self.get_categories().await {
                        Ok(categories) => {
                            let id_to_name: HashMap<u64, String> = categories
                                .into_iter()
                                .filter_map(|c| c.id.map(|id| (id, c.name)))
                                .collect();
                            resolve_term_names(category_ids, &id_to_name)
                        }
                        Err(e) => {
                            warn!("Failed to resolve category names for get_post: {}", e);
                            category_ids.iter().map(|id| id.to_string()).collect()
                        }
                    }
                };
                let tag_ids = post.tags.as_deref().unwrap_or_default();
                let tags_names = if tag_ids.is_empty() {
                    Vec::new()
                } else {
                    match self.get_tags().await {
                        Ok(tags) => {
                            let id_to_name: HashMap<u64, String> = tags
                                .into_iter()
                                .filter_map(|t| t.id.map(|id| (id, t.name)))
                                .collect();
                            resolve_term_names(tag_ids, &id_to_name)
                        }
                        Err(e) => {
                            warn!("Failed to resolve tag names for get_post: {}", e);
                            tag_ids.iter().map(|id| id.to_string()).collect()
                        }
                    }
                };

                // アイキャッチ画像のURLを取得する。カテゴリ/タグ名と同じく、
                // 取得に失敗してもget_post自体は失敗させず、IDだけ表示する。
                let featured_media = match post.featured_media {
                    Some(media_id) if media_id > 0 => match self.get_media_item(media_id).await {
                        Ok(media) => {
                            featured_media_label(Some(media_id), media.source_url.as_deref())
                        }
                        Err(e) => {
                            warn!(
                                "Failed to resolve featured media {} for get_post: {}",
                                media_id, e
                            );
                            featured_media_label(Some(media_id), None)
                        }
                    },
                    other => featured_media_label(other, None),
                };

                // タイトルも本文と同じ形で返す（rawならHTMLエンティティ化
                // されていない原文）
                let title = post_content_for_display(&post.title, format);
                // 抜粋（#774）。抜粋に対応しない投稿タイプでは無い
                let excerpt = post
                    .excerpt
                    .as_ref()
                    .map(|excerpt| post_content_for_display(excerpt, format))
                    .unwrap_or_else(|| "(none)".to_string());
                // 本文のない投稿タイプ（#684）では、空の本文として見せない
                let content_body = match &post.content {
                    Some(content) => post_content_for_display(content, format),
                    None => "(none)".to_string(),
                };
                let mut note = match &post.content {
                    Some(_) => protected_content_note(&post),
                    None => Some(NO_CONTENT_FIELD_NOTE),
                }
                .map(|note| format!("Note: {}\n", note))
                .unwrap_or_default();
                // カスタム投稿タイプの、独自のタクソノミーの項目（#642）
                if !matches!(post_type, "post" | "page") {
                    if let Some(terms) = self.custom_terms_label(post_type, &post).await {
                        note = format!("Terms: {terms}\n{note}");
                    }
                }

                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Post Details:\nID: {}\nFormat: {}\nTitle: {}\nExcerpt: {}\nStatus: {}\nDate: {}\nSlug: {}\n{}Categories: {}\nTags: {}\nFeatured Media: {}\n{}Content:\n{}",
                            post.id.map(|id| id.to_string()).unwrap_or_else(|| "N/A".to_string()),
                            post_format_label(&post, format),
                            title,
                            excerpt,
                            post.status,
                            post_date_label(&post),
                            post_slug_label(&post),
                            // 確かめるURL（#836）
                            post_view_label(&post).map(|label| format!("{label}\n")).unwrap_or_default(),
                            categories_names.join(", "),
                            tags_names.join(", "),
                            featured_media,
                            note,
                            content_body
                        )
                    }],
                    "isError": false
                }))
            }
            "check_social_preview" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(positive_integer_id)
                    .ok_or_else(|| {
                        McpError::InvalidParams("post_id must be a positive integer".to_string())
                    })?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let text = self.check_social_preview(post_id, post_type).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_abilities" => {
                let args = params.arguments.unwrap_or_default();
                let name = if args.contains_key("name") {
                    Some(ability_name_arg(&args)?)
                } else {
                    None
                };
                let text_arg = |key: &str| -> Result<Option<String>, McpError> {
                    match args.get(key) {
                        None | Some(serde_json::Value::Null) => Ok(None),
                        Some(value) => value
                            .as_str()
                            .map(str::trim)
                            .filter(|s| {
                                !s.is_empty()
                                    && s.chars().all(|c| {
                                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
                                    })
                            })
                            .map(|s| Some(s.to_string()))
                            .ok_or_else(|| {
                                McpError::InvalidParams(format!(
                                    "{key} must be lowercase letters, digits and '-'"
                                ))
                            }),
                    }
                };
                let category = text_arg("category")?;
                let namespace = text_arg("namespace")?;
                let text = self
                    .get_abilities_text(name.as_deref(), category.as_deref(), namespace.as_deref())
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_ability_result" | "run_ability" => {
                let args = params.arguments.unwrap_or_default();
                let name = ability_name_arg(&args)?;
                let input = args.get("input").filter(|v| !v.is_null());
                let text = self
                    .execute_ability(&name, input, params.name == "get_ability_result")
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_rest_data" | "run_rest_request" => {
                let args = params.arguments.unwrap_or_default();
                let path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| McpError::InvalidParams("Missing path".to_string()))?;
                let method = if params.name == "get_rest_data" {
                    reqwest::Method::GET
                } else {
                    let method = args
                        .get("method")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| McpError::InvalidParams("Missing method".to_string()))?
                        .trim()
                        .to_ascii_uppercase();
                    match method.as_str() {
                        "POST" | "PUT" | "PATCH" | "DELETE" => {
                            reqwest::Method::from_bytes(method.as_bytes())
                                .map_err(|e| McpError::InvalidParams(e.to_string()))?
                        }
                        "GET" => {
                            return Err(McpError::InvalidParams(
                                "run_rest_request changes data: use get_rest_data for GET"
                                    .to_string(),
                            ))
                        }
                        _ => {
                            return Err(McpError::InvalidParams(format!(
                                "method '{method}' must be POST, PUT, PATCH or DELETE"
                            )))
                        }
                    }
                };
                let query = args.get("query");
                let body = args
                    .get("body")
                    .filter(|v| !v.is_null() && params.name == "run_rest_request");
                let text = self.rest_request(method, path, query, body).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "search_site" => {
                let args = params.arguments.unwrap_or_default();
                let query = search_query_arg(&args)?;
                let text = self.search_site(&query).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_plugins" => {
                let args = params.arguments.unwrap_or_default();
                let status = optional_text_arg(&args, "status")?;
                if status
                    .as_deref()
                    .is_some_and(|s| s != "active" && s != "inactive")
                {
                    return Err(McpError::InvalidParams(
                        "status must be 'active' or 'inactive'".to_string(),
                    ));
                }
                let text = self.get_plugins_text(status.as_deref()).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_themes" => {
                let text = self.get_themes_text().await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            // 運用の小さな道具（#814）
            "get_site_health" | "get_users" | "get_unused_media" => {
                let text = match params.name.as_str() {
                    "get_site_health" => self.get_site_health_text().await?,
                    "get_users" => self.get_users_text().await?,
                    _ => self.get_unused_media_text().await?,
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            debug_log::DEBUG_LOG_TOOL_NAME => {
                let args = params.arguments.unwrap_or_default();
                let text = self.get_debug_log_text(&args).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_post_markdown" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = optional_text_arg(&args, "post_type")?;
                let text = self
                    .get_post_markdown_text(post_id, post_type.as_deref().unwrap_or("post"))
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_reusable_blocks" => {
                let args = params.arguments.unwrap_or_default();
                let block_id = match args.get("block_id") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(positive_integer_id(value).ok_or_else(|| {
                        McpError::InvalidParams("block_id must be a positive integer".to_string())
                    })?),
                };
                let search = optional_text_arg(&args, "search")?;
                let (per_page, page) = page_args(&args, 20)?;
                let text = self
                    .get_reusable_blocks_text(block_id, search.as_deref(), per_page, page)
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "create_reusable_block" => {
                let args = params.arguments.unwrap_or_default();
                // 名前の無い再利用ブロックは、エディターで見分けられない。
                // タグだけの名前は、WordPressが取り除いて空にする（#779と同じ）
                let title = optional_text_arg(&args, "title")?
                    .filter(|title| !html_to_plain_text(title).trim().is_empty())
                    .ok_or_else(|| {
                        McpError::InvalidParams(
                            "Missing title: give the reusable block a name with text".to_string(),
                        )
                    })?;
                let synced = match args.get("synced") {
                    None | Some(serde_json::Value::Null) => true,
                    Some(serde_json::Value::Bool(synced)) => *synced,
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "synced must be true or false".to_string(),
                        ))
                    }
                };
                let format = ContentFormat::parse(&args)?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| McpError::InvalidParams("Missing content".to_string()))?;
                let content = self.convert_content(format, content).await?;
                check_new_blocks(&content)?;
                let text = self.create_reusable_block(&title, &content, synced).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_block_patterns" => {
                let args = params.arguments.unwrap_or_default();
                let name = optional_text_arg(&args, "name")?;
                let category = optional_text_arg(&args, "category")?;
                let search = optional_text_arg(&args, "search")?;
                let text = self
                    .get_block_patterns_text(
                        name.as_deref(),
                        category.as_deref(),
                        search.as_deref(),
                    )
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_menus" => {
                let text = self.get_menus_text().await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_menu_items" | "create_menu_item" | "update_menu_item" | "delete_menu_item" => {
                let args = params.arguments.unwrap_or_default();
                let id = |key: &str| -> Result<u64, McpError> {
                    args.get(key).and_then(positive_integer_id).ok_or_else(|| {
                        McpError::InvalidParams(format!("{key} must be a positive integer"))
                    })
                };
                let optional_id = |key: &str| -> Result<Option<u64>, McpError> {
                    match args.get(key) {
                        None | Some(serde_json::Value::Null) => Ok(None),
                        // 0は、いちばん上（親なし）
                        Some(value) if key == "parent" && value.as_u64() == Some(0) => Ok(Some(0)),
                        Some(value) => positive_integer_id(value).map(Some).ok_or_else(|| {
                            McpError::InvalidParams(format!("{key} must be a positive integer"))
                        }),
                    }
                };
                let title = match args.get("title") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(title)) => Some(title.as_str()),
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "title must be a string".to_string(),
                        ))
                    }
                };
                let text = match params.name.as_str() {
                    "get_menu_items" => self.get_menu_items_text(id("menu_id")?).await?,
                    "create_menu_item" => {
                        let menu_id = id("menu_id")?;
                        let target = MenuTarget::parse(&args)?;
                        self.create_menu_item(
                            menu_id,
                            &target,
                            title,
                            optional_id("parent")?,
                            optional_id("position")?,
                        )
                        .await?
                    }
                    "update_menu_item" => {
                        let url = match args.get("url") {
                            None | Some(serde_json::Value::Null) => None,
                            Some(serde_json::Value::String(url)) => Some(url.as_str()),
                            Some(_) => {
                                return Err(McpError::InvalidParams(
                                    "url must be a string".to_string(),
                                ))
                            }
                        };
                        self.update_menu_item(
                            id("item_id")?,
                            title,
                            url,
                            optional_id("parent")?,
                            optional_id("position")?,
                        )
                        .await?
                    }
                    _ => self.delete_menu_item(id("item_id")?).await?,
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "check_external_links" => {
                let args = params.arguments.unwrap_or_default();
                let target = external_links::ExternalLinksTarget::from_args(&args)?;
                let text = self.check_external_links_text(&target, false).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "check_post_structure" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(positive_integer_id)
                    .ok_or_else(|| {
                        McpError::InvalidParams("post_id must be a positive integer".to_string())
                    })?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let check_links = match args.get("check_links") {
                    None | Some(serde_json::Value::Null) => true,
                    Some(serde_json::Value::Bool(value)) => *value,
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "check_links must be true or false".to_string(),
                        ))
                    }
                };
                let text = self
                    .check_post_structure(post_id, post_type, check_links)
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "measure_page_speed" => {
                let args = params.arguments.unwrap_or_default();
                let url = match args.get("url") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(url)) => Some(url.as_str()),
                    Some(_) => {
                        return Err(McpError::InvalidParams("url must be a string".to_string()))
                    }
                };
                let strategy = match args.get("strategy") {
                    None | Some(serde_json::Value::Null) => "mobile",
                    Some(value) => match value.as_str() {
                        Some("mobile") => "mobile",
                        Some("desktop") => "desktop",
                        _ => {
                            return Err(McpError::InvalidParams(
                                "strategy must be 'mobile' or 'desktop'".to_string(),
                            ))
                        }
                    },
                };
                let text = self.measure_page_speed(url, strategy).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "create_post" => {
                let args = params.arguments.unwrap_or_default();
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| McpError::InvalidParams("Missing title".to_string()))?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| McpError::InvalidParams("Missing content".to_string()))?;
                let content_format = ContentFormat::parse(&args)?;
                // 本文の後ろに足す動画・SNSの埋め込み（#876。以前の
                // `create_post_with_embeds`）
                let youtube_urls = embed_urls_arg(&args, "youtube_urls")?;
                let social_urls = embed_urls_arg(&args, "social_urls")?;
                let skipped = Self::skipped_embed_urls(&youtube_urls, &social_urls);

                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post")
                    .to_string();

                let status = post_status_or_draft(&args)?;

                let date = args
                    .get("date")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                let categories = term_ids_arg(&args, "categories")?;

                let tags = term_ids_arg(&args, "tags")?;

                let featured_media_id = args.get("featured_media_id").and_then(|v| v.as_u64());

                let meta = args.get("meta").and_then(|v| v.as_object()).map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect::<HashMap<String, String>>()
                });

                let slug = optional_slug_arg(&args)?;

                // 抜粋（#759。`draft_post`のプロンプトが書かせる）
                let excerpt = match args.get("excerpt") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(excerpt)) => Some(excerpt.clone()),
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "excerpt must be a string".to_string(),
                        ))
                    }
                };
                let excerpt_given = excerpt.is_some();
                // 送るメタの名前。保存されたかを、応答で確かめる（#783）
                let mut meta_keys: Vec<String> = meta
                    .as_ref()
                    .map(|meta| meta.keys().cloned().collect())
                    .unwrap_or_default();
                meta_keys.sort();
                let terms = terms_arg(&args)?;
                // 状態（日付の無い`future`）と投稿タイプは、`create_advanced_post`
                // でも確かめるが、メディアを探す前に断るため、先に確かめる
                // （PR #880のレビュー。投稿タイプの場所は覚えておくので、
                // 2回目は問い合わせない）
                validate_post_status(&status, date.as_deref())?;
                self.post_type_endpoint(&post_type).await?;

                // Markdownで書いた本文は、ブロックに変換して送る（#835）。
                // 画像のメディアを探す問い合わせを送るので、ほかの引数を
                // 確かめた後に行う（PR #880のレビュー）
                let content = self.convert_content(content_format, content).await?;
                let content = Self::content_with_embeds(&content, &youtube_urls, &social_urls);

                let post = self
                    .create_advanced_post(PostCreateParams {
                        title: title.to_string(),
                        content,
                        post_type: post_type.clone(),
                        status,
                        date,
                        categories,
                        tags,
                        featured_media_id,
                        meta,
                        slug,
                        excerpt,
                        terms,
                    })
                    .await?;

                // 抜粋に対応しない投稿タイプ（固定ページ等）では、WordPressは
                // 抜粋を黙って捨て、応答にも`excerpt`が無い（PR #763のレビュー）。
                // 作り直させないよう、作ったことと、抜粋は保存されていない
                // ことを伝える
                let excerpt_note = if excerpt_given && post.excerpt.is_none() {
                    ". WordPress did not save the excerpt: this post type does not support excerpts. The item is saved, so do not create it again"
                } else {
                    ""
                };
                let meta_note = unsaved_meta_note(&meta_keys, &post);
                // 無いメディアのIDでも、WordPressは投稿を保存して201を返す
                // （#750）。作り直させないよう、成功として投稿のIDを返し、
                // 画像は付いていないことを伝える（以前の
                // `create_post_with_featured_image`と同じ。#795）
                // `set_featured_image`は投稿だけを変える。固定ページ・カスタム
                // 投稿タイプには`update_post`を案内する（PR #872のレビュー）
                let featured_note = match featured_media_id {
                    Some(id) if post.featured_media != Some(id) => {
                        let retry = if post_type == "post" {
                            "set_featured_image with this ID".to_string()
                        } else {
                            format!(
                                "update_post with this ID, post_type '{post_type}' and featured_media_id"
                            )
                        };
                        format!(
                            ". WordPress did not set media {} as its featured image (featured_media is {}); the media ID may not exist. The item is saved, so do not create it again: check the media ID with get_media, then use {}",
                            id,
                            display_opt_id(post.featured_media),
                            retry
                        )
                    }
                    _ => String::new(),
                };

                // 埋め込まなかったURLは、黙って捨てずに知らせる（#680）
                let skipped_note = if skipped.is_empty() {
                    String::new()
                } else {
                    format!("\nNot embedded (unsupported URL): {}", skipped.join(", "))
                };

                // 要求した値ではなく、WordPressが実際に設定したステータスを
                // 示す（権限不足でpendingに落とされる場合等がある）
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Created {} with ID: {} (Status: {}, Slug: {}){}{}{}{}{}",
                            if post_type == "page" { "page" } else { "post" },
                            display_opt_id(post.id),
                            post.status,
                            post_slug_label(&post),
                            excerpt_note,
                            meta_note,
                            featured_note,
                            skipped_note,
                            // 確かめるURL（#836）
                            post_view_label(&post).map(|label| format!("\n{label}")).unwrap_or_default()
                        )
                    }],
                    "isError": false
                }))
            }
            "get_comments" => {
                let args = params.arguments.unwrap_or_default();
                // 読めない値で、絞らずに全投稿のコメントを返さないように（#774）
                let post_id = match args.get("post_id") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(positive_integer_id(value).ok_or_else(|| {
                        McpError::InvalidParams("post_id must be a positive integer".to_string())
                    })?),
                };
                let status = comment_status_arg(&args, "status", COMMENT_LIST_STATUSES)?;

                let comments = self.get_comments(post_id, status.as_deref()).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Found {} comments:\n{}",
                            comments.len(),
                            serde_json::to_string_pretty(&comments)
                                .unwrap_or_else(|_| "Failed to serialize comments".to_string())
                        )
                    }],
                    "isError": false
                }))
            }
            "upload_media" => {
                let args = params.arguments.unwrap_or_default();
                let arg_str = |key: &str| args.get(key).and_then(|v| v.as_str());
                // 送る前の縮小・WebPへの変換（#834）。ファイルを読む前に確かめる
                let image_options = ImageOptions::parse(&args)?;

                let (file_data, filename, mime_type) = match (
                    arg_str("file_data"),
                    arg_str("file_path"),
                ) {
                    (Some(_), Some(_)) => {
                        return Err(McpError::InvalidParams(
                            "Specify either file_data or file_path, not both".to_string(),
                        ));
                    }
                    (None, None) => {
                        return Err(McpError::InvalidParams(
                            "Missing file_data or file_path".to_string(),
                        ));
                    }
                    (Some(file_data_b64), None) => {
                        let filename = arg_str("filename").ok_or_else(|| {
                            McpError::InvalidParams("Missing filename".to_string())
                        })?;
                        let mime_type = arg_str("mime_type").ok_or_else(|| {
                            McpError::InvalidParams("Missing mime_type".to_string())
                        })?;

                        if file_data_b64.len() > MAX_UPLOAD_BASE64_LEN {
                            return Err(McpError::InvalidParams(format!(
                                "file_data too large: {} base64 chars (max {} bytes decoded)",
                                file_data_b64.len(),
                                MAX_UPLOAD_SIZE_BYTES
                            )));
                        }

                        use base64::{engine::general_purpose, Engine as _};
                        let file_data =
                            general_purpose::STANDARD
                                .decode(file_data_b64)
                                .map_err(|e| {
                                    McpError::InvalidParams(format!("Invalid base64 data: {}", e))
                                })?;
                        (file_data, filename.to_string(), mime_type.to_string())
                    }
                    (None, Some(file_path)) => {
                        let path = resolve_upload_path(file_path, &self.upload_allowed_dirs)
                            .map_err(|e| match e {
                                McpError::InvalidParams(message)
                                    if self.show_upload_dirs
                                        && message == UPLOAD_PATH_NOT_ALLOWED =>
                                {
                                    McpError::InvalidParams(upload_path_not_allowed_with_dirs(
                                        &self.upload_allowed_dirs,
                                    ))
                                }
                                other => other,
                            })?;
                        let file_data = read_upload_file(&path).await?;
                        // 省略時はファイル名・拡張子から決める。中身は
                        // いずれの場合もvalidate_uploadで検証する
                        let filename = match arg_str("filename") {
                            Some(name) => name.to_string(),
                            None => path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        };
                        let mime_type = match arg_str("mime_type") {
                                Some(mime_type) => mime_type.to_string(),
                                None => mime_type_for_filename(&filename)
                                    .ok_or_else(|| {
                                        McpError::InvalidParams(format!(
                                            "Cannot determine mime_type from the file extension. Allowed types: {}",
                                            allowed_upload_mime_list()
                                        ))
                                    })?
                                    .to_string(),
                            };
                        (file_data, filename, mime_type)
                    }
                };

                let (file_data, filename, mime_type, note) = match image_options {
                    None => (file_data, filename, mime_type, String::new()),
                    Some(options) => {
                        // 元の画像も、送る画像と同じく確かめてから読む
                        let canonical = validate_upload(&file_data, &filename, &mime_type)?;
                        // 縮小・変換は重いので、非同期の処理を止めないよう別のスレッドで。
                        // 同時に行う数は`IMAGE_PREPARATION_PERMITS`まで。枠は処理の
                        // 中で持ち、終わったときに返す（呼び出しが取り消されても、
                        // 別のスレッドの処理は最後まで動くため）
                        let permit = IMAGE_PREPARATION_PERMITS.acquire().await.map_err(|e| {
                            McpError::Other(format!("Failed to prepare the image: {e}"))
                        })?;
                        let prepared = tokio::task::spawn_blocking(move || {
                            let _permit = permit;
                            prepare_image(&file_data, &filename, canonical, &options)
                        })
                        .await
                        .map_err(|e| {
                            McpError::Other(format!("Failed to prepare the image: {e}"))
                        })??;
                        let note = format!(". {}", prepared.summary());
                        (
                            prepared.data,
                            prepared.filename,
                            prepared.mime_type.to_string(),
                            note,
                        )
                    }
                };

                let media = self.upload_media(&file_data, &filename, &mime_type).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Uploaded media ID {}: {}{}",
                            display_opt_id(media.id),
                            media.source_url.as_deref().unwrap_or("(no URL)"),
                            note
                        )
                    }],
                    "isError": false
                }))
            }
            "get_media" => {
                let args = params.arguments.unwrap_or_default();
                // altの無い画像だけ（#783）
                let missing_alt = match args.get("missing_alt") {
                    None | Some(serde_json::Value::Null) => false,
                    Some(serde_json::Value::Bool(value)) => *value,
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "missing_alt must be true or false".to_string(),
                        ))
                    }
                };
                let (media_list, total_from_header) = if missing_alt {
                    self.get_image_media().await?
                } else {
                    self.get_media().await?
                };
                let text = if missing_alt {
                    let images = media_list.len();
                    let without_alt: Vec<WordPressMedia> =
                        media_list.into_iter().filter(media_has_no_alt).collect();
                    format!(
                        "Found {} images without alt text, of {} images:\n{}\nSet the alt text with update_media (alt_text): describe what the image shows, and leave it empty only for decorative images. This does not change images already in posts: each image in a post keeps the alt text it was inserted with. check_post with check 'structure' lists the images without alt text in a post.",
                        without_alt.len(),
                        images,
                        serde_json::to_string_pretty(&summarize_media(&without_alt))
                            .unwrap_or_else(|_| "Failed to serialize media".to_string())
                    )
                } else {
                    format!(
                        "Found {} media files (X-WP-Total: {}):\n{}",
                        media_list.len(),
                        total_from_header,
                        serde_json::to_string_pretty(&summarize_media(&media_list))
                            .unwrap_or_else(|_| "Failed to serialize media".to_string())
                    )
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_media_item" => {
                let args = params.arguments.unwrap_or_default();
                let media_id = args
                    .get("media_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing media_id".to_string()))?;

                let media = self.get_media_item(media_id).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Media ID: {}, Title: {}, Alt: {}, URL: {}",
                            display_opt_id(media.id),
                            media.title.as_ref().map(|t| t.rendered.as_str()).unwrap_or("No title"),
                            media.alt_text.as_deref().unwrap_or("No alt text"),
                            media.source_url.as_deref().unwrap_or("No URL")
                        )
                    }],
                    "isError": false
                }))
            }
            "update_media" => {
                let args = params.arguments.unwrap_or_default();
                let media_id = args
                    .get("media_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing media_id".to_string()))?;

                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let alt_text = args
                    .get("alt_text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let caption = args
                    .get("caption")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let description = args
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let post = args.get("post").and_then(|v| v.as_u64());

                let update_params = MediaUpdateParams {
                    title,
                    alt_text,
                    caption,
                    description,
                    post,
                };

                let media = self.update_media(media_id, update_params).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Updated media ID: {}", display_opt_id(media.id))
                    }],
                    "isError": false
                }))
            }
            "delete_media" => {
                let args = params.arguments.unwrap_or_default();
                let media_id = args
                    .get("media_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing media_id".to_string()))?;

                let force = args.get("force").and_then(|v| v.as_bool());

                let media = self.delete_media(media_id, force).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Deleted media ID: {} (Force: {})",
                            display_opt_id(media.id),
                            force.unwrap_or(false)
                        )
                    }],
                    "isError": false
                }))
            }
            "set_featured_image" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let media_id = args
                    .get("media_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing media_id".to_string()))?;

                let post = self.set_featured_image(post_id, media_id).await?;
                // WordPressは、画像を設定できなくても投稿の更新の応答を返す
                // ことがある（#759）。`create_post`と同じく、応答の
                // `featured_media`で確かめる
                if post.featured_media != Some(media_id) {
                    return Ok(serde_json::json!({
                        "content": [{
                            "type": "text",
                            "text": format!(
                                "WordPress did not set media {} as the featured image of post {} (featured_media is {}); the media ID may not exist. Check the media ID with get_media",
                                media_id,
                                post_id,
                                display_opt_id(post.featured_media)
                            )
                        }],
                        "isError": true
                    }));
                }
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Set featured image {} for post {}. Updated post ID: {}", media_id, post_id, display_opt_id(post.id))
                    }],
                    "isError": false
                }))
            }
            "create_term" => {
                let args = params.arguments.unwrap_or_default();
                let taxonomy = taxonomy_arg(&args)?;
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| McpError::InvalidParams("Missing name".to_string()))?;
                let fields = TermFields {
                    name: Some(name),
                    ..term_fields_arg(&args)
                };
                let (rest_base, term) = self.create_term(taxonomy, fields).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Created term '{}' in {} with ID: {}",
                            name,
                            rest_base,
                            display_opt_id(term.get("id").and_then(|v| v.as_u64()))
                        )
                    }],
                    "isError": false
                }))
            }
            "update_term" => {
                let args = params.arguments.unwrap_or_default();
                let taxonomy = taxonomy_arg(&args)?;
                let term_id = positive_id_arg(&args, "term_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing term_id".to_string()))?;
                let fields = TermFields {
                    name: args.get("name").and_then(|v| v.as_str()),
                    ..term_fields_arg(&args)
                };
                let (rest_base, term) = self.update_term(taxonomy, term_id, fields).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Updated term ID {} in {} to '{}'",
                            term_id,
                            rest_base,
                            term.get("name").and_then(|v| v.as_str()).unwrap_or("")
                        )
                    }],
                    "isError": false
                }))
            }
            "delete_term" => {
                let args = params.arguments.unwrap_or_default();
                let taxonomy = taxonomy_arg(&args)?;
                let term_id = positive_id_arg(&args, "term_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing term_id".to_string()))?;
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                let rest_base = self.delete_term(taxonomy, term_id, force).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Deleted term ID {} from {} (force: {})", term_id, rest_base, force)
                    }],
                    "isError": false
                }))
            }
            "update_post" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");

                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let content_format = ContentFormat::parse(&args)?;
                let status = args
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let date = args
                    .get("date")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                let categories = term_ids_arg(&args, "categories")?;

                let tags = term_ids_arg(&args, "tags")?;

                let featured_media_id = args.get("featured_media_id").and_then(|v| v.as_u64());
                let slug = optional_slug_arg(&args)?;
                // 抜粋（#774）。`create_post`と同じく、文字列だけ受ける
                let excerpt = match args.get("excerpt") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(excerpt)) => Some(excerpt.clone()),
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "excerpt must be a string".to_string(),
                        ))
                    }
                };
                let excerpt_given = excerpt.is_some();
                let terms = terms_arg(&args)?;
                // 投稿タイプは、メディアを探す前に確かめる（PR #880のレビュー）。
                // 日付の無い`future`は、投稿が予約済みかを読まないと決められない
                // ので、`update_post`で確かめる
                self.post_type_endpoint(post_type).await?;
                // Markdownで書いた本文は、ブロックに変換して送る（#835）。
                // 画像のメディアを探す問い合わせを送るので、ほかの引数を
                // 確かめた後に行う（PR #880のレビュー）
                let content = match args.get("content").and_then(|v| v.as_str()) {
                    Some(content) => Some(self.convert_content(content_format, content).await?),
                    None => None,
                };
                // 抜粋のほかに、WordPressに送る項目があるか（#779）。空の`date`・
                // 空の`terms`（`{}`）は送らない。日時の無い`future`も、予約済みの
                // 投稿なら送らない（予約済みでなければ、`update_post`がエラーにする）
                let date_given = date.as_deref().is_some_and(|d| !d.trim().is_empty());
                let status_sent = status
                    .as_deref()
                    .is_some_and(|s| s != "future" || date_given);
                // 空の`categories`・`tags`（全部外す）は、投稿タイプに無いかを
                // 確かめずに送るので、応答にその項目があるときだけ数える
                // （PR #781のレビュー）
                let categories_cleared = categories.as_ref().is_some_and(|c| c.is_empty());
                // カテゴリー・タグを渡したら、結果に保存されたIDを出す（以前の
                // `update_post_categories_tags`と同じ。PR #872のレビュー）
                let taxonomy_given = categories.is_some() || tags.is_some();
                let tags_cleared = tags.as_ref().is_some_and(|t| t.is_empty());
                let content_given = content.is_some();
                let other_given = title.is_some()
                    || status_sent
                    || date_given
                    || categories.as_ref().is_some_and(|c| !c.is_empty())
                    || tags.as_ref().is_some_and(|t| !t.is_empty())
                    || slug.is_some()
                    || terms.as_ref().is_some_and(|t| !t.is_empty());

                let post = self
                    .update_post(
                        post_id,
                        post_type,
                        PostUpdateParams {
                            title,
                            content,
                            excerpt,
                            status,
                            date,
                            categories,
                            tags,
                            featured_media_id,
                            meta: None,
                            slug,
                            terms,
                        },
                    )
                    .await?;

                // 抜粋に対応しない投稿タイプでは、WordPressは抜粋を黙って捨てる
                // （`create_post`と同じ）
                let excerpt_dropped = excerpt_given && post.excerpt.is_none();
                // アイキャッチ画像は、応答に反映されたときだけ数える（対応しない
                // 投稿タイプでは、WordPressは黙って無視する。PR #781のレビュー）
                // 本文も、応答に本文があるときだけ数える（本文に対応しない投稿
                // タイプでは、WordPressは黙って無視する。PR #773の3回目のレビュー）
                let other_given = other_given
                    || (content_given && post.content.is_some())
                    || (categories_cleared && post.categories.is_some())
                    || (tags_cleared && post.tags.is_some())
                    || featured_media_id.is_some_and(|id| post.featured_media == Some(id));
                // 抜粋だけを渡したなら、保存したいものが保存されていないので
                // エラーにする（#779）。WordPressは更新日時だけは変えるので、
                // 「何も変わっていない」とは言わない（PR #781のレビュー）
                if excerpt_dropped && !other_given {
                    return Ok(serde_json::json!({
                        "content": [{
                            "type": "text",
                            "text": format!(
                                "WordPress did not save the excerpt of {post_type} ID {post_id}, because this post type does not support excerpts. No other change was given"
                            )
                        }],
                        "isError": true
                    }));
                }
                let excerpt_note = if excerpt_dropped {
                    ". WordPress did not save the excerpt: this post type does not support excerpts. The other changes are saved"
                } else {
                    ""
                };

                let ids = |ids: Option<&[u64]>| {
                    ids.map(|ids| {
                        ids.iter()
                            .map(|id| id.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_else(|| "-".to_string())
                };
                let taxonomy_note = if taxonomy_given {
                    format!(
                        ", Categories: {}, Tags: {}",
                        ids(post.categories.as_deref()),
                        ids(post.tags.as_deref())
                    )
                } else {
                    String::new()
                };
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Updated {} ID {} - Title: '{}', Status: {}, Date: {}, Slug: {}{}{}{}",
                            post_type, post_id, post.title.rendered, post.status, post_date_label(&post), post_slug_label(&post), taxonomy_note, excerpt_note,
                            // 確かめるURL（#836）
                            post_view_label(&post).map(|label| format!("\n{label}")).unwrap_or_default())
                    }],
                    "isError": false
                }))
            }
            "get_post_types" => {
                let types: serde_json::Map<String, serde_json::Value> = self
                    .fetch_json(&format!("{}/wp-json/wp/v2/types", self.base_url), None)
                    .await?;
                let mut lines = Vec::new();
                for (slug, info) in &types {
                    let allowed = matches!(slug.as_str(), "post" | "page")
                        || self.allowed_post_types.iter().any(|t| t == slug);
                    let taxonomies = info
                        .get("taxonomies")
                        .and_then(|t| t.as_array())
                        .map(|t| {
                            t.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    lines.push(format!(
                        "{} ({}): {}; taxonomies: {}",
                        slug,
                        info.get("name").and_then(|n| n.as_str()).unwrap_or(""),
                        if allowed {
                            "usable"
                        } else {
                            "not allowed (add it to post_types in [handlers.wordpress] to use it)"
                        },
                        if taxonomies.is_empty() {
                            "none"
                        } else {
                            &taxonomies
                        }
                    ));
                }
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Found {} post types:\n{}", lines.len(), lines.join("\n"))
                    }],
                    "isError": false
                }))
            }
            "get_taxonomies" => {
                let args = params.arguments.unwrap_or_default();
                let mut url = format!("{}/wp-json/wp/v2/taxonomies", self.base_url);
                if let Some(post_type) = args.get("post_type").and_then(|v| v.as_str()) {
                    if !is_slug(post_type) {
                        return Err(McpError::InvalidParams(
                            "post_type is not a post type name".to_string(),
                        ));
                    }
                    url = format!("{url}?type={post_type}");
                }
                let taxonomies: serde_json::Map<String, serde_json::Value> =
                    self.fetch_json(&url, None).await?;
                let lines: Vec<String> = taxonomies
                    .iter()
                    .map(|(slug, info)| {
                        let text = |key: &str| {
                            info.get(key)
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string()
                        };
                        let types = info
                            .get("types")
                            .and_then(|t| t.as_array())
                            .map(|t| {
                                t.iter()
                                    .filter_map(|v| v.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        format!(
                            "{} ({}): rest_base {} (the key in terms and in posts), hierarchical: {}, post types: {}",
                            slug,
                            text("name"),
                            text("rest_base"),
                            info.get("hierarchical")
                                .and_then(|h| h.as_bool())
                                .unwrap_or(false),
                            types
                        )
                    })
                    .collect();
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Found {} taxonomies:\n{}", lines.len(), lines.join("\n"))
                    }],
                    "isError": false
                }))
            }
            "get_terms" => {
                let args = params.arguments.unwrap_or_default();
                let taxonomy = taxonomy_arg(&args)?;
                let (rest_base, terms) = self.get_terms(taxonomy).await?;
                let lines: Vec<String> = terms
                    .iter()
                    .map(|term| {
                        let number =
                            |key: &str| term.get(key).and_then(|v| v.as_u64()).unwrap_or(0);
                        let text = |key: &str| term.get(key).and_then(|v| v.as_str()).unwrap_or("");
                        let description = text("description").trim();
                        format!(
                            "ID {}: {} (slug: {}, parent: {}, posts: {}){}",
                            number("id"),
                            text("name"),
                            decode_slug_for_display(text("slug")),
                            number("parent"),
                            number("count"),
                            if description.is_empty() {
                                String::new()
                            } else {
                                format!(" - {}", truncate_chars_with_ellipsis(description, 200))
                            }
                        )
                    })
                    .collect();
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Found {} terms in {}:\n{}", lines.len(), rest_base, lines.join("\n"))
                    }],
                    "isError": false
                }))
            }
            "get_revisions" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = revision_post_type_arg(&args)?;

                let revisions = self.get_revisions(post_id, post_type).await?;
                let authors = self
                    .user_names(
                        revisions
                            .iter()
                            .map(|revision| revision.author)
                            .filter(|author| *author > 0),
                        AUTHOR_NAMES_TIMEOUT,
                    )
                    .await;
                let lines: Vec<String> = revisions
                    .iter()
                    .map(|revision| {
                        let author = authors
                            .get(&revision.author)
                            .map(String::as_str)
                            .unwrap_or("unknown");
                        revision_summary(revision, author)
                    })
                    .collect();
                let text = if lines.is_empty() {
                    format!("{post_type} {post_id} has no revisions.")
                } else {
                    format!(
                        "Found {} revisions of {} {} (newest first):\n{}",
                        lines.len(),
                        post_type,
                        post_id,
                        lines.join("\n")
                    )
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "get_revision" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let revision_id = positive_id_arg(&args, "revision_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing revision_id".to_string()))?;
                let post_type = revision_post_type_arg(&args)?;
                let format = PostContentFormat::parse(args.get("format"))?;

                let revision = self.get_revision(post_id, revision_id, post_type).await?;
                let author = self
                    .user_names([revision.author], AUTHOR_NAMES_TIMEOUT)
                    .await
                    .remove(&revision.author)
                    .unwrap_or_else(|| format!("user {}", revision.author));
                // 本文の無い型では、`get_post`と同じくタイトルで見る（PR #777の
                // レビュー）。本文もタイトルも無ければ、抜粋で見る（#779）
                let has_raw = match (&revision.content, &revision.title) {
                    (Some(content), _) => content.raw.is_some(),
                    (None, Some(title)) => title.raw.is_some(),
                    (None, None) => revision
                        .excerpt
                        .as_ref()
                        .is_some_and(|excerpt| excerpt.raw.is_some()),
                };
                let format_label = match format {
                    PostContentFormat::Raw if has_raw => "raw",
                    PostContentFormat::Raw => "rendered HTML (raw source unavailable)",
                    PostContentFormat::Rendered => "rendered HTML",
                    PostContentFormat::Text => "plain text",
                };
                let excerpt = revision
                    .excerpt
                    .as_ref()
                    .map(|e| post_content_for_display(e, format))
                    .unwrap_or_default();
                // 投稿タイプが対応していない項目は、空として見せない（#774）
                let field = |content: &Option<WordPressContent>| {
                    content
                        .as_ref()
                        .map(|c| post_content_for_display(c, format))
                        .unwrap_or_else(|| "(none)".to_string())
                };
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Revision Details:\nID: {}\nOf: {} {}\nFormat: {}\nDate: {}\nAuthor: {}\nTitle: {}\nExcerpt: {}\nContent:\n{}",
                            revision.id,
                            post_type,
                            post_id,
                            format_label,
                            revision.date.as_deref().unwrap_or("unknown"),
                            author,
                            field(&revision.title),
                            excerpt,
                            field(&revision.content)
                        )
                    }],
                    "isError": false
                }))
            }
            "get_post_blocks" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let path = match args.get("block") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(parse_block_path(value)?),
                };
                let text = self.post_blocks_text(post_id, post_type, path).await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "update_post_block" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let path = parse_block_path(
                    args.get("block")
                        .filter(|v| !v.is_null())
                        .ok_or_else(|| McpError::InvalidParams("Missing block".to_string()))?,
                )?;
                let version = args
                    .get("version")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        McpError::InvalidParams(
                            "Missing version: pass the version value from get_post with format 'blocks'"
                                .to_string(),
                        )
                    })?;
                let action = BlockAction::parse(&args)?;
                let format = ContentFormat::parse(&args)?;
                // 書き換える前に、差し込むブロックを確かめる
                let new_blocks = if action == BlockAction::Delete {
                    None
                } else {
                    let content = args
                        .get("content")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| McpError::InvalidParams("Missing content".to_string()))?;
                    let converted = self.convert_content(format, content).await?;
                    check_new_blocks(&converted)?;
                    Some(converted)
                };
                let text = self
                    .update_post_block(
                        post_id,
                        post_type,
                        &path,
                        action,
                        new_blocks.as_deref(),
                        version,
                    )
                    .await?;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            "replace_in_posts" => {
                // 複数の記事の本文の文字列を、一括で置き換える（#837）。既定は
                // 確かめるだけで、書き込まない
                let args = params.arguments.unwrap_or_default();
                let replacement = Replacement::parse(&args)?;
                let post_type = revision_post_type_arg(&args)?;
                if post_type == "all" {
                    return Err(McpError::InvalidParams(
                        "post_type must be one post type, such as 'post' or 'page'".to_string(),
                    ));
                }
                let apply = match args.get("apply") {
                    None | Some(serde_json::Value::Null) => false,
                    Some(serde_json::Value::Bool(apply)) => *apply,
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "apply must be true or false".to_string(),
                        ))
                    }
                };
                const FILTERS: [&str; 6] =
                    ["status", "categories", "tags", "author", "after", "before"];
                // 保存に失敗した・結果の分からない記事があれば、`isError`にする
                // （監査ログにも失敗として残す。#909）
                let (text, is_error) = if apply {
                    if let Some(filter) = FILTERS.iter().find(|key| args.contains_key(**key)) {
                        return Err(McpError::InvalidParams(format!(
                            "{filter} is used only in the dry run; with apply true, the posts are the targets from the dry run"
                        )));
                    }
                    let plan = args
                        .get("plan")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| {
                            McpError::InvalidParams(
                                "Missing plan: pass the plan that the dry run (apply false) returned"
                                    .to_string(),
                            )
                        })?;
                    let targets = replace_targets_arg(&args)?;
                    self.replace_in_posts_apply(&replacement, post_type, plan, &targets)
                        .await?
                } else {
                    if let Some(key) = ["plan", "targets"]
                        .iter()
                        .find(|key| args.contains_key(**key))
                    {
                        return Err(McpError::InvalidParams(format!(
                            "{key} is used only with apply true"
                        )));
                    }
                    let filters: HashMap<String, serde_json::Value> = args
                        .iter()
                        .filter(|(key, _)| FILTERS.contains(&key.as_str()))
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect();
                    let query = post_list_query_arg(&filters, post_type != "page")?;
                    if post_type != "page" {
                        self.check_terms_taxonomies(
                            post_type,
                            None,
                            Some(&query.categories),
                            Some(&query.tags),
                            false,
                        )
                        .await?;
                    }
                    let text = self
                        .replace_in_posts_preview(&replacement, post_type, query)
                        .await?;
                    (text, false)
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": is_error
                }))
            }
            "compare_revisions" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let from_revision_id =
                    positive_id_arg(&args, "from_revision_id")?.ok_or_else(|| {
                        McpError::InvalidParams("Missing from_revision_id".to_string())
                    })?;
                let to_revision_id = positive_id_arg(&args, "to_revision_id")?;
                let post_type = revision_post_type_arg(&args)?;

                let (old, new) = self
                    .compare_revisions(post_id, from_revision_id, to_revision_id, post_type)
                    .await?;
                // 長い記事の差分は時間がかかるので、非同期のワーカーを
                // ふさがないよう、ブロックしてよいスレッドで求める（PR #873の
                // レビュー）
                let post_type_owned = post_type.to_string();
                let text = tokio::task::spawn_blocking(move || {
                    compare_versions_text(&post_type_owned, post_id, &old, &new)
                })
                .await
                .map_err(|e| McpError::Internal(format!("comparing the versions failed: {e}")))?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": text
                    }],
                    "isError": false
                }))
            }
            "restore_revision" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = positive_id_arg(&args, "post_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let revision_id = positive_id_arg(&args, "revision_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing revision_id".to_string()))?;
                let post_type = revision_post_type_arg(&args)?;

                let (revision, post, restored) = self
                    .restore_revision(post_id, revision_id, post_type)
                    .await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Restored {} {} to revision {} (from {}): {}. Title: {}, Status: {}. The status, date and slug were not changed. When revisions are enabled on the site, WordPress keeps the content before the restore as a revision, so get_revisions and restore_revision can usually undo it.",
                            post_type,
                            post_id,
                            revision.id,
                            revision.date.as_deref().unwrap_or("unknown"),
                            restored.join(", "),
                            post.title.rendered,
                            post.status
                        )
                    }],
                    "isError": false
                }))
            }
            "create_comment" => {
                let args = params.arguments.unwrap_or_default();
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| McpError::InvalidParams("Missing content".to_string()))?;
                let parent = positive_id_arg(&args, "parent")?;
                let status = comment_status_arg(&args, "status", &["approve", "hold"])?
                    .unwrap_or_else(|| DEFAULT_REPLY_STATUS.to_string());
                // 返信なら、投稿は返信先のコメントから決められる
                let post_id = match (positive_id_arg(&args, "post_id")?, parent) {
                    (Some(post_id), _) => post_id,
                    (None, Some(parent)) => self.get_comment(parent).await?.post,
                    (None, None) => {
                        return Err(McpError::InvalidParams(
                            "Missing post_id (or parent, to reply to a comment)".to_string(),
                        ))
                    }
                };

                let comment = self
                    .create_comment(post_id, parent, content, &status)
                    .await?;
                // WordPressは、権限やディスカッション設定で、頼んだ状態と違う
                // 状態にすることがある。作り直すと重複するので、作成済みで
                // あることとIDを返し、update_commentでの直し方を示す（#779）
                let requested = if status == "approve" {
                    "approved"
                } else {
                    status.as_str()
                };
                if let Some(actual) = comment
                    .status
                    .as_deref()
                    .filter(|actual| *actual != requested)
                {
                    return Ok(serde_json::json!({
                        "content": [{
                            "type": "text",
                            "text": format!(
                                "The comment was created, but WordPress set its status to '{actual}' instead of '{requested}'. Comment ID: {}. Do not create it again; change the status with update_comment (comment_id: {}, status: {status}) if allowed, or in the WordPress admin.\nCreated comment {}",
                                display_opt_id(comment.id),
                                display_opt_id(comment.id),
                                comment_summary(&comment)
                            )
                        }],
                        "isError": true
                    }));
                }
                let note = if comment.status.as_deref() == Some("hold") {
                    "\nThe comment is held for moderation and not shown on the site. Approve it with update_comment (status: approve) or in the WordPress admin."
                } else {
                    ""
                };
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Created comment {}{}", comment_summary(&comment), note)
                    }],
                    "isError": false
                }))
            }
            "update_comment" => {
                let args = params.arguments.unwrap_or_default();
                let comment_id = positive_id_arg(&args, "comment_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing comment_id".to_string()))?;
                let status = comment_status_arg(&args, "status", COMMENT_SET_STATUSES)?;
                let content = match args.get("content") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .ok_or_else(|| {
                                McpError::InvalidParams(
                                    "content must be a non-empty string".to_string(),
                                )
                            })?,
                    ),
                };
                if status.is_none() && content.is_none() {
                    return Err(McpError::InvalidParams(
                        "Pass status or content to change".to_string(),
                    ));
                }

                let comment = self
                    .update_comment(comment_id, status.as_deref(), content)
                    .await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Updated comment {}", comment_summary(&comment))
                    }],
                    "isError": false
                }))
            }
            "update_comments" => {
                let args = params.arguments.unwrap_or_default();
                let changes = bulk_comments_arg(&args)?;
                let (text, is_error) = self.update_comments_text(&changes).await;
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": is_error
                }))
            }
            "delete_comment" => {
                let args = params.arguments.unwrap_or_default();
                let comment_id = positive_id_arg(&args, "comment_id")?
                    .ok_or_else(|| McpError::InvalidParams("Missing comment_id".to_string()))?;
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);

                self.delete_comment(comment_id, force).await?;
                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Deleted comment ID {} ({})",
                            comment_id,
                            if force { "permanently" } else { "moved to trash" }
                        )
                    }],
                    "isError": false
                }))
            }
            "delete_post" => {
                let args = params.arguments.unwrap_or_default();
                let post_id = args
                    .get("post_id")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| McpError::InvalidParams("Missing post_id".to_string()))?;
                let post_type = args
                    .get("post_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("post");
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);

                self.delete_post(post_id, post_type, force).await?;

                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!("Deleted {} ID {} ({})",
                            post_type,
                            post_id,
                            if force { "permanently" } else { "moved to trash" }
                        )
                    }],
                    "isError": false
                }))
            }
            "get_settings" => {
                let settings = self.get_settings().await?;

                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "WordPress Settings:\n- Title: {}\n- Description: {}\n- Show on front: {}\n- Posts per page: {}\n- Language: {}",
                            settings.title.unwrap_or("N/A".to_string()),
                            settings.description.unwrap_or("N/A".to_string()),
                            settings.show_on_front.unwrap_or("posts".to_string()),
                            settings.posts_per_page.unwrap_or(10),
                            settings.language.unwrap_or("en_US".to_string())
                        )
                    }],
                    "isError": false
                }))
            }
            "update_settings" => {
                let args = params.arguments.unwrap_or_default();

                let params = SettingsUpdateParams {
                    title: args
                        .get("title")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    description: args
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    timezone: args
                        .get("timezone")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    show_on_front: args
                        .get("show_on_front")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    page_on_front: args.get("page_on_front").and_then(|v| v.as_u64()),
                    page_for_posts: args.get("page_for_posts").and_then(|v| v.as_u64()),
                    posts_per_page: args.get("posts_per_page").and_then(|v| v.as_u64()),
                    default_category: args.get("default_category").and_then(|v| v.as_u64()),
                    language: args
                        .get("language")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                };

                let settings = self.update_settings(params).await?;

                Ok(serde_json::json!({
                    "content": [{
                        "type": "text",
                        "text": format!(
                            "Settings updated successfully:\n- Title: {}\n- Description: {}\n- Show on front: {}",
                            settings.title.unwrap_or("N/A".to_string()),
                            settings.description.unwrap_or("N/A".to_string()),
                            settings.show_on_front.unwrap_or("posts".to_string())
                        )
                    }],
                    "isError": false
                }))
            }
            "set_front_page" => {
                let args = params.arguments.unwrap_or_default();
                let page_id = positive_id_arg(&args, "page_id")?;
                // `posts_page_id: 0`は、投稿の一覧のページの割り当てを外す
                // （v0.32.0の`set_front_page_to_posts`と同じ。`show: "posts"`
                // のときだけ使える。#909）
                let posts_page_id = match args.get("posts_page_id") {
                    Some(value) if value.as_u64() == Some(0) => Some(0),
                    _ => positive_id_arg(&args, "posts_page_id")?,
                };
                // 固定ページ（`page_id`）か、最新の投稿（`show: "posts"`）か
                // （#876。以前の`set_front_page_to_posts`をまとめた）。サイトの
                // 表示を変えるので、どちらかを必ず選ばせる
                let show = match args.get("show") {
                    None | Some(serde_json::Value::Null) => {
                        if page_id.is_some() {
                            "page"
                        } else {
                            return Err(McpError::InvalidParams(
                                "Missing page_id: give the static page to show, or show 'posts' to show the latest posts".to_string(),
                            ));
                        }
                    }
                    Some(serde_json::Value::String(show)) if show == "page" || show == "posts" => {
                        show.as_str()
                    }
                    Some(_) => {
                        return Err(McpError::InvalidParams(
                            "show must be 'page' or 'posts'".to_string(),
                        ))
                    }
                };
                let text = if show == "page" {
                    let page_id = page_id
                        .ok_or_else(|| McpError::InvalidParams("Missing page_id".to_string()))?;
                    if posts_page_id.is_some() {
                        return Err(McpError::InvalidParams(
                            "posts_page_id is used only with show 'posts'".to_string(),
                        ));
                    }
                    let settings = self.set_front_page(page_id).await?;
                    check_saved_front_page(
                        &settings,
                        "page",
                        settings.page_on_front,
                        Some(page_id),
                    )?;
                    format!(
                        "Front page set to static page ID: {} (Show on front: {})",
                        page_id,
                        settings.show_on_front.unwrap_or("page".to_string())
                    )
                } else {
                    if page_id.is_some() {
                        return Err(McpError::InvalidParams(
                            "page_id is used only with show 'page'; to set the page that lists the posts, use posts_page_id".to_string(),
                        ));
                    }
                    let settings = self.set_front_page_to_posts(posts_page_id).await?;
                    check_saved_front_page(
                        &settings,
                        "posts",
                        settings.page_for_posts,
                        posts_page_id,
                    )?;
                    format!(
                        "Front page set to latest posts{}",
                        match posts_page_id {
                            Some(0) => " (no posts page)".to_string(),
                            Some(id) => format!(" (Posts page ID: {id})"),
                            None => String::new(),
                        }
                    )
                };
                Ok(serde_json::json!({
                    "content": [{"type": "text", "text": text}],
                    "isError": false
                }))
            }
            _ => Err(McpError::ToolNotFound(params.name)),
        }
    }
}

/// `set_front_page`の応答が、求めたとおりか（#910）。違えばエラー。応答に
/// 無い項目は、確かめられないので見ない
pub(super) fn check_saved_front_page(
    settings: &WordPressSettings,
    show: &str,
    saved_page: Option<u64>,
    page: Option<u64>,
) -> Result<(), McpError> {
    let same_show = settings
        .show_on_front
        .as_deref()
        .is_none_or(|saved| saved == show);
    let same_page = match (saved_page, page) {
        (Some(saved), Some(page)) => saved == page,
        _ => true,
    };
    if same_show && same_page {
        return Ok(());
    }
    // トップページと投稿一覧のページを取り違えないよう、項目の名前を付ける
    let pages: String = [
        ("page_on_front", settings.page_on_front),
        ("page_for_posts", settings.page_for_posts),
    ]
    .into_iter()
    .filter_map(|(name, id)| id.map(|id| format!(", {name}: {id}")))
    .collect();
    Err(McpError::ExternalApi(format!(
        "WordPress accepted the request but did not save the front page as asked: it now has show_on_front: '{}'{pages}. Check it with get_settings; a plugin or the theme may control the front page",
        // 応答の文字列をそのまま入れない（監査ログに残る。PR #917のレビュー）
        match settings.show_on_front.as_deref() {
            Some("page") => "page",
            Some("posts") => "posts",
            _ => "unknown",
        }
    )))
}

/// 項目のツールの`taxonomy`（#876）。タクソノミーの名前か`rest_base`
/// （`category`・`post_tag`・`categories`・`tags`、`get_taxonomies`の
/// カスタムのもの）
fn taxonomy_arg(args: &HashMap<String, serde_json::Value>) -> Result<&str, McpError> {
    match args.get("taxonomy") {
        Some(serde_json::Value::String(taxonomy)) if !taxonomy.trim().is_empty() => {
            Ok(taxonomy.trim())
        }
        None | Some(serde_json::Value::Null) => Err(McpError::InvalidParams(
            "Missing taxonomy: 'category', 'post_tag', or a taxonomy from get_site_info with type 'taxonomies'"
                .to_string(),
        )),
        Some(_) => Err(McpError::InvalidParams(
            "taxonomy must be a taxonomy name such as 'category' or 'post_tag'".to_string(),
        )),
    }
}

/// 項目のツールの、名前のほかの値（#876）
fn term_fields_arg(args: &HashMap<String, serde_json::Value>) -> TermFields<'_> {
    TermFields {
        name: None,
        description: args.get("description").and_then(|v| v.as_str()),
        parent: args.get("parent").and_then(|v| v.as_u64()),
        slug: args.get("slug").and_then(|v| v.as_str()),
    }
}

/// `create_post`の`youtube_urls`・`social_urls`（#876）。URLの文字列の配列
fn embed_urls_arg<'a>(
    args: &'a HashMap<String, serde_json::Value>,
    name: &str,
) -> Result<Vec<&'a str>, McpError> {
    match args.get(name) {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(serde_json::Value::Array(values)) => values
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| McpError::InvalidParams(format!("{name} must be URL strings")))
            })
            .collect(),
        Some(_) => Err(McpError::InvalidParams(format!(
            "{name} must be an array of URLs"
        ))),
    }
}
