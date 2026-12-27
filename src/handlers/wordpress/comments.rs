//! コメントのツール

use super::*;

/// `get_comments`の`status`で受ける、コメントの状態（#639）。`all`は、
/// 承認済みと承認待ち
pub(super) const COMMENT_LIST_STATUSES: &[&str] = &["approve", "hold", "spam", "trash", "all"];

/// `create_comment`・`update_comments`の`status`で受ける、コメントの状態（#639）
pub(super) const COMMENT_SET_STATUSES: &[&str] = &["approve", "hold", "spam", "trash"];

/// `status`を送ったときに、WordPressが応答に書く状態（`approve`だけ違う）
pub(super) fn saved_comment_status(status: &str) -> &str {
    if status == "approve" {
        "approved"
    } else {
        status
    }
}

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

/// `update_comments`で、1回に変えるコメントの上限（#814）
pub(super) const MAX_BULK_COMMENTS: usize = 100;

/// `update_comments`の1件の変更。状態か本文の、少なくとも片方がある
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CommentChange {
    pub(super) id: u64,
    pub(super) status: Option<String>,
    pub(super) content: Option<String>,
}

impl CommentChange {
    /// 変える内容を、結果の文に書く形で（`approve`・`new text`・
    /// `approve and new text`）。本文そのものは書かない
    fn asked(&self) -> String {
        match (&self.status, &self.content) {
            (Some(status), Some(_)) => format!("{status} and new text"),
            (Some(status), None) => status.clone(),
            _ => "new text".to_string(),
        }
    }
}

