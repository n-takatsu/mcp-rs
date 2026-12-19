//! サイト内検索と、プラグイン・テーマの一覧（#786）
//!
//! WordPress本体のREST APIのうち、どのサイトにもあり、まだ使っていなかった
//! ものを、読むだけのツールにする。サイト内検索（`search_site`。
//! `/wp/v2/search`）は、投稿の種類をまたいで探す（内部リンクの候補等）。
//! プラグイン・テーマの一覧（`get_plugins`・`get_themes`）は、どの機能が
//! 使えるかを判断するために読む。有効化・停止・インストールはしない

use super::*;

/// `search_site`の`type`に渡せる値（WordPressの`/wp/v2/search`の`type`）
const SEARCH_TYPES: &[&str] = &["post", "term", "post-format"];

/// 一覧で、説明を切り詰める文字数
const LIST_DESCRIPTION_CHARS: usize = 200;

/// `search_site`の引数
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SearchQuery {
    search: String,
    kind: &'static str,
    subtypes: Vec<String>,
    per_page: u32,
    page: u32,
}

/// 省略できる文字列の引数。空・空白だけは断る
pub(super) fn optional_text_arg(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
            Ok(Some(s.trim().to_string()))
        }
        Some(_) => Err(McpError::InvalidParams(format!(
            "{key} must be a non-empty string"
        ))),
    }
}

/// 1ページを読む一覧の`per_page`（1〜100）と`page`（1から）
pub(super) fn page_args(
    args: &HashMap<String, serde_json::Value>,
    default_per_page: u32,
) -> Result<(u32, u32), McpError> {
    let number = |key: &str, max: u64| -> Result<Option<u32>, McpError> {
        match args.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => positive_integer_id(value)
                .filter(|n| *n <= max)
                .map(|n| Some(n as u32))
                .ok_or_else(|| {
                    McpError::InvalidParams(format!("{key} must be an integer from 1 to {max}"))
                }),
        }
    };
    let per_page = number("per_page", 100)?.unwrap_or(default_per_page);
    let page = number("page", u64::from(u32::MAX))?.unwrap_or(1);
    Ok((per_page, page))
}

/// `search_site`の引数を確かめる
pub(super) fn search_query_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<SearchQuery, McpError> {
    let search = optional_text_arg(args, "search")?
        .ok_or_else(|| McpError::InvalidParams("Missing search".to_string()))?;
    let kind = match optional_text_arg(args, "type")? {
        None => "post",
        Some(kind) => SEARCH_TYPES
            .iter()
            .copied()
            .find(|t| *t == kind)
            .ok_or_else(|| {
                McpError::InvalidParams(format!("type must be one of: {}", SEARCH_TYPES.join(", ")))
            })?,
    };
    let subtypes = match optional_text_arg(args, "subtype")? {
        None => Vec::new(),
        Some(subtype) => {
            let subtypes: Vec<String> = subtype.split(',').map(|s| s.trim().to_string()).collect();
            if !subtypes.iter().all(|s| is_slug(s)) {
                return Err(McpError::InvalidParams(
                    "subtype must be post type or taxonomy names (e.g. 'page' or 'post,page'), lowercase letters, digits, '_' and '-'".to_string(),
                ));
            }
            subtypes
        }
    };
    let (per_page, page) = page_args(args, 10)?;
    Ok(SearchQuery {
        search,
        kind,
        subtypes,
        per_page,
        page,
    })
}

/// WordPressの`{raw, rendered}`か文字列の値を、文字だけにする（文字参照も
/// 戻す。`html_to_plain_text`は`&`を`&amp;`のまま返す）
fn plain_field(value: Option<&serde_json::Value>) -> String {
    let text = match value {
        Some(serde_json::Value::String(s)) => s.as_str(),
        Some(serde_json::Value::Object(object)) => object
            .get("rendered")
            .or_else(|| object.get("raw"))
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        _ => "",
    };
    super::post_structure::decode_entities(&html_to_plain_text(text))
        .trim()
        .to_string()
}

/// 権限が無くて断られたときに、何の権限が要るかを添える
fn explain_denied(error: McpError, needs: &str) -> McpError {
    if is_edit_context_denied(&error) {
        McpError::ExternalApi(format!(
            "{error}. {needs}, and the WordPress user in the mcp-rs config may not have it"
        ))
    } else {
        error
    }
}

