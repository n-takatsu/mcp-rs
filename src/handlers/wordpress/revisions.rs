//! 版の履歴（リビジョン）のツール

use super::*;

/// リビジョンを1行で表す（#641）。本文は、タグを除いた文字数と、先頭の
/// 100文字。本文の項目が無ければ、そう書く（#774）
pub(super) fn revision_summary(revision: &WordPressRevision, author: &str) -> String {
    let title = revision
        .title
        .as_ref()
        .map(|title| html_to_plain_text(&title.rendered).trim().to_string())
        .unwrap_or_default();
    let content = match &revision.content {
        Some(content) => {
            let text = html_to_plain_text(&content.rendered);
            let text = text.trim();
            format!(
                "{} characters: {}",
                text.chars().count(),
                truncate_chars_with_ellipsis(text, 100)
            )
        }
        None => "no content field".to_string(),
    };
    format!(
        "ID {} (Date: {}, Author: {}): {} — {}",
        revision.id,
        revision.date.as_deref().unwrap_or("unknown"),
        author,
        title,
        content
    )
}

/// リビジョンのツールの`post_type`（#641）。`post`か`page`だけを受ける
pub(super) fn revision_post_type_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<&str, McpError> {
    match args.get("post_type") {
        None | Some(serde_json::Value::Null) => Ok("post"),
        Some(value) => value
            .as_str()
            .ok_or_else(|| McpError::InvalidParams("post_type must be a string".to_string())),
    }
}

