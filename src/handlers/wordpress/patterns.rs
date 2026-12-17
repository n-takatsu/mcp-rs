//! 再利用ブロック（パターン）と、登録されたブロックパターン（#786）
//!
//! 再利用ブロックは、利用者がエディターで作り、使い回す部品（WordPress 6.3
//! からは「パターン」と呼び、同期するものとしないものがある）。投稿の種類
//! `wp_block`で、`/wp/v2/blocks`で読み書きする。登録されたブロックパターン
//! （`/wp/v2/block-patterns/patterns`。WordPress 6.0から）は、本体・テーマ・
//! プラグインが用意する、本文のひな形で、読むだけ

use super::*;

/// 1つの本文として返す文字数の上限
const MAX_PATTERN_CONTENT_CHARS: usize = 100_000;

/// 一覧で、説明を切り詰める文字数
const PATTERN_DESCRIPTION_CHARS: usize = 200;

/// 同期しないパターンの`wp_pattern_sync_status`の値（WordPress 6.3から）
const UNSYNCED: &str = "unsynced";

/// 再利用ブロックが同期するか。WordPress 6.3からは、応答の最上位に
/// `wp_pattern_sync_status`があり、`meta`からは除かれる（PR #889の
/// レビュー）。最上位に無ければ`meta`を見る。どちらにも無い（6.3より前）
/// ものは、同期する
fn is_synced(block: &serde_json::Value) -> bool {
    block
        .get("wp_pattern_sync_status")
        .or_else(|| block.pointer("/meta/wp_pattern_sync_status"))
        .and_then(|v| v.as_str())
        != Some(UNSYNCED)
}

/// 投稿の本文に置く、再利用ブロックの参照
fn reference_markup(id: u64) -> String {
    format!("<!-- wp:block {{\"ref\":{id}}} /-->")
}

/// 再利用ブロックの、どこに置くかの案内
fn placement_note(id: u64, synced: bool) -> String {
    if synced {
        format!(
            "To place it in a post, put {} in the content; a change to the block shows everywhere it is placed",
            reference_markup(id)
        )
    } else {
        "It is not synced: to use it, copy its content into a post (get_reusable_blocks with block_id)".to_string()
    }
}

/// 本文を、上限で切る
fn limited_content(content: &str) -> String {
    if content.chars().count() > MAX_PATTERN_CONTENT_CHARS {
        format!(
            "{}\n[cut at {} characters]",
            content
                .chars()
                .take(MAX_PATTERN_CONTENT_CHARS)
                .collect::<String>(),
            MAX_PATTERN_CONTENT_CHARS
        )
    } else {
        content.to_string()
    }
}

/// `max_chars`文字に収まるだけの項目を、途中で切らずにJSONの配列にする
/// （#910）。1つだけで上限を超える項目は、名前だけにする（PR #917の
/// レビュー）。返すのは、入れた項目の数とJSON
fn whole_items(items: &[serde_json::Value], max_chars: usize) -> (usize, String) {
    // 字下げ・区切りの分も数えるため、1つの項目の配列として数える
    let size = |item: &serde_json::Value| {
        serde_json::to_string_pretty(std::slice::from_ref(item))
            .unwrap_or_default()
            .chars()
            .count()
    };
    let mut listed = Vec::new();
    let mut chars = 0;
    for item in items {
        let mut item = item.clone();
        if size(&item) > max_chars {
            item = serde_json::json!({
                "name": item.get("name"),
                "note": "too long to list: read it with name"
            });
        }
        chars += size(&item);
        if chars > max_chars {
            break;
        }
        listed.push(item);
    }
    (
        listed.len(),
        serde_json::to_string_pretty(&listed).unwrap_or_default(),
    )
}

