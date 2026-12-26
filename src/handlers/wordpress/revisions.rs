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

/// `compare_revisions`が返す差分の上限（#811）。長い記事を丸ごと書き換えた
/// 差分で、AIのクライアントが読む量を増やしすぎない
pub(super) const DIFF_MAX_LINES: usize = 400;
pub(super) const DIFF_MAX_BYTES: usize = 32 * 1024;

/// 差分を求める時間の上限（PR #873のレビュー）。長い記事を丸ごと書き換えた
/// 版でも、ほかの呼び出しを待たせない。過ぎたら、`similar`は細かさを落とした
/// （それでも正しい）差分を返す
const DIFF_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

/// 比べる版の1つの項目。編集用の原文（取れたときだけ）と表示用のHTML
pub(super) struct ComparedField {
    raw: Option<String>,
    rendered: String,
}

/// 比べる版の1つ。タイトル・本文・抜粋。投稿タイプが対応していない項目は
/// `None`（#811）
pub(super) struct ComparedVersion {
    pub(super) label: String,
    title: Option<ComparedField>,
    content: Option<ComparedField>,
    excerpt: Option<ComparedField>,
}

impl ComparedVersion {
    pub(super) fn new(
        label: String,
        title: Option<&WordPressContent>,
        content: Option<&WordPressContent>,
        excerpt: Option<&WordPressContent>,
    ) -> Self {
        let field = |value: Option<&WordPressContent>| {
            value.map(|value| ComparedField {
                raw: value.raw.clone(),
                rendered: value.rendered.clone(),
            })
        };
        Self {
            label,
            title: field(title),
            content: field(content),
            excerpt: field(excerpt),
        }
    }

    fn field(&self, field: &str) -> Option<&ComparedField> {
        match field {
            "title" => self.title.as_ref(),
            "content" => self.content.as_ref(),
            _ => self.excerpt.as_ref(),
        }
    }
}

/// 1つの項目のunified diff。行ごとに比べ、前後3行を添える。同じなら`None`。
/// 改行はLFにそろえ、最後の行にも改行を付けて比べる（最後の改行の有無だけの
/// 差を出さない）
pub(super) fn field_diff(
    field: &str,
    old_label: &str,
    new_label: &str,
    old: &str,
    new: &str,
) -> Option<String> {
    let normalize = |text: &str| {
        let mut text = text.replace("\r\n", "\n");
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text
    };
    let old_text = normalize(old);
    let new_text = normalize(new);
    if old_text == new_text {
        return None;
    }
    let diff = similar::TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(&old_text, &new_text);
    Some(
        diff.unified_diff()
            .context_radius(3)
            .missing_newline_hint(false)
            .header(
                &format!("{} ({})", field, old_label),
                &format!("{} ({})", field, new_label),
            )
            .to_string(),
    )
}

/// 差分を、行数・バイト数の上限で切る。切ったら（見せた行数, 全体の行数）を
/// 返す。1行が上限を超えるときは、その行を文字の境目で切って見せる
pub(super) fn truncate_diff(
    diff: &str,
    max_lines: usize,
    max_bytes: usize,
) -> (String, Option<(usize, usize)>) {
    let total = diff.lines().count();
    let mut shown = String::new();
    let mut count = 0;
    for line in diff.lines() {
        if count == max_lines {
            break;
        }
        let room = max_bytes.saturating_sub(shown.len());
        if line.len() + 1 > room {
            if room > 1 {
                let mut end = room - 1;
                while !line.is_char_boundary(end) {
                    end -= 1;
                }
                shown.push_str(&line[..end]);
                shown.push('\n');
                count += 1;
            }
            return (shown, Some((count, total)));
        }
        shown.push_str(line);
        shown.push('\n');
        count += 1;
    }
    if count < total {
        (shown, Some((count, total)))
    } else {
        (shown, None)
    }
}

