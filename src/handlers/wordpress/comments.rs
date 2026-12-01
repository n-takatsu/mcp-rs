//! コメントのツール

use super::*;

/// `get_comments`の`status`で受ける、コメントの状態（#639）。`all`は、
/// 承認済みと承認待ち
pub(super) const COMMENT_LIST_STATUSES: &[&str] = &["approve", "hold", "spam", "trash", "all"];

/// `create_comment`・`update_comment`の`status`で受ける、コメントの状態（#639）
pub(super) const COMMENT_SET_STATUSES: &[&str] = &["approve", "hold", "spam", "trash"];

/// `create_comment`の既定の状態（#639）。WordPressのコメントには下書きが
/// 無いので、AIが書いた返信は承認待ちで作り、人が確かめてから公開する
pub(super) const DEFAULT_REPLY_STATUS: &str = "hold";

/// 引数`key`の、コメントの状態を読む（#639）。`allowed`の中の値だけを受ける
pub(super) fn comment_status_arg(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .filter(|s| allowed.contains(s))
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| {
                McpError::InvalidParams(format!("{key} must be one of: {}", allowed.join(", ")))
            }),
    }
}

/// コメントを1行で表す（#639）。本文は、タグを除いて200文字まで
pub(super) fn comment_summary(comment: &WordPressComment) -> String {
    let content = comment
        .content
        .get("rendered")
        .map(|c| truncate_chars_with_ellipsis(html_to_plain_text(c).trim(), 200))
        .unwrap_or_default();
    format!(
        "ID {} on post {}{} (Status: {}, Author: {}, Date: {}): {}",
        display_opt_id(comment.id),
        comment.post,
        if comment.parent > 0 {
            format!(", reply to {}", comment.parent)
        } else {
            String::new()
        },
        comment.status.as_deref().unwrap_or("unknown"),
        comment.author_name,
        comment.date.as_deref().unwrap_or("unknown"),
        content
    )
}

impl WordPressHandler {
    /// コメントの一覧。`status`を渡せば、その状態のコメント（#639）。
    /// 渡さなければ、WordPressの既定（承認済み）
    pub(super) async fn get_comments(
        &self,
        post_id: Option<u64>,
        status: Option<&str>,
    ) -> Result<Vec<WordPressComment>, McpError> {
        let (items, _total) = self
            .fetch_all_pages(|page| {
                let mut url = format!(
                    "{}/wp-json/wp/v2/comments?per_page=100&page={}",
                    self.base_url, page
                );
                if let Some(post_id) = post_id {
                    url = format!("{}&post={}", url, post_id);
                }
                if let Some(status) = status {
                    url = format!("{}&status={}", url, status);
                }
                url
            })
            .await?;
        Ok(items)
    }

    /// コメントを1件読む（#639）
    pub(super) async fn get_comment(&self, comment_id: u64) -> Result<WordPressComment, McpError> {
        let url = format!("{}/wp-json/wp/v2/comments/{}", self.base_url, comment_id);
        let mut request = self.client.get(&url);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        self.execute_request_with_retry(request).await
    }