/// `update_comments`の`comments`を読む（#814）。どれか1つでも読めなければ、
/// 1件も送らずに断る
pub(super) fn bulk_comments_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<Vec<CommentChange>, McpError> {
    let items = args
        .get("comments")
        .and_then(|v| v.as_array())
        .filter(|items| !items.is_empty())
        .ok_or_else(|| {
            McpError::InvalidParams(
                "comments must be a non-empty list of {comment_id, status, content}".to_string(),
            )
        })?;
    if items.len() > MAX_BULK_COMMENTS {
        return Err(McpError::InvalidParams(format!(
            "comments has {} items: change at most {MAX_BULK_COMMENTS} at a time",
            items.len()
        )));
    }
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            // どの項目が悪いかを添える
            let in_item = |error: McpError| match error {
                McpError::InvalidParams(message) => {
                    McpError::InvalidParams(format!("comments[{index}]: {message}"))
                }
                other => other,
            };
            let item: HashMap<String, serde_json::Value> = item
                .as_object()
                .map(|o| o.clone().into_iter().collect())
                .ok_or_else(|| {
                    McpError::InvalidParams(format!(
                        "comments[{index}] must be an object with comment_id and status or content"
                    ))
                })?;
            let id = positive_id_arg(&item, "comment_id")
                .map_err(in_item)?
                .ok_or_else(|| {
                    McpError::InvalidParams(format!("comments[{index}]: Missing comment_id"))
                })?;
            let status =
                comment_status_arg(&item, "status", COMMENT_SET_STATUSES).map_err(in_item)?;
            // 本文（以前の`update_comment`の`content`。#926）
            let content = match item.get("content") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(
                    value
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .ok_or_else(|| {
                            McpError::InvalidParams(format!(
                                "comments[{index}]: content must be a non-empty string"
                            ))
                        })?
                        .to_string(),
                ),
            };
            if status.is_none() && content.is_none() {
                return Err(McpError::InvalidParams(format!(
                    "comments[{index}]: Pass status or content to change"
                )));
            }
            if !seen.insert(id) {
                return Err(McpError::InvalidParams(format!(
                    "comments[{index}]: comment {id} is listed more than once"
                )));
            }
            Ok(CommentChange {
                id,
                status,
                content,
            })
        })
        .collect()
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

    /// `update_comments`（#814）。1件ずつ順に変え、失敗しても残りを続ける。
    /// どれかが失敗したら、結果を`isError`にする（成功したものも書く）。
    /// 要求の期限が近づいたら、残りを始めずに止める（#916）
    pub(super) async fn update_comments_text(&self, changes: &[CommentChange]) -> (String, bool) {
        let mut lines = Vec::new();
        let (mut failed, mut unknown) = (0, 0);
        let mut not_tried: &[CommentChange] = &[];
        for (index, change) in changes.iter().enumerate() {
            let (id, asked) = (change.id, change.asked());
            if crate::mcp::deadline_is_near() {
                not_tried = &changes[index..];
                break;
            }
            let Ok(result) = crate::mcp::before_deadline(self.update_comment(
                id,
                change.status.as_deref(),
                change.content.as_deref(),
            ))
            .await
            else {
                unknown += 1;
                lines.push(format!(
                    "- ID {id}: may or may not have changed ({asked}): {STOPPED_WAITING}"
                ));
                not_tried = &changes[index + 1..];
                break;
            };
            match result {
                // 成功の応答でも、求めた状態になったかを確かめる（#910）。
                // 本文だけを変えたときは、状態を求めていないので確かめない
                Ok(comment) => {
                    let text_note = if change.content.is_some() {
                        ", text changed"
                    } else {
                        ""
                    };
                    // 状態が求めたとおりにならなくても、本文は保存されている。
                    // 一部だけ保存されたことが、結果から分かるようにする
                    let text_saved = if change.content.is_some() {
                        "; the text was changed"
                    } else {
                        ""
                    };
                    match (change.status.as_deref(), comment.status.as_deref()) {
                        (None, now) => lines.push(format!(
                            "- ID {id} on post {}: text changed (status: {})",
                            comment.post,
                            now.unwrap_or("unknown")
                        )),
                        (Some(status), Some(now)) if now == saved_comment_status(status) => {
                            lines.push(format!(
                                "- ID {id} on post {}: now {now}{text_note}",
                                comment.post
                            ));
                        }
                        (Some(status), Some(now)) => {
                            failed += 1;
                            lines.push(format!(
                                "- ID {id} on post {}: not changed to {status}: WordPress answered that it is {now}{text_saved}",
                                comment.post
                            ));
                        }
                        (Some(status), None) => {
                            unknown += 1;
                            lines.push(format!(
                                "- ID {id} on post {}: may or may not have changed to {status}: WordPress did not say its status{text_saved}",
                                comment.post
                            ));
                        }
                    }
                }
                // WordPressが変えたかもしれない（応答を受け取れなかった等）
                Err(error) if outcome_unknown(&error) => {
                    unknown += 1;
                    lines.push(format!(
                        "- ID {id}: may or may not have changed ({asked}): {error}"
                    ));
                }
                Err(error) => {
                    failed += 1;
                    lines.push(format!("- ID {id}: not changed ({asked}): {error}"));
                }
            }
        }
        let changed = changes.len() - failed - unknown - not_tried.len();
        let noun = if changes.len() == 1 {
            "comment"
        } else {
            "comments"
        };
        let head = if failed == 0 && unknown == 0 && not_tried.is_empty() {
            format!("Changed {} {noun}:", changes.len())
        } else {
            let unknown_note = if unknown > 0 {
                format!("; {unknown} unknown (WordPress may have changed them)")
            } else {
                String::new()
            };
            let not_tried_note = if not_tried.is_empty() {
                String::new()
            } else {
                format!("; {} not tried", not_tried.len())
            };
            format!(
                "Changed {changed} of {} {noun}; {failed} failed{unknown_note}{not_tried_note} (check them with get_comments before trying again):",
                changes.len()
            )
        };
        let mut text = format!("{head}\n{}", lines.join("\n"));
        if !not_tried.is_empty() {
            let rest: Vec<String> = not_tried
                .iter()
                .map(|change| format!("ID {} ({})", change.id, change.asked()))
                .collect();
            text.push_str(&format!(
                "\n{STOPPED_BEFORE_LIMIT} Not tried: {}. Call update_comments again with them",
                rest.join(", ")
            ));
        }
        (text, failed > 0 || unknown > 0 || !not_tried.is_empty())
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

    /// 1件ずつ変え、失敗しても残りを続け、どれが変わったかを返す（#814）
    #[tokio::test]
    async fn test_update_comments_changes_each_and_reports_failures() {
        let (base, requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/comments/1",
                comment_json(1, "approved", 0).to_string(),
            ),
            (
                "/wp-json/wp/v2/comments/3",
                comment_json(3, "spam", 0).to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "update_comments",
            serde_json::json!({"comments": [
                {"comment_id": 1, "status": "approve"},
                {"comment_id": 2, "status": "trash"},
                {"comment_id": 3, "status": "spam"}
            ]}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(result["isError"], true, "{text}");
        assert!(
            text.starts_with("Changed 2 of 3 comments; 1 failed"),
            "{text}"
        );
        assert!(text.contains("- ID 1 on post 7: now approved"), "{text}");
        assert!(text.contains("- ID 2: not changed (trash)"), "{text}");
        assert!(text.contains("- ID 3 on post 7: now spam"), "{text}");
        let requests = requests.lock().await.clone();
        assert_eq!(
            requests
                .iter()
                .map(|(line, body)| format!("{line} {body}"))
                .collect::<Vec<_>>(),
            vec![
                r#"POST /wp-json/wp/v2/comments/1 {"status":"approve"}"#,
                r#"POST /wp-json/wp/v2/comments/2 {"status":"trash"}"#,
                r#"POST /wp-json/wp/v2/comments/3 {"status":"spam"}"#,
            ]
        );
    }

    /// 要求の期限が近ければ、残りを始めずに止め、始めなかったIDを返す（#916）
    #[tokio::test]
    async fn test_update_comments_stops_before_the_deadline() {
        let changes = [(1, "approve"), (2, "spam")].map(|(id, status)| CommentChange {
            id,
            status: Some(status.to_string()),
            content: None,
        });
        let (base, captured) = spawn_routing_capturing_server(Vec::new()).await;
        let (text, is_error) = crate::mcp::with_call_deadline(
            Duration::ZERO,
            handler_for_local_server(base).update_comments_text(&changes),
        )
        .await;
        assert!(is_error);
        assert!(
            text.starts_with("Changed 0 of 2 comments; 0 failed; 2 not tried"),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(
                "{STOPPED_BEFORE_LIMIT} Not tried: ID 1 (approve), ID 2 (spam). Call update_comments again with them"
            )),
            "{text}"
        );
        assert!(captured.lock().await.is_empty());

        // 応答が来ないまま期限が近づいた: 送ったものは分からない、残りは始めない
        let (base, count) = spawn_silent_server().await;
        let (text, is_error) = crate::mcp::with_call_deadline(
            Duration::from_secs(1),
            handler_with_timeout(base, Duration::from_secs(30)).update_comments_text(&changes),
        )
        .await;
        assert!(is_error);
        assert!(
            text.contains(&format!(
                "- ID 1: may or may not have changed (approve): {STOPPED_WAITING}"
            )),
            "{text}"
        );
        assert!(text.contains("Not tried: ID 2 (spam)."), "{text}");
        assert_eq!(request_count(&count), 1);
    }

    /// 成功の応答でも、求めた状態と違えば、変えたと数えない（#910）
    #[tokio::test]
    async fn test_update_comments_compares_the_saved_status() {
        let mut without_status = comment_json(3, "hold", 0);
        without_status.as_object_mut().unwrap().remove("status");
        let (base, _requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/comments/1",
                comment_json(1, "hold", 0).to_string(),
            ),
            (
                "/wp-json/wp/v2/comments/2",
                comment_json(2, "approved", 0).to_string(),
            ),
            ("/wp-json/wp/v2/comments/3", without_status.to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "update_comments",
            serde_json::json!({"comments": [
                {"comment_id": 1, "status": "hold"},
                {"comment_id": 2, "status": "hold"},
                {"comment_id": 3, "status": "hold", "content": "New text"}
            ]}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(result["isError"], true, "{text}");
        assert!(
            text.starts_with("Changed 1 of 3 comments; 1 failed; 1 unknown"),
            "{text}"
        );
        // 本文を求めていないものには、本文のことを書かない
        assert!(
            text.contains(
                "- ID 2 on post 7: not changed to hold: WordPress answered that it is approved\n"
            ) || text.ends_with("WordPress answered that it is approved"),
            "{text}"
        );
        // 状態が分からなくても、本文が保存されたことは伝える（本文は書かない）
        assert!(
            text.contains(
                "- ID 3 on post 7: may or may not have changed to hold: WordPress did not say its status; the text was changed"
            ),
            "{text}"
        );
        assert!(!text.contains("New text"), "{text}");
    }

    /// WordPressが変えたか分からないもの（応答を読めない等）は、「変えて
    /// いない」と言わない（PR #896のレビュー）
    #[tokio::test]
    async fn test_update_comments_reports_unknown_outcomes() {
        let (base, _requests) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/comments/1",
                comment_json(1, "approved", 0).to_string(),
            ),
            ("/wp-json/wp/v2/comments/2", "not json".to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "update_comments",
            serde_json::json!({"comments": [
                {"comment_id": 1, "status": "approve"},
                {"comment_id": 2, "status": "spam"}
            ]}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(result["isError"], true, "{text}");
        assert!(
            text.starts_with("Changed 1 of 2 comments; 0 failed; 1 unknown"),
            "{text}"
        );
        assert!(
            text.contains("- ID 2: may or may not have changed (spam)"),
            "{text}"
        );
        assert!(!text.contains("not changed"), "{text}");
    }

    /// 読めない項目が1つでもあれば、1件も送らずに断る（#814）
    #[tokio::test]
    async fn test_update_comments_refuses_before_sending() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        let too_many: Vec<serde_json::Value> = (1..=101)
            .map(|id| serde_json::json!({"comment_id": id, "status": "spam"}))
            .collect();
        for (args, expected) in [
            (serde_json::json!({}), "non-empty list"),
            (serde_json::json!({"comments": []}), "non-empty list"),
            (serde_json::json!({"comments": too_many}), "at most 100"),
            (
                serde_json::json!({"comments": [1]}),
                "comments[0] must be an object",
            ),
            (
                serde_json::json!({"comments": [{"comment_id": 1, "status": "delete"}]}),
                "comments[0]: ",
            ),
            (
                serde_json::json!({"comments": [{"comment_id": 1}]}),
                "comments[0]: Pass status or content to change",
            ),
            (
                serde_json::json!({"comments": [{"status": "spam"}]}),
                "comments[0]: Missing comment_id",
            ),
            (
                serde_json::json!({"comments": [
                    {"comment_id": 1, "status": "spam"},
                    {"comment_id": 1, "status": "trash"}
                ]}),
                "comments[1]: comment 1 is listed more than once",
            ),
        ] {
            let result = call_tool_with(&handler, "update_comments", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(expected)),
                "{args}: {result:?}"
            );
        }
        let a = wordpress_tool_annotations("update_comments");
        assert_eq!(a.read_only_hint, Some(false));
        assert_eq!(a.destructive_hint, Some(true));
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
        // 案内は、update_commentsが受け付ける形で書く（PR #931のレビュー）
        assert!(
            text.contains("update_comments (comments: [{comment_id: 5, status: approve}])"),
            "{text}"
        );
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
                    "update_comments (comments: [{{comment_id: 6, status: {requested}}}])"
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
            "update_comments",
            serde_json::json!({"comments": [{"comment_id": 1, "status": "spam"}]}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(sent, serde_json::json!({"status": "spam"}));
        assert!(
            tool_text(&result).contains("- ID 1 on post 7: now spam"),
            "{}",
            tool_text(&result)
        );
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
            let result = call_tool_with(
                &handler,
                "update_comments",
                serde_json::json!({"comments": [args.clone()]}),
            )
            .await;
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
            "delete_item",
            serde_json::json!({"type": "comment", "id": 1}),
        )
        .await
        .unwrap();
        assert_eq!(tool_text(&trashed), "Deleted comment ID 1 (moved to trash)");
        let deleted = call_tool_with(
            &handler,
            "delete_item",
            serde_json::json!({"type": "comment", "id": 1, "force": true}),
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
        for name in ["update_comments", "delete_item"] {
            let a = wordpress_tool_annotations(name);
            assert_eq!(a.read_only_hint, Some(false), "{name}");
            assert_eq!(a.destructive_hint, Some(true), "{name}");
        }
        for name in ["create_comment", "update_comments", "delete_item"] {
            assert!(is_mutating_tool(name), "{name}");
        }
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        let tools = handler.list_tools().await.unwrap();
        for name in ["create_comment", "update_comments", "delete_item"] {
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