/// 再利用ブロックの`{raw, rendered}`の値の、原文
fn raw_field(block: &serde_json::Value, key: &str) -> String {
    block
        .get(key)
        .and_then(|v| v.get("raw").or_else(|| v.get("rendered")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 1つの登録されたパターンが、`category`・`search`に合うか
fn pattern_matches(
    pattern: &serde_json::Value,
    category: Option<&str>,
    search: Option<&str>,
) -> bool {
    let strings = |key: &str| -> Vec<String> {
        pattern
            .get(key)
            .and_then(|v| v.as_array())
            .map(|values| {
                values
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    if let Some(category) = category {
        if !strings("categories").iter().any(|c| c == category) {
            return false;
        }
    }
    match search {
        None => true,
        Some(search) => {
            let search = search.to_lowercase();
            let text = |key: &str| {
                pattern
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase()
            };
            ["name", "title", "description"]
                .iter()
                .any(|key| text(key).contains(&search))
                || strings("keywords")
                    .iter()
                    .any(|k| k.to_lowercase().contains(&search))
        }
    }
}

/// 権限が無い・API が無いときに、わけを添える。版が古いと言うのは、
/// ブロックパターンの経路が無い（`rest_no_route`）ときだけ。再利用
/// ブロックの404は、無いIDのこと（`rest_post_invalid_id`）なので、
/// そのまま返す（PR #889のレビュー）
fn explain_pattern_error(error: McpError, what: &str) -> McpError {
    match &error {
        McpError::ExternalApi(message)
            if what == "block patterns"
                && message.starts_with("WordPress API error 404")
                && message.contains("(rest_no_route)") =>
        {
            McpError::ExternalApi(format!(
                "{error}. The site's REST API has no {what}: it needs WordPress 6.0 or later"
            ))
        }
        _ if is_edit_context_denied(&error) => McpError::ExternalApi(format!(
            "{error}. Reading {what} needs the edit_posts capability, and the WordPress user in the mcp-rs config may not have it"
        )),
        _ => error,
    }
}

impl WordPressHandler {
    /// `get_reusable_blocks`（#786）。`block_id`があれば、その本文まで返す。
    /// 無ければ、一覧の1ページ
    pub(super) async fn get_reusable_blocks_text(
        &self,
        block_id: Option<u64>,
        search: Option<&str>,
        per_page: u32,
        page: u32,
    ) -> Result<String, McpError> {
        if let Some(id) = block_id {
            let url = format!("{}/wp-json/wp/v2/blocks/{id}", self.base_url);
            let block: serde_json::Value = self
                .execute_request_with_retry(
                    self.authed(self.client.get(&url).query(&[("context", "view")])),
                )
                .await
                .map_err(|error| explain_pattern_error(error, "reusable blocks"))?;
            let synced = is_synced(&block);
            return Ok(format!(
                "Reusable block ID {id} - Title: '{}', Status: {}, Synced: {}, Modified: {}\n{}\nContent:\n{}",
                raw_field(&block, "title"),
                block.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                if synced { "yes" } else { "no" },
                block.get("modified").and_then(|v| v.as_str()).unwrap_or(""),
                placement_note(id, synced),
                limited_content(&raw_field(&block, "content"))
            ));
        }
        let url = {
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            params
                .append_pair("context", "view")
                .append_pair("per_page", &per_page.to_string())
                .append_pair("page", &page.to_string());
            if let Some(search) = search {
                params.append_pair("search", search);
            }
            format!("{}/wp-json/wp/v2/blocks?{}", self.base_url, params.finish())
        };
        let (blocks, total_pages, total): (Vec<serde_json::Value>, u32, u64) = match self
            .execute_request_with_retry_capturing_total_pages(
                self.authed(self.client.get(&url)),
                None,
            )
            .await
        {
            Ok(read) => read,
            Err(error) if is_invalid_page_number_error(&error) => {
                return Err(McpError::InvalidParams(format!(
                    "page {page} is past the last page of the reusable blocks"
                )));
            }
            Err(error) => return Err(explain_pattern_error(error, "reusable blocks")),
        };
        let summary: Vec<serde_json::Value> = blocks
            .iter()
            .map(|block| {
                serde_json::json!({
                    "id": block.get("id"),
                    "title": raw_field(block, "title"),
                    "status": block.get("status"),
                    "synced": is_synced(block),
                    "modified": block.get("modified"),
                })
            })
            .collect();
        Ok(format!(
            "Found {} reusable blocks (page {} of {}, {} per page; {} in total). Use get_reusable_blocks with block_id for one block's content. A synced block is placed in a post with <!-- wp:block {{\"ref\":ID}} /-->:\n{}",
            summary.len(),
            page,
            total_pages.max(1),
            per_page,
            total.max(summary.len() as u64),
            serde_json::to_string_pretty(&summary).unwrap_or_default()
        ))
    }

    /// `create_reusable_block`（#786）。`content`はブロックのマークアップ
    /// （確かめ済み）。公開の状態で作る（再利用ブロックは、サイトの
    /// ページとしては見えない。下書きのものは、エディターで選べない）
    pub(super) async fn create_reusable_block(
        &self,
        title: &str,
        content: &str,
        synced: bool,
    ) -> Result<String, McpError> {
        let mut body = serde_json::json!({
            "title": title,
            "content": content,
            "status": "publish",
        });
        if !synced {
            body["meta"] = serde_json::json!({ "wp_pattern_sync_status": UNSYNCED });
        }
        let url = format!("{}/wp-json/wp/v2/blocks", self.base_url);
        info!("Creating a reusable block");
        let block: serde_json::Value = self
            .execute_request_with_retry(self.authed(self.client.post(&url).json(&body)))
            .await?;
        let id = block.get("id").and_then(|v| v.as_u64()).ok_or_else(|| {
            McpError::ExternalApi(
                "WordPress created the reusable block but did not return its ID".to_string(),
            )
        })?;
        let saved_synced = is_synced(&block);
        // WordPress 6.3より前は、同期しないものを作れず、`meta`を黙って捨てる
        let sync_note = if synced == saved_synced {
            String::new()
        } else {
            "\nWordPress saved it as synced, not as unsynced: WordPress before 6.3 has only synced reusable blocks".to_string()
        };
        Ok(format!(
            "Created reusable block ID {id} - Title: '{}', Synced: {}\n{}{}",
            raw_field(&block, "title"),
            if saved_synced { "yes" } else { "no" },
            placement_note(id, saved_synced),
            sync_note
        ))
    }

    /// `get_block_patterns`（#786）。`name`があれば、その本文まで返す。
    /// WordPressは絞り込みを受け付けないので、すべてを読んで、ここで絞る
    pub(super) async fn get_block_patterns_text(
        &self,
        name: Option<&str>,
        category: Option<&str>,
        search: Option<&str>,
    ) -> Result<String, McpError> {
        let url = format!("{}/wp-json/wp/v2/block-patterns/patterns", self.base_url);
        let patterns: Vec<serde_json::Value> = self
            .execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
            .map_err(|error| explain_pattern_error(error, "block patterns"))?;
        let text = |pattern: &serde_json::Value, key: &str| {
            pattern
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        if let Some(name) = name {
            let pattern = patterns
                .iter()
                .find(|pattern| pattern.get("name").and_then(|v| v.as_str()) == Some(name))
                .ok_or_else(|| {
                    // 確かめていない名前は入れない（監査ログに残る。PR #917の
                    // レビュー）
                    McpError::InvalidParams(
                        "No block pattern has the given name (see get_block_patterns without name)"
                            .to_string(),
                    )
                })?;
            return Ok(format!(
                "Block pattern {name} - Title: '{}', Categories: {}\nDescription: {}\nTo use it, copy its content into a post:\n{}",
                text(pattern, "title"),
                pattern
                    .get("categories")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "[]".to_string()),
                text(pattern, "description"),
                limited_content(&text(pattern, "content"))
            ));
        }
        let summary: Vec<serde_json::Value> = patterns
            .iter()
            .filter(|pattern| pattern_matches(pattern, category, search))
            .map(|pattern| {
                serde_json::json!({
                    "name": pattern.get("name"),
                    "title": text(pattern, "title"),
                    "categories": pattern.get("categories"),
                    "description": truncate_chars_with_ellipsis(
                        &text(pattern, "description"),
                        PATTERN_DESCRIPTION_CHARS
                    ),
                    "source": pattern.get("source"),
                })
            })
            .collect();
        let (listed, listing) = whole_items(&summary, MAX_PATTERN_CONTENT_CHARS);
        let more = if listed < summary.len() {
            format!(
                " Only the first {listed} are listed here: narrow them with category or search."
            )
        } else {
            String::new()
        };
        Ok(format!(
            "Found {} block patterns (of {}).{more} Use get_block_patterns with name for one pattern's content:\n{listing}",
            summary.len(),
            patterns.len(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一覧は、項目の途中で切らない（#910）
    #[test]
    fn test_whole_items() {
        let items: Vec<serde_json::Value> = (0..10)
            .map(|n| serde_json::json!({"name": format!("theme/pattern-{n}")}))
            .collect();
        let read = |json: &str| serde_json::from_str::<Vec<serde_json::Value>>(json).unwrap();
        let (listed, json) = whole_items(&items, 100_000);
        assert_eq!(listed, 10);
        assert_eq!(read(&json), items);
        let (listed, json) = whole_items(&items, 150);
        assert!((1..10).contains(&listed), "{listed}");
        assert!(json.chars().count() <= 150);
        assert_eq!(read(&json), items[..listed]);
        // 1つだけで上限を超える項目は、名前だけにして、後の項目も並べる
        // （PR #917のレビュー）
        let items = [
            serde_json::json!({"name": "theme/large", "title": "x".repeat(500)}),
            serde_json::json!({"name": "theme/small"}),
        ];
        let (listed, json) = whole_items(&items, 300);
        assert_eq!(listed, 2);
        assert!(json.chars().count() <= 300);
        assert_eq!(read(&json)[0]["name"], "theme/large");
        assert_eq!(read(&json)[1], items[1]);
    }

    #[test]
    fn test_pattern_matches() {
        let pattern = serde_json::json!({
            "name": "twentytwentyfive/cta",
            "title": "Call to action",
            "description": "A heading and a button",
            "categories": ["call-to-action", "banner"],
            "keywords": ["signup"]
        });
        assert!(pattern_matches(&pattern, None, None));
        assert!(pattern_matches(&pattern, Some("banner"), None));
        assert!(!pattern_matches(&pattern, Some("header"), None));
        assert!(pattern_matches(&pattern, None, Some("BUTTON")));
        assert!(pattern_matches(&pattern, None, Some("signup")));
        assert!(!pattern_matches(&pattern, Some("banner"), Some("footer")));
    }

    /// 同期の状態は、最上位（WordPress 6.3から）を見て、無ければ`meta`を
    /// 見る。どちらにも無ければ同期する（PR #889のレビュー）
    #[test]
    fn test_is_synced() {
        assert!(!is_synced(
            &serde_json::json!({"wp_pattern_sync_status": "unsynced", "meta": {}})
        ));
        assert!(is_synced(
            &serde_json::json!({"wp_pattern_sync_status": "", "meta": {}})
        ));
        assert!(!is_synced(
            &serde_json::json!({"meta": {"wp_pattern_sync_status": "unsynced"}})
        ));
        assert!(is_synced(&serde_json::json!({"id": 1})));
    }

    /// 版が古いと言うのは、パターンの経路が無いときだけ。無いIDの404は、
    /// そのまま返す（PR #889のレビュー）
    #[test]
    fn test_explain_pattern_error() {
        let not_found = |code: &str| {
            McpError::ExternalApi(format!(
                "WordPress API error 404 Not Found: Not found. ({code})"
            ))
        };
        let error = explain_pattern_error(not_found("rest_post_invalid_id"), "reusable blocks");
        assert!(!error.to_string().contains("WordPress 6.0"), "{error}");
        let error = explain_pattern_error(not_found("rest_no_route"), "reusable blocks");
        assert!(!error.to_string().contains("WordPress 6.0"), "{error}");
        let error = explain_pattern_error(not_found("rest_no_route"), "block patterns");
        assert!(error.to_string().contains("WordPress 6.0"), "{error}");
        let error = explain_pattern_error(
            McpError::ExternalApi(
                "WordPress API error 403 Forbidden: No. (rest_forbidden)".to_string(),
            ),
            "reusable blocks",
        );
        assert!(error.to_string().contains("edit_posts"), "{error}");
    }

    #[tokio::test]
    async fn test_reusable_block_tools() {
        let block = serde_json::json!({
            "id": 41,
            "title": {"raw": "CTA"},
            "content": {"raw": "<!-- wp:paragraph --><p>Buy</p><!-- /wp:paragraph -->"},
            "status": "publish",
            "modified": "2026-12-01T10:00:00",
            "wp_pattern_sync_status": "",
            "meta": {}
        });
        let (base_url, requests) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/blocks/41", block.to_string()),
            (
                "/wp-json/wp/v2/blocks?",
                serde_json::json!([block, {
                    "id": 42, "title": {"raw": "Footer"}, "status": "publish",
                    "wp_pattern_sync_status": "unsynced", "meta": {}
                }])
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/blocks",
                serde_json::json!({
                    "id": 43, "title": {"raw": "New"}, "status": "publish",
                    "wp_pattern_sync_status": "unsynced", "meta": {}
                })
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);

        let list = call_tool_with(
            &handler,
            "get_reusable_blocks",
            serde_json::json!({"search": "c"}),
        )
        .await
        .unwrap();
        let text = tool_text(&list);
        assert!(text.starts_with("Found 2 reusable blocks"), "{text}");
        assert!(text.contains("\"synced\": false"), "{text}");

        let one = call_tool_with(
            &handler,
            "get_reusable_blocks",
            serde_json::json!({"block_id": 41}),
        )
        .await
        .unwrap();
        let text = tool_text(&one);
        assert!(text.contains("Title: 'CTA'"), "{text}");
        assert!(text.contains("<!-- wp:block {\"ref\":41} /-->"), "{text}");
        assert!(text.ends_with("<p>Buy</p><!-- /wp:paragraph -->"), "{text}");

        let created = call_tool_with(
            &handler,
            "create_reusable_block",
            serde_json::json!({"title": "New", "content": "# Hi", "content_format": "markdown", "synced": false}),
        )
        .await
        .unwrap();
        let text = tool_text(&created);
        assert!(text.starts_with("Created reusable block ID 43"), "{text}");
        assert!(text.contains("Synced: no"), "{text}");

        let captured = requests.lock().await.clone();
        assert!(
            captured.iter().any(|(line, _)| line
                == "GET /wp-json/wp/v2/blocks?context=view&per_page=20&page=1&search=c"),
            "{captured:?}"
        );
        let (_, body) = captured
            .iter()
            .find(|(line, _)| line == "POST /wp-json/wp/v2/blocks")
            .expect("the block is created with POST");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["status"], "publish");
        assert_eq!(body["meta"]["wp_pattern_sync_status"], "unsynced");
        assert!(
            body["content"]
                .as_str()
                .unwrap()
                .starts_with("<!-- wp:heading"),
            "{body}"
        );

        // 空の名前・ブロックでない本文は、送らずに断る
        let before = requests.lock().await.len();
        for (args, expected) in [
            (
                serde_json::json!({"content": "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->"}),
                "title",
            ),
            (
                serde_json::json!({"title": "<b></b>", "content": "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->"}),
                "title",
            ),
            (
                serde_json::json!({"title": "T", "content": "<p>x</p>"}),
                "outside block comments",
            ),
            (serde_json::json!({"title": "T", "content": " "}), "content"),
            (
                serde_json::json!({"title": "T", "content": "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->", "synced": "no"}),
                "synced",
            ),
        ] {
            let error = call_tool_with(&handler, "create_reusable_block", args.clone())
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{args}: {error}");
        }
        assert_eq!(requests.lock().await.len(), before);
    }

    #[tokio::test]
    async fn test_get_block_patterns() {
        let base_url = spawn_routing_server(vec![(
            "/wp-json/wp/v2/block-patterns/patterns",
            "200 OK",
            serde_json::json!([
                {
                    "name": "theme/cta", "title": "Call to action", "description": "A button",
                    "categories": ["call-to-action"], "keywords": [], "source": "theme",
                    "content": "<!-- wp:buttons /-->"
                },
                {
                    "name": "core/footer", "title": "Footer", "description": "",
                    "categories": ["footer"], "keywords": [], "source": "core",
                    "content": "<!-- wp:group /-->"
                }
            ])
            .to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base_url);
        let list = call_tool_with(
            &handler,
            "get_block_patterns",
            serde_json::json!({"category": "call-to-action"}),
        )
        .await
        .unwrap();
        let text = tool_text(&list);
        assert!(text.starts_with("Found 1 block patterns (of 2)"), "{text}");
        assert!(
            text.contains("theme/cta") && !text.contains("core/footer"),
            "{text}"
        );

        let one = call_tool_with(
            &handler,
            "get_block_patterns",
            serde_json::json!({"name": "core/footer"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&one).ends_with("<!-- wp:group /-->"));

        let error = call_tool_with(
            &handler,
            "get_block_patterns",
            serde_json::json!({"name": "none/x"}),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("No block pattern"), "{error}");
    }
}