impl WordPressHandler {
    /// `search_site`（#786）。1ページだけを読む
    pub(super) async fn search_site(&self, query: &SearchQuery) -> Result<String, McpError> {
        // `Serializer`は`Send`でないので、`await`の前に作り終える
        let url = {
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            params
                .append_pair("search", &query.search)
                .append_pair("type", query.kind)
                .append_pair("per_page", &query.per_page.to_string())
                .append_pair("page", &query.page.to_string());
            if !query.subtypes.is_empty() {
                params.append_pair("subtype", &query.subtypes.join(","));
            }
            format!("{}/wp-json/wp/v2/search?{}", self.base_url, params.finish())
        };
        let (items, total_pages, total): (Vec<serde_json::Value>, u32, u64) = match self
            .execute_request_with_retry_capturing_total_pages(
                self.authed(self.client.get(&url)),
                None,
            )
            .await
        {
            Ok(read) => read,
            Err(error) if is_invalid_page_number_error(&error) => {
                return Err(McpError::InvalidParams(format!(
                    "page {} is past the last page of the results",
                    query.page
                )));
            }
            Err(error) => return Err(error),
        };
        if items.is_empty() {
            return Ok(format!(
                "No {} matched '{}'",
                if query.kind == "term" {
                    "terms"
                } else {
                    "published items"
                },
                query.search
            ));
        }
        let results: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "id": item.get("id"),
                    "title": plain_field(item.get("title")),
                    "url": item.get("url"),
                    "type": item.get("type"),
                    "subtype": item.get("subtype"),
                })
            })
            .collect();
        Ok(format!(
            "Found {} results for '{}' (page {} of {}, {} per page; {} in total):\n{}",
            results.len(),
            query.search,
            query.page,
            total_pages.max(1),
            query.per_page,
            // `X-WP-Total`が無いときは、読んだ数
            total.max(results.len() as u64),
            serde_json::to_string_pretty(&results).unwrap_or_default()
        ))
    }

    /// `get_plugins`（#786）。WordPressの`activate_plugins`の権限が要る
    pub(super) async fn get_plugins_text(&self, status: Option<&str>) -> Result<String, McpError> {
        let mut url = format!("{}/wp-json/wp/v2/plugins", self.base_url);
        if let Some(status) = status {
            url = format!("{url}?status={status}");
        }
        let plugins: Vec<serde_json::Value> = self
            .execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
            .map_err(|error| {
                explain_denied(
                    error,
                    "Listing plugins needs the activate_plugins capability (administrators have it)",
                )
            })?;
        let summary: Vec<serde_json::Value> = plugins
            .iter()
            .map(|plugin| {
                serde_json::json!({
                    "plugin": plugin.get("plugin"),
                    "name": plain_field(plugin.get("name")),
                    "version": plugin.get("version"),
                    "status": plugin.get("status"),
                    "description": truncate_chars_with_ellipsis(
                        &plain_field(plugin.get("description")),
                        LIST_DESCRIPTION_CHARS
                    ),
                })
            })
            .collect();
        Ok(format!(
            "Found {} plugins (status 'active' or 'network-active' means in use):\n{}",
            summary.len(),
            serde_json::to_string_pretty(&summary).unwrap_or_default()
        ))
    }

    /// `get_themes`（#786）。すべてのテーマを読むには`switch_themes`の権限が
    /// 要る。無ければ、使っているテーマだけを読む（投稿を編集できれば読める）
    pub(super) async fn get_themes_text(&self) -> Result<String, McpError> {
        let url = format!("{}/wp-json/wp/v2/themes", self.base_url);
        let (themes, note): (Vec<serde_json::Value>, &str) = match self
            .execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
        {
            Ok(themes) => (themes, ""),
            Err(error) if is_edit_context_denied(&error) => {
                let themes = self
                    .execute_request_with_retry(
                        self.authed(self.client.get(format!("{url}?status=active"))),
                    )
                    .await
                    .map_err(|error| {
                        explain_denied(
                            error,
                            "Reading the active theme needs the edit_posts capability",
                        )
                    })?;
                (
                    themes,
                    " (only the active theme: listing every theme needs the switch_themes capability, which the WordPress user in the mcp-rs config does not have)",
                )
            }
            Err(error) => return Err(error),
        };
        let summary: Vec<serde_json::Value> = themes
            .iter()
            .map(|theme| {
                let stylesheet = theme.get("stylesheet").and_then(|v| v.as_str());
                let template = theme.get("template").and_then(|v| v.as_str());
                let mut item = serde_json::json!({
                    "stylesheet": stylesheet,
                    "name": plain_field(theme.get("name")),
                    "version": theme.get("version"),
                    "status": theme.get("status"),
                });
                // ブロックテーマか（WordPress 6.3から返す）。メニューの扱いが違う
                if let Some(block_theme) = theme.get("is_block_theme") {
                    item["is_block_theme"] = block_theme.clone();
                }
                if let (Some(stylesheet), Some(template)) = (stylesheet, template) {
                    if stylesheet != template {
                        item["parent_theme"] = serde_json::json!(template);
                    }
                }
                item
            })
            .collect();
        Ok(format!(
            "Found {} themes{} (status 'active' is the theme in use):\n{}",
            summary.len(),
            note,
            serde_json::to_string_pretty(&summary).unwrap_or_default()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(value: serde_json::Value) -> HashMap<String, serde_json::Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn test_search_query_arg() {
        let query = search_query_arg(&args(serde_json::json!({"search": " SEO "}))).unwrap();
        assert_eq!(
            query,
            SearchQuery {
                search: "SEO".to_string(),
                kind: "post",
                subtypes: Vec::new(),
                per_page: 10,
                page: 1,
            }
        );
        let query = search_query_arg(&args(serde_json::json!({
            "search": "x", "type": "term", "subtype": "category, post_tag", "per_page": 5, "page": 2
        })))
        .unwrap();
        assert_eq!(query.kind, "term");
        assert_eq!(query.subtypes, vec!["category", "post_tag"]);
        assert_eq!((query.per_page, query.page), (5, 2));

        for (value, expected) in [
            (serde_json::json!({}), "Missing search"),
            (serde_json::json!({"search": "  "}), "non-empty"),
            (
                serde_json::json!({"search": "x", "type": "user"}),
                "type must be",
            ),
            (
                serde_json::json!({"search": "x", "subtype": "page&x=1"}),
                "subtype",
            ),
            (
                serde_json::json!({"search": "x", "subtype": "post,"}),
                "subtype",
            ),
            (
                serde_json::json!({"search": "x", "per_page": 101}),
                "per_page",
            ),
            (serde_json::json!({"search": "x", "page": 0}), "page"),
        ] {
            let error = search_query_arg(&args(value.clone())).unwrap_err();
            assert!(error.to_string().contains(expected), "{value}: {error}");
        }
    }

    #[tokio::test]
    async fn test_search_site() {
        let (base_url, requests) = spawn_routing_capturing_server(vec![(
            "/wp-json/wp/v2/search",
            serde_json::json!([
                {"id": 7, "title": "A &amp; B", "url": "https://example.com/a-b/", "type": "post", "subtype": "page"}
            ])
            .to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "search_site",
            serde_json::json!({"search": "a b", "subtype": "page"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 results for 'a b'"), "{text}");
        assert!(text.contains("\"title\": \"A & B\""), "{text}");
        assert!(text.contains("\"subtype\": \"page\""), "{text}");
        let captured = requests.lock().await.clone();
        assert_eq!(
            captured[0].0,
            "GET /wp-json/wp/v2/search?search=a+b&type=post&per_page=10&page=1&subtype=page"
        );
    }

    #[tokio::test]
    async fn test_get_plugins_and_themes() {
        let base_url = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/plugins",
                "200 OK",
                serde_json::json!([{
                    "plugin": "seo-by-rank-math/rank-math",
                    "name": "Rank Math SEO",
                    "version": "1.0.250",
                    "status": "active",
                    "description": {"raw": "SEO <b>plugin</b>", "rendered": "SEO <b>plugin</b>"}
                }])
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/themes",
                "200 OK",
                serde_json::json!([{
                    "stylesheet": "child",
                    "template": "twentytwentyfive",
                    "name": {"raw": "Child", "rendered": "Child"},
                    "version": "1.0",
                    "status": "active",
                    "is_block_theme": true
                }])
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        let plugins = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "plugins", "status": "active"}),
        )
        .await
        .unwrap();
        let text = tool_text(&plugins);
        assert!(text.starts_with("Found 1 plugins"), "{text}");
        assert!(text.contains("\"plugin\": \"seo-by-rank-math/rank-math\""));
        assert!(text.contains("\"description\": \"SEO plugin\""), "{text}");

        let themes = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "themes"}),
        )
        .await
        .unwrap();
        let text = tool_text(&themes);
        assert!(text.starts_with("Found 1 themes (status"), "{text}");
        assert!(
            text.contains("\"parent_theme\": \"twentytwentyfive\""),
            "{text}"
        );
        assert!(text.contains("\"is_block_theme\": true"), "{text}");

        let error = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "plugins", "status": "all"}),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("status"), "{error}");
    }

    #[tokio::test]
    async fn test_plugins_and_themes_without_permission() {
        let forbidden = r#"{"code":"rest_cannot_view_plugins","message":"Sorry, you are not allowed to manage plugins for this site.","data":{"status":403}}"#;
        let base_url = spawn_routing_server(vec![
            ("/wp-json/wp/v2/plugins", "403 Forbidden", forbidden.to_string()),
            (
                "/wp-json/wp/v2/themes?status=active",
                "200 OK",
                serde_json::json!([{
                    "stylesheet": "twentytwentyfive",
                    "template": "twentytwentyfive",
                    "name": {"rendered": "Twenty Twenty-Five"},
                    "status": "active"
                }])
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/themes",
                "403 Forbidden",
                r#"{"code":"rest_cannot_view_themes","message":"Sorry, you are not allowed to view themes.","data":{"status":403}}"#
                    .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        let error = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "plugins"}),
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("needs the activate_plugins capability"),
            "{error}"
        );
        let themes = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "themes"}),
        )
        .await
        .unwrap();
        let text = tool_text(&themes);
        assert!(text.contains("only the active theme"), "{text}");
        assert!(!text.contains("parent_theme"), "{text}");
    }
}