/// `compare_revisions`の結果の文（#811）
pub(super) fn compare_versions_text(
    post_type: &str,
    post_id: u64,
    old: &ComparedVersion,
    new: &ComparedVersion,
) -> String {
    let mut changed = Vec::new();
    let mut unchanged = Vec::new();
    let mut rendered = Vec::new();
    let mut one_side = Vec::new();
    let mut diff = String::new();
    for field in ["title", "content", "excerpt"] {
        let (old_field, new_field) = match (old.field(field), new.field(field)) {
            // 両方に無い項目（投稿タイプが対応していない）は、比べたことにしない
            (None, None) => continue,
            // 片方にだけある項目は比べない。restore_revisionも、リビジョンに
            // 無い項目は変えない（PR #873のレビュー）
            (None, Some(_)) | (Some(_), None) => {
                one_side.push(field);
                continue;
            }
            (Some(old_field), Some(new_field)) => (old_field, new_field),
        };
        // 原文と表示用のHTMLを比べると、書式の違いだけで変わったことになる
        // ので、片方の原文が無ければ、両方を表示用のHTMLで比べる（PR #873の
        // レビュー）
        let (old_text, new_text) = match (&old_field.raw, &new_field.raw) {
            (Some(old_raw), Some(new_raw)) => (old_raw.as_str(), new_raw.as_str()),
            _ => {
                rendered.push(field);
                (old_field.rendered.as_str(), new_field.rendered.as_str())
            }
        };
        match field_diff(field, &old.label, &new.label, old_text, new_text) {
            Some(field_diff) => {
                changed.push(field);
                diff.push_str(&field_diff);
            }
            None => unchanged.push(field),
        }
    }
    let mut text = format!(
        "Comparing {} {}: {} -> {}\n",
        post_type, post_id, old.label, new.label
    );
    if changed.is_empty() && unchanged.is_empty() {
        text.push_str("No title, content or excerpt to compare.");
    } else if changed.is_empty() {
        text.push_str(&format!("No differences in the {}.", unchanged.join(", ")));
    } else {
        text.push_str(&format!("Changed: {}.", changed.join(", ")));
        if !unchanged.is_empty() {
            text.push_str(&format!(" Unchanged: {}.", unchanged.join(", ")));
        }
    }
    if !one_side.is_empty() {
        text.push_str(&format!(
            "\nNot compared: {} (only one version has it).",
            one_side.join(", ")
        ));
    }
    if !rendered.is_empty() {
        text.push_str(&format!(
            "\nNote: the {} was compared as rendered HTML on both sides, because WordPress did not return its source for one version (this needs credentials with edit permission). Changes to block comments are not shown, and restore_revision needs the source.",
            rendered.join(", ")
        ));
    }
    if !diff.is_empty() {
        let (shown, truncated) = truncate_diff(&diff, DIFF_MAX_LINES, DIFF_MAX_BYTES);
        text.push_str("\n\n");
        text.push_str(&shown);
        if let Some((shown_lines, total_lines)) = truncated {
            text.push_str(&format!(
                "\n[Diff truncated: showed {shown_lines} of {total_lines} lines (limit {DIFF_MAX_LINES} lines or {DIFF_MAX_BYTES} bytes). Read the full versions with get_revisions (revision_id) and get_post.]"
            ));
        }
    }
    // 差分の最後の改行だけを除く。行末の空白は、変更の一部なので残す
    // （PR #873のレビュー）
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

impl WordPressHandler {
    /// 2つの版を読む（#811）。`to_revision_id`が無ければ、今の記事と比べる
    pub(super) async fn compare_revisions(
        &self,
        post_id: u64,
        from_revision_id: u64,
        to_revision_id: Option<u64>,
        post_type: &str,
    ) -> Result<(ComparedVersion, ComparedVersion), McpError> {
        let revision_version = |revision: &WordPressRevision| {
            ComparedVersion::new(
                format!(
                    "revision {}, {}",
                    revision.id,
                    revision.date.as_deref().unwrap_or("unknown date")
                ),
                revision.title.as_ref(),
                revision.content.as_ref(),
                revision.excerpt.as_ref(),
            )
        };
        let from = self
            .get_revision(post_id, from_revision_id, post_type)
            .await?;
        let old = revision_version(&from);
        let new = match to_revision_id {
            Some(to_revision_id) => {
                let to = self
                    .get_revision(post_id, to_revision_id, post_type)
                    .await?;
                revision_version(&to)
            }
            None => {
                let post = self.get_post(post_id, post_type, true).await?;
                // 投稿タイプが`title`に対応していないと、`title`は空として
                // 読まれる。リビジョンにも無ければ、比べない
                let title = (from.title.is_some()
                    || !post.title.rendered.is_empty()
                    || post.title.raw.is_some())
                .then_some(&post.title);
                ComparedVersion::new(
                    format!(
                        "current, modified {}",
                        post.modified.as_deref().unwrap_or("unknown")
                    ),
                    title,
                    post.content.as_ref(),
                    post.excerpt.as_ref(),
                )
            }
        };
        Ok((old, new))
    }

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
            "get_revisions",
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
            "get_revisions",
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
            "get_revisions",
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
                "get_revisions",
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
            // 前の版の名前（#926）は、前の版で必須だった引数が無ければ断る
            (
                "get_revision",
                serde_json::json!({"post_id": 7}),
                "Missing revision_id",
            ),
            (
                "compare_revisions",
                serde_json::json!({"post_id": 7, "revision_id": 3}),
                "Missing from_revision_id",
            ),
            (
                "get_revisions",
                serde_json::json!({"post_id": 7, "revision_id": 3, "from_revision_id": 2}),
                "revision_id and from_revision_id cannot be used together",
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

    /// 今の記事と比べる: 変わった項目だけを、原文の行ごとのunified diffで返す（#811）
    #[tokio::test]
    async fn test_compare_revisions_with_current_post() {
        let current = serde_json::json!({
            "id": 7,
            "status": "publish",
            "type": "post",
            "modified": "2026-11-20T10:00:00",
            "title": {"raw": "新しい題", "rendered": "新しい題"},
            "content": {
                "raw": "<!-- wp:paragraph -->\n<p>前の本文</p>\n<!-- /wp:paragraph -->\n\n<!-- wp:paragraph -->\n<p>足した段落</p>\n<!-- /wp:paragraph -->",
                "rendered": "<p>前の本文</p><p>足した段落</p>"
            },
            "excerpt": {"raw": "前の抜粋", "rendered": "<p>前の抜粋</p>"}
        });
        let mut revision = revision_json(11, 7);
        revision["content"]["raw"] =
            serde_json::json!("<!-- wp:paragraph -->\n<p>前の本文</p>\n<!-- /wp:paragraph -->");
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
                "200 OK",
                revision.to_string(),
            ),
            ("/wp-json/wp/v2/posts/7", "200 OK", current.to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revisions",
            serde_json::json!({"post_id": 7, "from_revision_id": 11}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with(
                "Comparing post 7: revision 11, 2026-11-18T09:00:00 -> current, modified 2026-11-20T10:00:00\nChanged: title, content. Unchanged: excerpt.\n\n"
            ),
            "{text}"
        );
        assert!(text.contains("--- title (revision 11, 2026-11-18T09:00:00)\n+++ title (current, modified 2026-11-20T10:00:00)\n@@ -1 +1 @@\n-前の題\n+新しい題\n"), "{text}");
        assert!(text.contains(" <!-- /wp:paragraph -->\n+\n+<!-- wp:paragraph -->\n+<p>足した段落</p>\n+<!-- /wp:paragraph -->"), "{text}");
        assert!(!text.contains("--- excerpt"), "{text}");
        // 表示用のHTMLではなく、原文で比べた
        assert!(!text.contains("rendered HTML"), "{text}");
    }

    /// 2つのリビジョンを比べる。同じなら、差が無いことだけを返す。原文が
    /// 無ければ、表示用のHTMLで比べたことを書く（#811）
    #[tokio::test]
    async fn test_compare_two_revisions() {
        let mut newer = revision_json(12, 7);
        newer["date"] = serde_json::json!("2026-11-19T09:00:00");
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
                "200 OK",
                revision_json(11, 7).to_string(),
            ),
            (
                "/wp-json/wp/v2/posts/7/revisions/12?context=edit",
                "200 OK",
                newer.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revisions",
            serde_json::json!({"post_id": 7, "from_revision_id": 11, "to_revision_id": 12}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            "Comparing post 7: revision 11, 2026-11-18T09:00:00 -> revision 12, 2026-11-19T09:00:00\nNo differences in the title, content, excerpt."
        );

        let mut no_source = revision_json(12, 7);
        no_source["content"] = serde_json::json!({"rendered": "<p>新しい本文</p>"});
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
                "200 OK",
                revision_json(11, 7).to_string(),
            ),
            (
                "/wp-json/wp/v2/posts/7/revisions/12?context=edit",
                "200 OK",
                no_source.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revisions",
            serde_json::json!({"post_id": 7, "from_revision_id": 11, "to_revision_id": 12}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("Changed: content. Unchanged: title, excerpt.\nNote: the content was compared as rendered HTML on both sides"), "{text}");
        // 片方の原文が無ければ、両方を表示用のHTMLで比べる（書式の違いを
        // 変更として出さない。PR #873のレビュー）
        assert!(
            text.ends_with("\n-<p>前の本文</p>\n+<p>新しい本文</p>"),
            "{text}"
        );
    }

    /// 行末の空白の変更も差分に残す。片方にだけある項目は比べない
    /// （PR #873のレビュー）
    #[test]
    fn test_compare_keeps_trailing_spaces_and_skips_one_sided_fields() {
        let content = |raw: &str| WordPressContent {
            rendered: String::new(),
            raw: Some(raw.to_string()),
            protected: false,
        };
        let old =
            ComparedVersion::new("revision 1, d".to_string(), None, Some(&content("a")), None);
        let new = ComparedVersion::new(
            "current".to_string(),
            None,
            Some(&content("a ")),
            Some(&content("抜粋")),
        );
        let text = compare_versions_text("post", 7, &old, &new);
        assert!(text.ends_with("\n-a\n+a "), "{text:?}");
        assert!(
            text.contains("Changed: content.\nNot compared: excerpt (only one version has it)."),
            "{text}"
        );
        assert!(!text.contains("--- excerpt"), "{text}");

        let no_fields = ComparedVersion::new("current".to_string(), None, None, None);
        assert!(compare_versions_text("post", 7, &no_fields, &no_fields)
            .ends_with("\nNo title, content or excerpt to compare."),);
    }

    /// 別の投稿のリビジョンとは比べない
    #[tokio::test]
    async fn test_compare_revisions_refuses_another_posts_revision() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts/7/revisions/11?context=edit",
            "200 OK",
            revision_json(11, 8).to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_revisions",
            serde_json::json!({"post_id": 7, "from_revision_id": 11}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "revision 11 belongs to post 8, not 7"),
            "{:?}",
            result
        );
    }

    /// 差分は、行数・バイト数の上限で切り、切ったことを返す。1行が上限を
    /// 超えるときは、文字の境目で切る（#811）
    #[test]
    fn test_truncate_diff() {
        let diff = "a\nb\nc\n";
        assert_eq!(truncate_diff(diff, 10, 100), (diff.to_string(), None));
        assert_eq!(
            truncate_diff(diff, 2, 100),
            ("a\nb\n".to_string(), Some((2, 3)))
        );
        assert_eq!(
            truncate_diff(diff, 10, 4),
            ("a\nb\n".to_string(), Some((2, 3)))
        );
        // 「あ」は3バイト。6バイトに収まるのは「+あ」と改行
        assert_eq!(
            truncate_diff("+あああ\n", 10, 6),
            ("+あ\n".to_string(), Some((1, 1)))
        );

        // 長い記事の差分は、上限の行数で切る
        let old = ComparedVersion::new(
            "revision 1, d".to_string(),
            None,
            Some(&WordPressContent {
                rendered: String::new(),
                raw: Some(String::new()),
                protected: false,
            }),
            None,
        );
        let long: String = (0..DIFF_MAX_LINES * 2)
            .map(|i| format!("<p>{i}</p>\n"))
            .collect();
        let new = ComparedVersion::new(
            "current".to_string(),
            None,
            Some(&WordPressContent {
                rendered: String::new(),
                raw: Some(long),
                protected: false,
            }),
            None,
        );
        let text = compare_versions_text("post", 7, &old, &new);
        assert!(
            text.ends_with(&format!(
                "[Diff truncated: showed {DIFF_MAX_LINES} of {} lines (limit {DIFF_MAX_LINES} lines or {DIFF_MAX_BYTES} bytes). Read the full versions with get_revisions (revision_id) and get_post.]",
                DIFF_MAX_LINES * 2 + 3
            )),
            "{}",
            &text[text.len().saturating_sub(300)..]
        );
    }

    #[tokio::test]
    async fn test_compare_revisions_checks_arguments() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (args, message) in [
            (
                serde_json::json!({"from_revision_id": 11}),
                "Missing post_id",
            ),
            (
                serde_json::json!({"post_id": 7}),
                "Missing from_revision_id",
            ),
            (
                serde_json::json!({"post_id": 7, "from_revision_id": 11, "to_revision_id": 0}),
                "to_revision_id must be a positive integer",
            ),
        ] {
            let result = call_tool_with(&handler, "compare_revisions", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{args}: {:?}",
                result
            );
        }
        assert_eq!(
            wordpress_tool_annotations("compare_revisions").read_only_hint,
            Some(true)
        );
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({"post_id": 7, "from_revision_id": 11}))
                .unwrap();
        assert_eq!(
            extract_target_id("compare_revisions", &Some(args)),
            Some("7".to_string())
        );
    }

    // ---- #642: カスタム投稿タイプと独自のタクソノミー ----
    // handler_for_local_serverは、post_types = ["product"]
}
