//! まとめたツール（#926）。一覧に出すツールの名前と引数から、もとの処理を
//! 選ぶ
//!
//! まとめるのは、同じ段階のツールだけ（読み取りは読み取りと、削除は削除と）。
//! APIキー・トークンの`tools`と、注釈（`readOnlyHint`等）は、ツールの単位で
//! 決まるため

use super::*;

/// `delete_item`の`type`と、もとの処理・その処理でのIDの引数
const DELETE_TYPES: &[(&str, &str, &str)] = &[
    ("post", "delete_post", "post_id"),
    ("comment", "delete_comment", "comment_id"),
    ("media", "delete_media", "media_id"),
    ("term", "delete_term", "term_id"),
    ("menu_item", "delete_menu_item", "item_id"),
];

/// `delete_item`の`type`なら、その値（監査ログ用。知らない値は書かない）
pub(super) fn delete_item_type(
    arguments: &Option<HashMap<String, serde_json::Value>>,
) -> Option<&'static str> {
    let given = arguments.as_ref()?.get("type")?.as_str()?;
    DELETE_TYPES
        .iter()
        .find(|(name, _, _)| *name == given)
        .map(|(name, _, _)| *name)
}

/// 選ぶ引数（`type`・`check`等）を取り出す。無い・知らない値なら、使える値を
/// 並べたエラー
fn choice<'a>(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
    choices: &[(&'a str, &'a str)],
) -> Result<&'a str, McpError> {
    let known = || {
        choices
            .iter()
            .map(|(name, _)| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let given = match args.get(key) {
        None | Some(serde_json::Value::Null) => {
            return Err(McpError::InvalidParams(format!(
                "Missing {key} (one of {})",
                known()
            )))
        }
        Some(value) => value.as_str().unwrap_or_default(),
    };
    choices
        .iter()
        .find(|(name, _)| *name == given)
        .map(|(_, operation)| *operation)
        .ok_or_else(|| {
            McpError::InvalidParams(format!("Unknown {key} (must be one of {})", known()))
        })
}

/// 真偽値で渡す引数。`false`は、渡さないのと同じに扱う
const FLAG_ARGUMENTS: &[&str] = &["missing_alt", "unused"];

/// 引数があるか（`null`は、無いのと同じ）。`false`を無いものとするのは、
/// 真偽値の引数だけ。IDに`false`を渡されたときに、IDが無いときの動き
/// （一覧）へ切り替えないため。合わないIDは、もとの処理が断る
fn given(args: &HashMap<String, serde_json::Value>, key: &str) -> bool {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(false)) => !FLAG_ARGUMENTS.contains(&key),
        Some(_) => true,
    }
}

/// いっしょに使えない引数が渡されていたら断る
fn refuse_together(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
    others: &[&str],
) -> Result<(), McpError> {
    match others.iter().find(|other| given(args, other)) {
        Some(other) if given(args, key) => Err(McpError::InvalidParams(format!(
            "{key} and {other} cannot be used together"
        ))),
        _ => Ok(()),
    }
}