impl WordPressHandler {
    /// 投稿・固定ページのリビジョンの一覧（#641）。新しい順
    pub(super) async fn get_revisions(
        &self,
        post_id: u64,
        post_type: &str,
    ) -> Result<Vec<WordPressRevision>, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        let (items, _total) = self
            .fetch_all_pages(|page| {
                format!(
                    "{}/wp-json/wp/v2/{}/{}/revisions?per_page=100&page={}",
                    self.base_url, endpoint, post_id, page
                )
            })
            .await?;
        Ok(items)
    }

    /// リビジョンを1つ、編集用の原文（`context=edit`）も含めて読む（#641）
    pub(super) async fn get_revision(
        &self,
        post_id: u64,
        revision_id: u64,
        post_type: &str,
    ) -> Result<WordPressRevision, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        let url = format!(
            "{}/wp-json/wp/v2/{}/{}/revisions/{}",
            self.base_url, endpoint, post_id, revision_id
        );
        let revision: WordPressRevision = self.fetch_json(&url, Some("edit")).await?;
        // 別の投稿のリビジョンを、この投稿に書き戻さない
        if revision.parent != 0 && revision.parent != post_id {
            return Err(McpError::InvalidParams(format!(
                "revision {} belongs to {} {}, not {}",
                revision_id, post_type, revision.parent, post_id
            )));
        }
        Ok(revision)
    }

    /// 投稿を、リビジョンのタイトル・本文・抜粋に書き戻す（#641）。状態・
    /// 公開日時・スラッグ等は変えない。リビジョンが有効なサイトでは、
    /// WordPressが書き戻す前の内容をリビジョンとして残すので、たいていは
    /// 元に戻せる。サイトの設定（`WP_POST_REVISIONS`で無効・1件だけ等）に
    /// よっては残らないので、必ず残したいときは先に`get_post`で読んでおく（#684）
    pub(super) async fn restore_revision(
        &self,
        post_id: u64,
        revision_id: u64,
        post_type: &str,
    ) -> Result<(WordPressRevision, WordPressPost, Vec<&'static str>), McpError> {
        let revision = self.get_revision(post_id, revision_id, post_type).await?;
        // 項目が無い（投稿タイプが対応していない）ものは送らない。項目が
        // あって原文が無ければ、表示用のHTMLで上書きしないよう断る（#774）
        let mut body = serde_json::Map::new();
        let mut restored = Vec::new();
        for (field, content) in [
            ("title", &revision.title),
            ("content", &revision.content),
            ("excerpt", &revision.excerpt),
        ] {
            let Some(content) = content else {
                continue;
            };
            let raw = content.raw.clone().ok_or_else(|| {
                McpError::ExternalApi(format!(
                    "WordPress did not return the {field} of revision {revision_id} as source: restoring needs credentials with edit permission"
                ))
            })?;
            body.insert(field.to_string(), serde_json::json!(raw));
            restored.push(field);
        }
        if restored.is_empty() {
            return Err(McpError::ExternalApi(format!(
                "revision {revision_id} has no title, content or excerpt to restore"
            )));
        }

        let endpoint = self.post_type_endpoint(post_type).await?;
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);
        let mut request = self.client.post(&url).json(&body);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Restoring WordPress {} {} to revision {}",
            post_type, post_id, revision_id
        );
        let post = self.execute_request_with_retry(request).await?;
        Ok((revision, post, restored))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一覧: 新しい順に、日時・書いた人の名前・題・長さを出す
    #[tokio::test]
    async fn test_get_revisions_lists_with_author_names() {
        let list = serde_json::json!([revision_json(12, 7), revision_json(11, 7)]).to_string();
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7/revisions?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 2\r\nX-WP-TotalPages: 1",
                list,
            ),
            (
                "/wp-json/wp/v2/users/2",
                "200 OK",
                r#"{"id":2,"name":"編集者"}"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_revisions", serde_json::json!({"post_id": 7}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Found 2 revisions of post 7 (newest first):\nID 12 (Date: 2026-11-18T09:00:00, Author: 編集者): 前の題 — 4 characters: 前の本文"),
            "{text}"
        );
    }

    /// 書いた人の名前は、重ならない人ごとに同時に聞き、全体の時間を過ぎたら
    /// `user {ID}`にする（#684）
    #[tokio::test]
    async fn test_user_names_are_fetched_concurrently_within_limit() {
        let (base, count) = spawn_silent_server().await;
        let handler = handler_for_local_server(base);
        let started = std::time::Instant::now();
        let names = handler
            .user_names([3, 2, 3, 5], Duration::from_millis(300))
            .await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(names.len(), 3);
        assert_eq!(names[&2], "user 2");
        assert_eq!(names[&5], "user 5");
        // 同時に聞いている（1人ずつなら、最初の人で時間切れになる）
        assert_eq!(request_count(&count), 3);
    }

    #[tokio::test]
    async fn test_get_revisions_of_a_page_without_revisions() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/pages/3/revisions?per_page=100&page=1",
            "200 OK\r\nX-WP-Total: 0\r\nX-WP-TotalPages: 0",
            "[]".to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revisions",
            serde_json::json!({"post_id": 3, "post_type": "page"}),
        )
        .await
        .unwrap();
        assert_eq!(tool_text(&result), "page 3 has no revisions.");
    }

    /// 1つのリビジョンを、既定では編集用の原文で読む
    #[tokio::test]
    async fn test_get_revision_reads_raw_by_default() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
            "200 OK",
            revision_json(11, 7).to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("Format: raw"), "{text}");
        assert!(text.contains("Excerpt: 前の抜粋"), "{text}");
        assert!(text.contains("<!-- wp:paragraph -->"), "{text}");

        let result = call_tool_with(
            &handler,
            "get_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11, "format": "text"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&result).ends_with("Content:\n前の本文"));
    }

    /// 書き戻し: リビジョンの原文の題・本文・抜粋だけを送る（状態等は送らない）
    #[tokio::test]
    async fn test_restore_revision_sends_title_content_and_excerpt() {
        let (base_url, captured) =
            spawn_body_capturing_server(revision_json(11, 7).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "restore_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 2, "{:?}", bodies);
        assert!(bodies[0].is_empty());
        let sent: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({
                "title": "前の題",
                "content": "<!-- wp:paragraph --><p>前の本文</p><!-- /wp:paragraph -->",
                "excerpt": "前の抜粋"
            })
        );
        let text = tool_text(&result);
        assert!(
            text.starts_with("Restored post 7 to revision 11 (from 2026-11-18T09:00:00): title, content, excerpt."),
            "{text}"
        );
        assert!(text.contains("Status: publish"), "{text}");
    }

    /// 本文・抜粋の無いリビジョン（`editor`・`excerpt`に対応していない
    /// 投稿タイプ）も読め、書き戻しはある項目だけを送る（#774）
    #[tokio::test]
    async fn test_revision_without_content_field() {
        let mut revision = revision_json(11, 7);
        let object = revision.as_object_mut().unwrap();
        object.remove("content");
        object.remove("excerpt");
        let list = serde_json::json!([revision.clone()]).to_string();
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7/revisions?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
                list,
            ),
            (
                "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
                "200 OK",
                revision.to_string(),
            ),
            (
                "/wp-json/wp/v2/users/2",
                "200 OK",
                r#"{"id":2,"name":"編集者"}"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_revisions", serde_json::json!({"post_id": 7}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.ends_with(
                "ID 11 (Date: 2026-11-18T09:00:00, Author: 編集者): 前の題 — no content field"
            ),
            "{text}"
        );
        let result = call_tool_with(
            &handler,
            "get_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("Title: 前の題\n"), "{text}");
        // 本文が無ければ、タイトルの原文で形を決める（PR #777のレビュー）
        assert!(text.contains("Format: raw\n"), "{text}");
        assert!(text.ends_with("Content:\n(none)"), "{text}");

        // 抜粋だけを持つリビジョンは、抜粋の原文で形を決める（#779）
        for (excerpt, format) in [
            (
                serde_json::json!({"raw": "前の抜粋", "rendered": "<p>前の抜粋</p>"}),
                "Format: raw\n",
            ),
            (
                serde_json::json!({"rendered": "<p>前の抜粋</p>"}),
                "Format: rendered HTML (raw source unavailable)\n",
            ),
        ] {
            let mut excerpt_only = revision.clone();
            let object = excerpt_only.as_object_mut().unwrap();
            object.remove("title");
            object.insert("excerpt".to_string(), excerpt);
            let base = spawn_routing_server(vec![
                (
                    "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
                    "200 OK",
                    excerpt_only.to_string(),
                ),
                (
                    "/wp-json/wp/v2/users/2",
                    "200 OK",
                    r#"{"id":2,"name":"編集者"}"#.to_string(),
                ),
            ])
            .await;
            let handler = handler_for_local_server(base);
            let result = call_tool_with(
                &handler,
                "get_revision",
                serde_json::json!({"post_id": 7, "revision_id": 11, "format": "raw"}),
            )
            .await
            .unwrap();
            let text = tool_text(&result);
            assert!(text.contains(format), "{text}");
            assert!(text.contains("Excerpt: "), "{text}");
        }

        let (base_url, captured) = spawn_body_capturing_server(revision.to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "restore_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 2, "{:?}", bodies);
        let sent: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(sent, serde_json::json!({"title": "前の題"}));
        let text = tool_text(&result);
        assert!(
            text.contains("(from 2026-11-18T09:00:00): title."),
            "{text}"
        );
        assert!(!text.contains("excerpt"), "{text}");
    }

    /// 抜粋も、原文が読めなければ、表示用HTMLで上書きせずに断る（#774）
    #[tokio::test]
    async fn test_restore_revision_needs_raw_excerpt() {
        let mut revision = revision_json(11, 7);
        revision["excerpt"] = serde_json::json!({"rendered": "<p>前の抜粋</p>"});
        let (base_url, captured) = spawn_body_capturing_server(revision.to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "restore_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg))
                if msg.contains("did not return the excerpt of revision 11")),
            "{:?}",
            result
        );
        assert_eq!(captured.lock().await.len(), 1);
    }

    /// 別の投稿のリビジョンは、書き戻さない
    #[tokio::test]
    async fn test_restore_revision_refuses_another_posts_revision() {
        let (base_url, captured) =
            spawn_body_capturing_server(revision_json(11, 8).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "restore_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "revision 11 belongs to post 8, not 7"),
            "{:?}",
            result
        );
        // 読んだだけで、書き戻しは送らない
        assert_eq!(captured.lock().await.len(), 1);
    }

    /// 原文が読めなければ（編集の権限が無い）、表示用HTMLで上書きしない
    #[tokio::test]
    async fn test_restore_revision_needs_raw_source() {
        let mut revision = revision_json(11, 7);
        revision["title"] = serde_json::json!({"rendered": "前の題"});
        revision["content"] = serde_json::json!({"rendered": "<p>前の本文</p>"});
        let (base_url, captured) = spawn_body_capturing_server(revision.to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "restore_revision",
            serde_json::json!({"post_id": 7, "revision_id": 11}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("needs credentials with edit permission")),
            "{:?}",
            result
        );
        assert_eq!(captured.lock().await.len(), 1);
    }

    #[tokio::test]
    async fn test_revision_tools_check_arguments_and_marks() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (name, args, message) in [
            ("get_revisions", serde_json::json!({}), "Missing post_id"),
            (
                "get_revisions",
                serde_json::json!({"post_id": 7, "post_type": "attachment"}),
                "post_type 'attachment' is not allowed",
            ),
            (
                "get_revision",
                serde_json::json!({"post_id": 7}),
                "Missing revision_id",
            ),
            (
                "restore_revision",
                serde_json::json!({"post_id": 7, "revision_id": 0}),
                "revision_id must be a positive integer",
            ),
        ] {
            let result = call_tool_with(&handler, name, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{name} {args}: {:?}",
                result
            );
        }
        for name in ["get_revisions", "get_revision"] {
            assert_eq!(wordpress_tool_annotations(name).read_only_hint, Some(true));
        }
        let restore = wordpress_tool_annotations("restore_revision");
        assert_eq!(restore.read_only_hint, Some(false));
        assert_eq!(restore.destructive_hint, Some(true));
        assert_eq!(restore.idempotent_hint, Some(true));
        assert!(is_mutating_tool("restore_revision"));
        // コメントのツールの監査ログに、コメントのIDを残す
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({"comment_id": 5})).unwrap();
        for name in ["update_comment", "delete_comment"] {
            assert_eq!(
                extract_target_id(name, &Some(args.clone())),
                Some("5".to_string())
            );
        }
    }

    // ---- #642: カスタム投稿タイプと独自のタクソノミー ----
    // handler_for_local_serverは、post_types = ["product"]
}