    /// コメントを作る（返信は`parent`付き）（#639）。書いた人は、設定した
    /// WordPressのユーザーになる
    pub(super) async fn create_comment(
        &self,
        post_id: u64,
        parent: Option<u64>,
        content: &str,
        status: &str,
    ) -> Result<WordPressComment, McpError> {
        let url = format!("{}/wp-json/wp/v2/comments", self.base_url);
        let mut body = serde_json::json!({
            "post": post_id,
            "content": content,
            "status": status,
        });
        if let Some(parent) = parent {
            body["parent"] = serde_json::json!(parent);
        }
        let mut request = self.client.post(&url).json(&body);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Creating WordPress comment on post {} (parent: {:?}, status: {})",
            post_id, parent, status
        );
        // `status`を送るには`moderate_comments`の権限が要る（#759）。無ければ
        // WordPressは`rest_comment_invalid_status`で断る。`status`を外して
        // 送り直すと、すぐに公開されうるので、そうせず権限を案内する
        self.execute_request_with_retry(request)
            .await
            .map_err(|e| match e {
                McpError::ExternalApi(message)
                    if message.contains("(rest_comment_invalid_status)") =>
                {
                    McpError::ExternalApi(format!(
                        "{message}. The configured WordPress user cannot set a comment's status: create_comment always sets it ('{status}'), which needs the moderate_comments capability (Editor or Administrator role). Use a user with that capability, or reply in the WordPress admin"
                    ))
                }
                other => other,
            })
    }

    /// コメントの状態・本文を変える（#639）
    pub(super) async fn update_comment(
        &self,
        comment_id: u64,
        status: Option<&str>,
        content: Option<&str>,
    ) -> Result<WordPressComment, McpError> {
        let url = format!("{}/wp-json/wp/v2/comments/{}", self.base_url, comment_id);
        let mut body = serde_json::Map::new();
        if let Some(status) = status {
            body.insert("status".to_string(), serde_json::json!(status));
        }
        if let Some(content) = content {
            body.insert("content".to_string(), serde_json::json!(content));
        }
        let mut request = self.client.post(&url).json(&body);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Updating WordPress comment {} (status: {:?}, content: {})",
            comment_id,
            status,
            content.is_some()
        );
        self.execute_request_with_retry(request).await
    }

    /// コメントを消す（#639）。`force`が偽ならゴミ箱へ
    pub(super) async fn delete_comment(
        &self,
        comment_id: u64,
        force: bool,
    ) -> Result<serde_json::Value, McpError> {
        let url = format!("{}/wp-json/wp/v2/comments/{}", self.base_url, comment_id);
        let mut request = self.client.delete(&url);
        if force {
            request = request.query(&[("force", "true")]);
        }
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Deleting WordPress comment {} (force: {})",
            comment_id, force
        );
        self.execute_request_with_retry(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `status`で絞る。メールアドレス・IPアドレスは出さない
    #[tokio::test]
    async fn test_get_comments_filters_by_status_without_personal_data() {
        let list = serde_json::json!([comment_json(1, "hold", 0)]).to_string();
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/comments?per_page=100&page=1&post=7&status=hold",
            "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
            list,
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_comments",
            serde_json::json!({"post_id": 7, "status": "hold"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 comments:"), "{text}");
        assert!(text.contains("\"status\": \"hold\""), "{text}");
        assert!(!text.contains("reader@example.com"), "{text}");
        assert!(!text.contains("203.0.113.9"), "{text}");
    }

    /// `post_id`は`7.0`も同じIDとし、読めない値は絞らずに読まずに断る（#774）
    #[tokio::test]
    async fn test_get_comments_post_id_is_parsed_strictly() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/comments?per_page=100&page=1&post=7",
            "200 OK
X-WP-Total: 1
X-WP-TotalPages: 1",
            serde_json::json!([comment_json(1, "approved", 0)]).to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_comments",
            serde_json::json!({"post_id": 7.0}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).starts_with("Found 1 comments:"),
            "{result}"
        );
        for post_id in [
            serde_json::json!("7"),
            serde_json::json!(-1),
            serde_json::json!(0),
            serde_json::json!(7.5),
        ] {
            let result = call_tool_with(
                &handler,
                "get_comments",
                serde_json::json!({ "post_id": post_id }),
            )
            .await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("post_id must be a positive integer")),
                "{post_id}: {:?}",
                result
            );
        }
    }

    #[tokio::test]
    async fn test_get_comments_refuses_unknown_status() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        let result = call_tool_with(
            &handler,
            "get_comments",
            serde_json::json!({"status": "approve&post=1"}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("status must be one of")),
            "{:?}",
            result
        );
    }

    /// 返信は、既定で承認待ちで作る。投稿は、返信先のコメントから決める
    #[tokio::test]
    async fn test_create_comment_reply_is_held_by_default() {
        let (base_url, captured) =
            spawn_body_capturing_server(comment_json(5, "hold", 1).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "create_comment",
            serde_json::json!({"parent": 1, "content": "ご質問ありがとうございます"}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        // 返信先のコメントを読む（本文の無いGET）、作る
        assert_eq!(bodies.len(), 2, "{:?}", bodies);
        assert!(bodies[0].is_empty());
        let sent: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({
                "post": 7,
                "parent": 1,
                "content": "ご質問ありがとうございます",
                "status": "hold"
            })
        );
        let text = tool_text(&result);
        assert!(
            text.contains("ID 5 on post 7, reply to 1 (Status: hold"),
            "{text}"
        );
        assert!(text.contains("held for moderation"), "{text}");
    }

    /// `status: approve`で、すぐに公開する。`post_id`があれば、返信先を読まない
    #[tokio::test]
    async fn test_create_comment_can_publish_at_once() {
        let (base_url, captured) =
            spawn_body_capturing_server(comment_json(6, "approved", 1).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "create_comment",
            serde_json::json!({"post_id": 7, "parent": 1, "content": "返信", "status": "approve"}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(sent["status"], "approve");
        assert!(!tool_text(&result).contains("held for moderation"));
        assert_eq!(result["isError"], false);
    }

    /// 頼んだ状態と違う状態で作られたら、作成済みであること・ID・実際の
    /// 状態・直し方を返し、エラーにする。作り直しは勧めない（#779）
    #[tokio::test]
    async fn test_create_comment_reports_status_differing_from_request() {
        for (requested, returned) in [("approve", "hold"), ("hold", "approved")] {
            let (base_url, _captured) =
                spawn_body_capturing_server(comment_json(6, returned, 1).to_string()).await;
            let handler = handler_for_local_server(base_url);
            let result = call_tool_with(
                &handler,
                "create_comment",
                serde_json::json!({"post_id": 7, "content": "返信", "status": requested}),
            )
            .await
            .unwrap();
            assert_eq!(result["isError"], true);
            let text = tool_text(&result);
            assert!(
                text.starts_with("The comment was created, but WordPress set its status to"),
                "{text}"
            );
            assert!(text.contains(&format!("'{returned}'")), "{text}");
            assert!(text.contains("Comment ID: 6."), "{text}");
            assert!(
                text.contains(&format!(
                    "update_comment (comment_id: 6, status: {requested})"
                )),
                "{text}"
            );
            assert!(text.contains("Do not create it again"), "{text}");
        }
    }

    #[tokio::test]
    async fn test_create_comment_requires_content_and_post() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (args, message) in [
            (serde_json::json!({"post_id": 7}), "Missing content"),
            (
                serde_json::json!({"post_id": 7, "content": "  "}),
                "Missing content",
            ),
            (serde_json::json!({"content": "返信"}), "Missing post_id"),
            (
                serde_json::json!({"post_id": 7, "content": "返信", "status": "spam"}),
                "status must be one of: approve, hold",
            ),
            (
                serde_json::json!({"post_id": 0, "content": "返信"}),
                "post_id must be a positive integer",
            ),
        ] {
            let result = call_tool_with(&handler, "create_comment", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{args}: {:?}",
                result
            );
        }
    }

    /// 状態を変える
    #[tokio::test]
    async fn test_update_comment_changes_status() {
        let (base_url, captured) =
            spawn_body_capturing_server(comment_json(1, "spam", 0).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_comment",
            serde_json::json!({"comment_id": 1, "status": "spam"}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(sent, serde_json::json!({"status": "spam"}));
        assert!(tool_text(&result).contains("(Status: spam"));
    }

    #[tokio::test]
    async fn test_update_comment_requires_a_change() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (args, message) in [
            (
                serde_json::json!({"comment_id": 1}),
                "Pass status or content",
            ),
            (
                serde_json::json!({"status": "approve"}),
                "Missing comment_id",
            ),
            (
                serde_json::json!({"comment_id": 1, "status": "all"}),
                "status must be one of",
            ),
        ] {
            let result = call_tool_with(&handler, "update_comment", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{args}: {:?}",
                result
            );
        }
    }

    /// 既定はゴミ箱。`force`で完全に消す
    #[tokio::test]
    async fn test_delete_comment_moves_to_trash_by_default() {
        let (base_url, _) =
            spawn_body_capturing_server(comment_json(1, "trash", 0).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let trashed = call_tool_with(
            &handler,
            "delete_comment",
            serde_json::json!({"comment_id": 1}),
        )
        .await
        .unwrap();
        assert_eq!(tool_text(&trashed), "Deleted comment ID 1 (moved to trash)");
        let deleted = call_tool_with(
            &handler,
            "delete_comment",
            serde_json::json!({"comment_id": 1, "force": true}),
        )
        .await
        .unwrap();
        assert_eq!(tool_text(&deleted), "Deleted comment ID 1 (permanently)");
    }

    /// 印: 読むだけ・作る・変える（#417と同じ規則）。変えるツールは監査ログに残る
    #[tokio::test]
    async fn test_comment_tools_annotations() {
        assert_eq!(
            wordpress_tool_annotations("get_comments").read_only_hint,
            Some(true)
        );
        let create = wordpress_tool_annotations("create_comment");
        assert_eq!(create.read_only_hint, Some(false));
        assert_eq!(create.destructive_hint, Some(false));
        for name in ["update_comment", "delete_comment"] {
            let a = wordpress_tool_annotations(name);
            assert_eq!(a.read_only_hint, Some(false), "{name}");
            assert_eq!(a.destructive_hint, Some(true), "{name}");
        }
        for name in ["create_comment", "update_comment", "delete_comment"] {
            assert!(is_mutating_tool(name), "{name}");
        }
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        let tools = handler.list_tools().await.unwrap();
        for name in ["create_comment", "update_comment", "delete_comment"] {
            assert!(tools.iter().any(|t| t.name == name), "{name}");
        }
    }

    // ---- #641: リビジョン ----

    /// `moderate_comments`の無いユーザーで断られたら、権限を案内する。
    /// `status`を外して送り直さない（公開されうるため。#759）
    #[tokio::test]
    async fn test_create_comment_explains_moderate_comments() {
        let (base_url, count) = spawn_fixed_response_server(
            "403 Forbidden",
            r#"{"code":"rest_comment_invalid_status","message":"Sorry, you are not allowed to edit 'status' for comments."}"#
                .to_string(),
        )
        .await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "create_comment",
            serde_json::json!({"post_id": 7, "content": "返信"}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg))
                if msg.contains("rest_comment_invalid_status") && msg.contains("moderate_comments")),
            "{result:?}"
        );
        assert_eq!(request_count(&count), 1);

        let tools = handler.list_tools().await.unwrap();
        let tool = tools
            .iter()
            .find(|tool| tool.name == "create_comment")
            .unwrap();
        assert!(
            tool.description.contains("moderate_comments"),
            "{}",
            tool.description
        );
    }
}