/// まとめたツール（一覧に出す名前と引数）から、もとの処理の名前と引数を
/// 決める（#926）。まとめていないツールは、そのまま返す
pub(super) fn operation_for(mut params: ToolCallParams) -> Result<ToolCallParams, McpError> {
    let args = params.arguments.get_or_insert_with(HashMap::new);
    let operation = match params.name.as_str() {
        "check_site" => {
            let operation = choice(
                args,
                "check",
                &[
                    ("connection", "wordpress_health_check"),
                    ("site_health", "get_site_health"),
                ],
            )?;
            args.remove("check");
            operation
        }
        "get_site_info" => {
            let operation = choice(
                args,
                "type",
                &[
                    ("plugins", "get_plugins"),
                    ("themes", "get_themes"),
                    ("users", "get_users"),
                    ("post_types", "get_post_types"),
                    ("taxonomies", "get_taxonomies"),
                ],
            )?;
            args.remove("type");
            operation
        }
        "get_post" => {
            let format = args.get("format").and_then(|v| v.as_str());
            if format != Some("blocks") && given(args, "block") {
                return Err(McpError::InvalidParams(
                    "block needs format 'blocks'".to_string(),
                ));
            }
            match format {
                Some("markdown") => {
                    args.remove("format");
                    "get_post_markdown"
                }
                Some("blocks") => {
                    args.remove("format");
                    "get_post_blocks"
                }
                _ => "get_post",
            }
        }
        "check_post" => {
            let operation = choice(
                args,
                "check",
                &[
                    ("structure", "check_post_structure"),
                    ("social_preview", "check_social_preview"),
                ],
            )?;
            args.remove("check");
            operation
        }
        "get_revisions" => {
            refuse_together(args, "revision_id", &["from_revision_id", "to_revision_id"])?;
            if given(args, "from_revision_id") {
                "compare_revisions"
            } else if given(args, "to_revision_id") {
                return Err(McpError::InvalidParams(
                    "to_revision_id needs from_revision_id".to_string(),
                ));
            } else if given(args, "revision_id") {
                "get_revision"
            } else {
                "get_revisions"
            }
        }
        "get_media" => {
            // 真偽値の引数は、どの処理にするかを決める前に確かめる。
            // `"false"`・`0`等を渡されたときに、渡されたものとして、使われて
            // いないメディアを探す処理（本文も読む）にしない（v0.34.0の前の
            // レビュー、PR #943）
            for flag in FLAG_ARGUMENTS {
                if !matches!(
                    args.get(*flag),
                    None | Some(serde_json::Value::Null | serde_json::Value::Bool(_))
                ) {
                    return Err(McpError::InvalidParams(format!(
                        "{flag} must be true or false"
                    )));
                }
            }
            refuse_together(args, "media_id", &["missing_alt", "unused"])?;
            refuse_together(args, "unused", &["missing_alt"])?;
            if given(args, "media_id") {
                "get_media_item"
            } else if given(args, "unused") {
                args.remove("unused");
                "get_unused_media"
            } else {
                args.remove("unused");
                "get_media"
            }
        }
        "get_menus" => {
            if given(args, "menu_id") {
                "get_menu_items"
            } else {
                "get_menus"
            }
        }
        "delete_item" => {
            let choices: Vec<(&str, &str)> = DELETE_TYPES
                .iter()
                .map(|(name, operation, _)| (*name, *operation))
                .collect();
            let operation = choice(args, "type", &choices)?;
            args.remove("type");
            let id_key = DELETE_TYPES
                .iter()
                .find(|(_, name, _)| *name == operation)
                .map(|(_, _, key)| *key)
                .unwrap_or("id");
            // もとの処理は、IDの確かめ方が揃っていない（`0`や小数を通すものが
            // ある）ので、ここで確かめる
            let id = match args.remove("id") {
                None | Some(serde_json::Value::Null) => {
                    return Err(McpError::InvalidParams("Missing id".to_string()))
                }
                Some(id) => positive_integer_id(&id).ok_or_else(|| {
                    McpError::InvalidParams("id must be a positive integer".to_string())
                })?,
            };
            args.insert(id_key.to_string(), serde_json::json!(id));
            // ほかの種類の引数は使わない（`type`が`post`でないときの
            // `post_type`、`term`でないときの`taxonomy`）
            if operation != "delete_post" {
                args.remove("post_type");
            }
            if operation != "delete_term" {
                args.remove("taxonomy");
            }
            if operation == "delete_menu_item" {
                args.remove("force");
            }
            operation
        }
        // なくしたツールの名前（#951）は、もとの処理の名前でもあるが、
        // 呼べるのは、まとめたツールからだけ
        name if replacement_of(name).is_some() => {
            return Err(McpError::ToolNotFound(params.name));
        }
        _ => return Ok(params),
    };
    params.name = operation.to_string();
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: serde_json::Value) -> Result<(String, serde_json::Value), String> {
        let arguments = serde_json::from_value(args).unwrap();
        operation_for(ToolCallParams {
            name: name.to_string(),
            arguments: Some(arguments),
        })
        .map(|params| {
            (
                params.name,
                serde_json::to_value(params.arguments.unwrap()).unwrap(),
            )
        })
        .map_err(|e| e.to_string())
    }

    fn ok(name: &str, args: serde_json::Value) -> (String, serde_json::Value) {
        call(name, args).unwrap()
    }

    /// まとめたツールは、引数で、もとの処理を選ぶ
    #[test]
    fn test_operation_for_consolidated_tools() {
        use serde_json::json;
        let op = |name: &str, args| ok(name, args).0;
        assert_eq!(
            op("check_site", json!({"check": "connection"})),
            "wordpress_health_check"
        );
        assert_eq!(
            op("check_site", json!({"check": "site_health"})),
            "get_site_health"
        );
        assert_eq!(
            ok(
                "get_site_info",
                json!({"type": "plugins", "status": "active"})
            ),
            ("get_plugins".to_string(), json!({"status": "active"}))
        );
        for (kind, operation) in [
            ("themes", "get_themes"),
            ("users", "get_users"),
            ("post_types", "get_post_types"),
            ("taxonomies", "get_taxonomies"),
        ] {
            assert_eq!(op("get_site_info", json!({"type": kind})), operation);
        }
        assert_eq!(op("get_post", json!({"post_id": 1})), "get_post");
        assert_eq!(
            ok("get_post", json!({"post_id": 1, "format": "text"})),
            (
                "get_post".to_string(),
                json!({"post_id": 1, "format": "text"})
            )
        );
        assert_eq!(
            ok("get_post", json!({"post_id": 1, "format": "markdown"})),
            ("get_post_markdown".to_string(), json!({"post_id": 1}))
        );
        assert_eq!(
            ok(
                "get_post",
                json!({"post_id": 1, "format": "blocks", "block": "3.1"})
            ),
            (
                "get_post_blocks".to_string(),
                json!({"post_id": 1, "block": "3.1"})
            )
        );
        assert_eq!(
            op("check_post", json!({"post_id": 1, "check": "structure"})),
            "check_post_structure"
        );
        assert_eq!(
            op(
                "check_post",
                json!({"post_id": 1, "check": "social_preview"})
            ),
            "check_social_preview"
        );
        assert_eq!(op("get_revisions", json!({"post_id": 1})), "get_revisions");
        assert_eq!(
            op("get_revisions", json!({"post_id": 1, "revision_id": 5})),
            "get_revision"
        );
        assert_eq!(
            op(
                "get_revisions",
                json!({"post_id": 1, "from_revision_id": 5, "to_revision_id": 6})
            ),
            "compare_revisions"
        );
        assert_eq!(op("get_media", json!({})), "get_media");
        assert_eq!(
            ok("get_media", json!({"missing_alt": true, "unused": false})),
            ("get_media".to_string(), json!({"missing_alt": true}))
        );
        assert_eq!(op("get_media", json!({"media_id": 7})), "get_media_item");
        assert_eq!(
            ok("get_media", json!({"unused": true})),
            ("get_unused_media".to_string(), json!({}))
        );
        assert_eq!(op("get_menus", json!({})), "get_menus");
        assert_eq!(op("get_menus", json!({"menu_id": 2})), "get_menu_items");
        // まとめていないツールは、そのまま
        assert_eq!(
            ok("create_post", json!({"title": "t", "type": "x"})),
            (
                "create_post".to_string(),
                json!({"title": "t", "type": "x"})
            )
        );
    }

    /// `delete_item`は、`type`でもとの処理を選び、`id`をその処理の引数にする。
    /// ほかの種類の引数は渡さない
    #[test]
    fn test_operation_for_delete_item() {
        use serde_json::json;
        assert_eq!(
            ok(
                "delete_item",
                json!({"type": "post", "id": 3, "post_type": "page", "force": true, "taxonomy": "category"})
            ),
            (
                "delete_post".to_string(),
                json!({"post_id": 3, "post_type": "page", "force": true})
            )
        );
        assert_eq!(
            ok(
                "delete_item",
                json!({"type": "comment", "id": 4, "post_type": "page"})
            ),
            ("delete_comment".to_string(), json!({"comment_id": 4}))
        );
        assert_eq!(
            ok(
                "delete_item",
                json!({"type": "media", "id": 5, "force": true})
            ),
            (
                "delete_media".to_string(),
                json!({"media_id": 5, "force": true})
            )
        );
        assert_eq!(
            ok(
                "delete_item",
                json!({"type": "term", "id": 6, "taxonomy": "post_tag", "force": true})
            ),
            (
                "delete_term".to_string(),
                json!({"term_id": 6, "taxonomy": "post_tag", "force": true})
            )
        );
        assert_eq!(
            ok(
                "delete_item",
                json!({"type": "menu_item", "id": 7, "force": true})
            ),
            ("delete_menu_item".to_string(), json!({"item_id": 7}))
        );
        // `id`のほかの名前のIDは、対象にしない
        for args in [
            json!({"type": "post", "post_id": 3}),
            json!({"type": "post", "id": null}),
        ] {
            assert_eq!(
                call("delete_item", args).unwrap_err(),
                "Invalid parameters: Missing id"
            );
        }
        for id in [json!(0), json!(-1), json!(1.5), json!("7"), json!([7])] {
            assert_eq!(
                call("delete_item", json!({"type": "post", "id": id})).unwrap_err(),
                "Invalid parameters: id must be a positive integer"
            );
        }
        assert_eq!(
            ok("delete_item", json!({"type": "media", "id": 7.0})),
            ("delete_media".to_string(), json!({"media_id": 7}))
        );
        let missing = call("delete_item", json!({"id": 3})).unwrap_err();
        assert!(missing.contains("Missing type"), "{missing}");
        assert!(missing.contains("'menu_item'"), "{missing}");
        let unknown = call("delete_item", json!({"type": "user", "id": 3})).unwrap_err();
        assert!(unknown.contains("Unknown type"), "{unknown}");
        // 渡された値は、エラーに書かない
        assert!(!unknown.contains("user"), "{unknown}");
    }

    /// 選べない組み合わせ・足りない引数は断る
    #[test]
    fn test_operation_for_refuses_ambiguous_arguments() {
        use serde_json::json;
        for (name, args, text) in [
            ("check_site", json!({}), "Missing check"),
            ("check_site", json!({"check": 1}), "Unknown check"),
            ("get_site_info", json!({}), "Missing type"),
            ("check_post", json!({"post_id": 1}), "Missing check"),
            (
                "get_post",
                json!({"post_id": 1, "block": "2"}),
                "block needs format 'blocks'",
            ),
            (
                "get_post",
                json!({"post_id": 1, "format": "markdown", "block": "2"}),
                "block needs format 'blocks'",
            ),
            (
                "get_revisions",
                json!({"post_id": 1, "revision_id": 2, "from_revision_id": 3}),
                "revision_id and from_revision_id cannot be used together",
            ),
            (
                "get_revisions",
                json!({"post_id": 1, "to_revision_id": 3}),
                "to_revision_id needs from_revision_id",
            ),
            (
                "get_media",
                json!({"media_id": 2, "unused": true}),
                "media_id and unused cannot be used together",
            ),
            (
                "get_media",
                json!({"missing_alt": true, "unused": true}),
                "unused and missing_alt cannot be used together",
            ),
            (
                "get_media",
                json!({"unused": "false"}),
                "unused must be true or false",
            ),
            (
                "get_media",
                json!({"unused": 0}),
                "unused must be true or false",
            ),
            (
                "get_media",
                json!({"missing_alt": "true"}),
                "missing_alt must be true or false",
            ),
        ] {
            let error = call(name, args.clone()).unwrap_err();
            assert!(error.contains(text), "{name} {args}: {error}");
        }
    }

    /// 監査ログに、まとめたツールの名前・対象のID・種類を残す
    #[tokio::test]
    async fn test_delete_item_is_audited_with_its_type() {
        let (base_url, captured) =
            spawn_body_capturing_server(comment_json(1, "trash", 0).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "delete_item",
            serde_json::json!({"type": "comment", "id": 1}),
        )
        .await
        .unwrap();
        assert_eq!(tool_text(&result), "Deleted comment ID 1 (moved to trash)");
        let entries = handler.audit_logger.get_all_entries().await;
        let entry = entries.last().unwrap();
        assert_eq!(entry.action.as_deref(), Some("delete_item"));
        assert_eq!(
            entry.metadata.get("target_id").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            entry.metadata.get("target_type").map(String::as_str),
            Some("comment")
        );
        assert_eq!(captured.lock().await.len(), 1);
    }

    /// IDに`false`を渡しても、IDが無いときの動き（一覧）にしない
    #[tokio::test]
    async fn test_false_id_does_not_switch_to_the_list() {
        use serde_json::json;
        for (name, args, operation) in [
            ("get_media", json!({"media_id": false}), "get_media_item"),
            ("get_menus", json!({"menu_id": false}), "get_menu_items"),
            (
                "get_revisions",
                json!({"post_id": 1, "revision_id": false}),
                "get_revision",
            ),
            (
                "get_revisions",
                json!({"post_id": 1, "from_revision_id": false}),
                "compare_revisions",
            ),
        ] {
            let params = ToolCallParams {
                name: name.to_string(),
                arguments: Some(serde_json::from_value(args.clone()).unwrap()),
            };
            assert_eq!(operation_for(params).unwrap().name, operation, "{args}");
        }
        // 真偽値の引数の`false`は、渡さないのと同じ
        let params = ToolCallParams {
            name: "get_media".to_string(),
            arguments: Some(
                serde_json::from_value(json!({"unused": false, "missing_alt": false})).unwrap(),
            ),
        };
        assert_eq!(operation_for(params).unwrap().name, "get_media");

        let (base_url, captured) = spawn_body_capturing_server("[]".to_string()).await;
        let handler = handler_for_local_server(base_url);
        for (name, args) in [
            ("get_revisions", json!({"post_id": 1, "revision_id": false})),
            (
                "get_revisions",
                json!({"post_id": 1, "from_revision_id": false}),
            ),
            ("get_media", json!({"media_id": false})),
            ("get_menus", json!({"menu_id": false})),
        ] {
            let result = call_tool_with(&handler, name, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(_))),
                "{name} {args}: {result:?}"
            );
        }
        assert!(captured.lock().await.is_empty());
    }

    /// `update_comments`は、本文も変える（以前の`update_comment`の`content`）
    #[tokio::test]
    async fn test_update_comments_changes_the_text() {
        use serde_json::json;
        let (base_url, captured) =
            spawn_body_capturing_server(comment_json(1, "approved", 0).to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = call_tool_with(
            &handler,
            "update_comments",
            json!({"comments": [
                {"comment_id": 1, "content": "直した本文"},
                {"comment_id": 2, "status": "approve", "content": "直した本文"}
            ]}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(result["isError"], false, "{text}");
        assert!(text.starts_with("Changed 2 comments:"), "{text}");
        assert!(
            text.contains("- ID 1 on post 7: text changed (status: approved)"),
            "{text}"
        );
        assert!(
            text.contains("- ID 2 on post 7: now approved, text changed"),
            "{text}"
        );
        // 本文そのものは、結果に書かない
        assert!(!text.contains("直した本文"), "{text}");
        {
            let bodies = captured.lock().await;
            let sent: Vec<serde_json::Value> = bodies
                .iter()
                .map(|body| serde_json::from_str(body).unwrap())
                .collect();
            assert_eq!(
                sent,
                [
                    json!({"content": "直した本文"}),
                    json!({"status": "approve", "content": "直した本文"})
                ]
            );
        }

        for (name, args, message) in [
            (
                "update_comments",
                json!({"comments": [{"comment_id": 1, "content": " "}]}),
                "comments[0]: content must be a non-empty string",
            ),
            (
                "update_comments",
                json!({"comments": [{"comment_id": 1, "content": 5}]}),
                "comments[0]: content must be a non-empty string",
            ),
        ] {
            let result = call_tool_with(&handler, name, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref text)) if text == message),
                "{name} {args}: {result:?}"
            );
        }
    }

    /// `update_settings`は、トップページの設定の読めない値を、送る前に断り、
    /// 保存された値が違えば、できたとは言わない（以前の`set_front_page`と同じ）
    #[tokio::test]
    async fn test_update_settings_checks_the_front_page() {
        use serde_json::json;
        let (base_url, captured) = spawn_body_capturing_server(
            json!({"show_on_front": "posts", "page_on_front": 0}).to_string(),
        )
        .await;
        let handler = handler_for_local_server(base_url);
        for (name, args, message) in [
            (
                "update_settings",
                json!({"show_on_front": "blog"}),
                "show_on_front must be 'page' or 'posts'",
            ),
            (
                "update_settings",
                json!({"show_on_front": true}),
                "show_on_front must be 'page' or 'posts'",
            ),
        ] {
            let result = call_tool_with(&handler, name, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref text)) if text == message),
                "{name} {args}: {result:?}"
            );
        }
        for args in [
            json!({"page_on_front": "nine"}),
            json!({"page_for_posts": -1}),
        ] {
            let result = call_tool_with(&handler, "update_settings", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(_))),
                "{args}: {result:?}"
            );
        }
        assert!(captured.lock().await.is_empty());

        // WordPressが、求めたとおりに保存しなかった
        let result = call_tool_with(
            &handler,
            "update_settings",
            json!({"show_on_front": "page", "page_on_front": 9}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref text)) if text.contains("did not save the front page as asked")),
            "{result:?}"
        );
        // トップページの設定を渡していなければ、確かめない
        let result = call_tool_with(&handler, "update_settings", json!({"title": "t"}))
            .await
            .unwrap();
        assert_eq!(result["isError"], false);
    }

    /// 知らない`type`は、監査ログに書かない
    #[test]
    fn test_delete_item_type_for_the_audit_log() {
        let args = |value: serde_json::Value| -> Option<HashMap<String, serde_json::Value>> {
            Some(serde_json::from_value(value).unwrap())
        };
        assert_eq!(
            delete_item_type(&args(serde_json::json!({"type": "menu_item", "id": 1}))),
            Some("menu_item")
        );
        for value in [
            serde_json::json!({"type": "secret-value"}),
            serde_json::json!({"type": 1}),
            serde_json::json!({}),
        ] {
            assert_eq!(delete_item_type(&args(value)), None);
        }
        assert_eq!(delete_item_type(&None), None);
    }
}
