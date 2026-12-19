//! サイトの運用に使う、読むだけのツール（#814）
//!
//! - `get_site_health`: WordPressのサイトヘルスの検査（`/wp-site-health/v1`）
//! - `get_unused_media`: どの記事にも使われていないメディアの候補。消さない
//! - `get_users`: 投稿者の名前とID。メールアドレス等は読まない
//! - `get_post_markdown`: 記事を、front matter付きのMarkdownにする

use super::*;

/// WordPressがRESTで行うサイトヘルスの検査（`/wp-site-health/v1/tests/...`）。
/// 管理画面のサイトヘルスのほかの検査（PHPの版等）は、RESTで行えない。
/// `authorization-header`は、管理画面が送る決まった値で確かめる検査で、
/// mcp-rsの資格情報では、ヘッダーが届いていても「直すべき」になる
/// （PR #896のレビュー）ので、行わない
const SITE_HEALTH_TESTS: &[&str] = &[
    "background-updates",
    "loopback-requests",
    "https-status",
    "dotorg-communication",
    "page-cache",
];

/// 行わない`authorization-header`について、結果に書くこと
const AUTHORIZATION_HEADER_NOTE: &str = "The authorization-header check is not run: it needs a test value that only the Site Health screen sends, so run it there. mcp-rs signs in through that header, so the header reaches WordPress whenever these checks run.";

/// 検査の説明を切り詰める文字数
const HEALTH_DESCRIPTION_CHARS: usize = 400;

/// `get_unused_media`で並べる上限
pub(super) const MAX_UNUSED_MEDIA_LISTED: usize = 200;

/// 使われていないメディアを探すときに、あわせて見ないもの（結果に書く）
const UNUSED_MEDIA_NOTE: &str = "These are candidates only. mcp-rs did not look at widgets, the theme's header and background images, menus, custom fields, or data that plugins keep (such as product galleries), and it cannot see other sites that link to a file. Check each one before deleting it: delete_item with type 'media' deletes a file permanently (the media library has no trash).";

/// 同期パターンの中の同期パターンを、何段まで展開するか
const MAX_PATTERN_DEPTH: usize = 3;

/// 同期パターンを展開した後の本文の大きさの上限（バイト）。同じパターンを何度も
/// 参照する記事で、本文が際限なく大きくならないように
const MAX_EXPANDED_BYTES: usize = 4 * 1024 * 1024;

/// 1回の書き出しで読む同期パターンの数の上限
const MAX_PATTERNS_READ: usize = 50;

/// 本文の中で、メディアのIDを指すもの（ブロックの属性・画像のクラス等）
fn media_ids_in(content: &str) -> std::collections::HashSet<u64> {
    static PATTERNS: std::sync::LazyLock<Vec<Regex>> = std::sync::LazyLock::new(|| {
        [
            r"wp-image-(\d+)",
            r#""(?:id|mediaId|imageId|attachmentId)":(\d+)"#,
            r#"data-id="(\d+)""#,
            r"attachment_id=(\d+)",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("static regex is valid"))
        .collect()
    });
    static ID_LISTS: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?:ids="|"ids":\[)([\d,\s]+)"#).expect("static regex is valid")
    });
    let mut ids = std::collections::HashSet::new();
    for pattern in PATTERNS.iter() {
        for found in pattern.captures_iter(content) {
            if let Ok(id) = found[1].parse() {
                ids.insert(id);
            }
        }
    }
    for found in ID_LISTS.captures_iter(content) {
        ids.extend(
            found[1]
                .split(',')
                .filter_map(|id| id.trim().parse::<u64>().ok()),
        );
    }
    ids
}

/// アップロードのパス・ファイル名を、比べる形にする。%を戻し、拡張子と、
/// WordPressが付ける`-scaled`・`-rotated`・大きさ（`-300x200`）を除く。
/// 大きさ違いの画像も、元の画像と同じ形になる
fn upload_key(path: &str) -> String {
    static SIZE: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"-\d+x\d+$").expect("static regex is valid"));
    let path = path.split(['?', '#']).next().unwrap_or(path);
    // 日本語等のファイル名は、本文とメディアのURLとで、%で書くかが違うことがある
    let decoded = urlencoding::decode(path)
        .map(|d| d.into_owned())
        .unwrap_or_else(|_| path.to_string());
    let stem = match decoded.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !stem.ends_with('/') && !ext.contains('/') => stem,
        _ => decoded.as_str(),
    };
    let stem = SIZE.replace(stem, "");
    stem.strip_suffix("-scaled")
        .or_else(|| stem.strip_suffix("-rotated"))
        .unwrap_or(&stem)
        .to_string()
}

/// メディアのファイル（元・大きさ違い）のURL
fn media_urls(media: &WordPressMedia) -> Vec<String> {
    let mut urls: Vec<String> = media.source_url.iter().cloned().collect();
    if let Some(sizes) = media
        .media_details
        .as_ref()
        .and_then(|details| details.get("sizes"))
        .and_then(|sizes| sizes.as_object())
    {
        urls.extend(
            sizes
                .values()
                .filter_map(|size| size.get("source_url").and_then(|v| v.as_str()))
                .map(str::to_string),
        );
    }
    urls
}

/// 記事が使っているメディア。本文を1度だけ読んで作り、メディアごとに
/// 引く（本文を、メディアの数だけ探さない。PR #896のレビュー）
#[derive(Default)]
struct UsedMedia {
    ids: std::collections::HashSet<u64>,
    /// 本文のURLの、`/wp-content/uploads/`の後（`upload_key`の形）
    uploads: std::collections::HashSet<String>,
    /// 本文のURL・パスの、ファイル名（`upload_key`の形）
    files: std::collections::HashSet<String>,
}

impl UsedMedia {
    fn add_content(&mut self, content: &str) {
        static UPLOAD: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r#"wp-content/uploads/([^\s"'<>()\[\]\\,]+)"#)
                .expect("static regex is valid")
        });
        static FILE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(
                r#"([^\s"'<>()\[\]\\,=/?#&;]+\.[A-Za-z0-9]{2,5})(?:[\s"'<>()\[\]\\,?#&;]|$)"#,
            )
            .expect("static regex is valid")
        });
        // ブロックの属性の中では、`/`が`\/`になっていることがある
        let content = content.replace("\\/", "/");
        self.ids.extend(media_ids_in(&content));
        for found in UPLOAD.captures_iter(&content) {
            self.uploads.insert(upload_key(&found[1]));
        }
        for found in FILE.captures_iter(&content) {
            self.files.insert(upload_key(&found[1]));
        }
    }

    /// メディアが使われているか。アップロードのものは、年月のフォルダーを
    /// 含めて比べる（ほかの月の同じ名前のファイルと間違えない）
    fn uses(&self, media: &WordPressMedia) -> bool {
        if media.id.is_some_and(|id| self.ids.contains(&id)) {
            return true;
        }
        media_urls(media).iter().any(|url| {
            let path = url.split(['?', '#']).next().unwrap_or(url);
            match path.split_once("/wp-content/uploads/") {
                Some((_, upload)) => self.uploads.contains(&upload_key(upload)),
                None => self
                    .files
                    .contains(&upload_key(path.rsplit('/').next().unwrap_or(path))),
            }
        })
    }
}

/// サイトヘルスの検査の、対処の案内（`actions`）。文と、リンクの先
fn health_actions(actions: &str) -> Option<serde_json::Value> {
    static HREF: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"href=["']([^"']+)["']"#).expect("static regex is valid")
    });
    let text = plain(actions);
    let links: Vec<String> = HREF
        .captures_iter(actions)
        .map(|found| super::post_structure::decode_entities(&found[1]))
        .collect();
    if text.is_empty() && links.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "text": truncate_chars_with_ellipsis(&text, HEALTH_DESCRIPTION_CHARS),
        "links": links,
    }))
}

/// front matterの値（YAMLの、二重引用符で囲む文字列。JSONの文字列と同じ形）
fn yaml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// 文字参照を戻し、タグを除いた文字
fn plain(html: &str) -> String {
    super::post_structure::decode_entities(&html_to_plain_text(html))
        .trim()
        .to_string()
}

impl WordPressHandler {
    /// `get_site_health`（#814）
    pub(super) async fn get_site_health_text(&self) -> Result<String, McpError> {
        let results = futures::future::join_all(SITE_HEALTH_TESTS.iter().map(|test| async move {
            let url = format!("{}/wp-json/wp-site-health/v1/tests/{}", self.base_url, test);
            let result: Result<serde_json::Value, McpError> = self
                .execute_request_with_retry(self.authed(self.client.get(&url)))
                .await;
            (*test, result)
        }))
        .await;
        let mut checks: Vec<serde_json::Value> = Vec::new();
        let mut unavailable: Vec<&str> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        // 権限が無くて行えなかった検査（WordPressは、検査ごとに要る権限を
        // 変えられる。PR #896のレビュー）
        let mut denied: Vec<&str> = Vec::new();
        let mut denied_error: Option<McpError> = None;
        for (test, result) in results {
            match result {
                Ok(check) => {
                    let mut entry = serde_json::json!({
                        "test": test,
                        "status": check.get("status"),
                        "category": check.pointer("/badge/label"),
                        "label": plain(check.get("label").and_then(|v| v.as_str()).unwrap_or("")),
                        "description": truncate_chars_with_ellipsis(
                            &plain(check.get("description").and_then(|v| v.as_str()).unwrap_or("")),
                            HEALTH_DESCRIPTION_CHARS
                        ),
                    });
                    // 対処の案内（`page-cache`のガイドへのリンク等。PR #896のレビュー）
                    if let Some(actions) = check
                        .get("actions")
                        .and_then(|v| v.as_str())
                        .and_then(health_actions)
                    {
                        entry["actions"] = actions;
                    }
                    checks.push(entry);
                }
                Err(error) if error.to_string().contains("(rest_no_route)") => {
                    unavailable.push(test)
                }
                Err(error) if is_edit_context_denied(&error) => {
                    denied.push(test);
                    denied_error.get_or_insert(error);
                }
                Err(error) => failed.push(format!("{test}: {error}")),
            }
        }
        if checks.is_empty() {
            if let Some(error) = denied_error {
                return Err(McpError::ExternalApi(format!(
                    "{error}. Site Health needs the view_site_health_checks capability (administrators have it), and the WordPress user in the mcp-rs config may not have it"
                )));
            }
            if failed.is_empty() {
                return Err(McpError::ExternalApi(
                    "This WordPress does not offer Site Health over the REST API (it needs WordPress 5.6 or later)".to_string(),
                ));
            }
            // 1つも検査できなければ、成功としない。認証ヘッダーが届くとも
            // 言わない（#909）
            // 無い検査の名前も書く（PR #911のレビュー）
            let unavailable = if unavailable.is_empty() {
                String::new()
            } else {
                format!(
                    ". Not offered by this WordPress: {}",
                    unavailable.join(", ")
                )
            };
            return Err(McpError::ExternalApi(format!(
                "No Site Health check could be run: {}{unavailable}",
                failed.join("; ")
            )));
        }
        // 直すべきものから並べる
        let rank = |check: &serde_json::Value| match check["status"].as_str() {
            Some("critical") => 0,
            Some("recommended") => 1,
            _ => 2,
        };
        checks.sort_by_key(rank);
        let count = |status: &str| {
            checks
                .iter()
                .filter(|check| check["status"] == status)
                .count()
        };
        let mut text = format!(
            "Site Health: {} critical, {} recommended, {} good (critical: fix soon; recommended: worth fixing):\n{}",
            count("critical"),
            count("recommended"),
            count("good"),
            serde_json::to_string_pretty(&checks).unwrap_or_default()
        );
        if !unavailable.is_empty() {
            text.push_str(&format!(
                "\nNot available on this WordPress version: {}",
                unavailable.join(", ")
            ));
        }
        if !denied.is_empty() {
            text.push_str(&format!(
                "\nNot allowed for the WordPress user in the mcp-rs config, so not run: {}",
                denied.join(", ")
            ));
        }
        if !failed.is_empty() {
            text.push_str(&format!("\nCould not run: {}", failed.join("; ")));
        }
        text.push('\n');
        text.push_str(AUTHORIZATION_HEADER_NOTE);
        text.push_str("\nThese are the checks WordPress runs over the REST API. The Site Health screen in the WordPress admin (Tools → Site Health) has more, such as the PHP version and inactive plugins.");
        Ok(text)
    }

    /// `get_users`（#814）。名前・スラッグ・IDだけ（`_fields`で、ほかを
    /// 読まない）
    pub(super) async fn get_users_text(&self) -> Result<String, McpError> {
        let (users, _total) = self
            .fetch_all_pages::<serde_json::Value>(|page| {
                format!(
                    "{}/wp-json/wp/v2/users?per_page=100&page={}&_fields=id,name,slug",
                    self.base_url, page
                )
            })
            .await?;
        let users: Vec<serde_json::Value> = users
            .iter()
            .map(|user| {
                serde_json::json!({
                    "id": user.get("id"),
                    "name": plain(user.get("name").and_then(|v| v.as_str()).unwrap_or("")),
                    "slug": user.get("slug"),
                })
            })
            .collect();
        Ok(format!(
            "Found {} users. Use an id as author in get_posts to list that user's posts. WordPress lists only users who have published posts, unless the WordPress user in the mcp-rs config may list users (administrators):\n{}",
            users.len(),
            serde_json::to_string_pretty(&users).unwrap_or_default()
        ))
    }

    /// `get_unused_media`（#814）。消さない
    pub(super) async fn get_unused_media_text(&self) -> Result<String, McpError> {
        let (media, _total) = self.get_media().await?;
        let mut used = UsedMedia::default();
        // 読めなかったカスタム投稿タイプ。そこで使うメディアは、候補に入りうる
        let mut not_checked: Vec<String> = Vec::new();
        let mut endpoints = vec!["posts".to_string(), "pages".to_string()];
        for post_type in self.allowed_post_types.iter() {
            match self.post_type_endpoint(post_type).await {
                Ok(endpoint) => endpoints.push(endpoint),
                Err(error) => not_checked.push(format!("{post_type} ({error})")),
            }
        }
        // `status=any`は、検索から外す状態（プラグインが足すもの等）を含まない
        // ので、ゴミ箱のほかの状態を並べて読む（PR #896のレビュー）
        let statuses = self.post_statuses_except_trash().await;
        for endpoint in &endpoints {
            let read = self
                .fetch_all_pages::<serde_json::Value>(|page| {
                    format!(
                        "{}/wp-json/wp/v2/{}?context=edit&status={}&per_page=100&page={}&_fields=id,content,featured_media",
                        self.base_url,
                        endpoint,
                        statuses.as_deref().unwrap_or("any"),
                        page
                    )
                })
                .await;
            let items = match read {
                Ok((items, _total)) => items,
                // 投稿・固定ページを読めなければ、候補を出さない
                Err(error) if endpoint == "posts" || endpoint == "pages" => {
                    if is_edit_context_denied(&error) {
                        return Err(McpError::ExternalApi(format!(
                            "{error}. get_media with unused reads every post, including drafts, so it needs credentials that may edit others' posts (Editor or Administrator)"
                        )));
                    }
                    return Err(error);
                }
                // カスタム投稿タイプは、読めなくても続け、読めなかったと書く
                // （PR #896のレビュー）
                Err(error) => {
                    not_checked.push(format!("{endpoint} ({error})"));
                    continue;
                }
            };
            for item in &items {
                if let Some(id) = item.get("featured_media").and_then(|v| v.as_u64()) {
                    used.ids.insert(id);
                }
                for key in ["raw", "rendered"] {
                    if let Some(text) = item
                        .pointer(&format!("/content/{key}"))
                        .and_then(|v| v.as_str())
                    {
                        used.add_content(text);
                    }
                }
            }
        }
        let logo_checked = self.add_site_logo_and_icon(&mut used.ids).await;
        let mut unused: Vec<&WordPressMedia> =
            media.iter().filter(|item| !used.uses(item)).collect();
        unused.sort_by(|a, b| a.date.cmp(&b.date));
        let listed: Vec<serde_json::Value> = unused
            .iter()
            .take(MAX_UNUSED_MEDIA_LISTED)
            .map(|item| {
                serde_json::json!({
                    "id": item.id,
                    "title": item.title.as_ref().map(|t| plain(&t.rendered)),
                    "mime_type": item.mime_type,
                    "date": item.date,
                    "url": item.source_url,
                    "attached_to_post": item.post.filter(|post| *post != 0),
                })
            })
            .collect();
        let more = if unused.len() > MAX_UNUSED_MEDIA_LISTED {
            format!(" (the oldest {MAX_UNUSED_MEDIA_LISTED} are listed)")
        } else {
            String::new()
        };
        let looked_at = format!(
            "mcp-rs looked at the content and featured image of every post and page (and allowed custom post type) in {}{}.",
            match &statuses {
                Some(statuses) => format!("these statuses: {statuses}"),
                None => "any status except the trash".to_string(),
            },
            if logo_checked {
                ", and at the site logo and icon"
            } else {
                ""
            }
        );
        let mut text = format!(
            "Found {} media files that no post seems to use, of {} in the media library{}:\n{}\n{}\n{}",
            unused.len(),
            media.len(),
            more,
            serde_json::to_string_pretty(&listed).unwrap_or_default(),
            looked_at,
            UNUSED_MEDIA_NOTE
        );
        // `/statuses`は、プラグインが内部用（internal）として足した状態を
        // 返さない（#910）
        if statuses.is_some() {
            text.push_str("\nWordPress does not list statuses that plugins register as internal, so media used only by posts in such a status is listed too.");
        } else {
            text.push_str("\nWordPress did not list its post statuses, so posts in statuses that status=any leaves out (some added by plugins) were not checked.");
        }
        if !logo_checked {
            text.push_str("\nThe site logo and icon could not be read, so they may be listed too.");
        }
        if !not_checked.is_empty() {
            text.push_str(&format!(
                "\nThese post types could not be read, so media used only there is listed too: {}",
                not_checked.join("; ")
            ));
        }
        Ok(text)
    }

    /// ゴミ箱のほかの、記事の状態（`publish,draft,...`）。読めなければ`None`
    pub(super) async fn post_statuses_except_trash(&self) -> Option<String> {
        let url = format!("{}/wp-json/wp/v2/statuses", self.base_url);
        let statuses: serde_json::Value = self
            .execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
            .ok()?;
        let mut names: Vec<&str> = statuses
            .as_object()?
            .keys()
            .map(String::as_str)
            .filter(|name| !matches!(*name, "trash" | "auto-draft" | "inherit"))
            .filter(|name| {
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            })
            .collect();
        names.sort_unstable();
        (!names.is_empty()).then(|| names.join(","))
    }

    /// サイトのロゴ・アイコンのIDを足す。読めたら真。RESTの入口
    /// （`/wp-json/`）は編集者でも読め、設定（`/wp/v2/settings`）は管理者
    /// だけが読める（PR #896のレビュー）
    async fn add_site_logo_and_icon(&self, ids: &mut std::collections::HashSet<u64>) -> bool {
        let mut add = |found: &serde_json::Value| {
            let mut any = false;
            for key in ["site_logo", "site_icon"] {
                if let Some(value) = found.get(key) {
                    any = true;
                    if let Some(id) = value.as_u64() {
                        ids.insert(id);
                    }
                }
            }
            any
        };
        let index: Result<serde_json::Value, McpError> = self
            .execute_request_with_retry(self.authed(self.client.get(format!(
                "{}/wp-json/?_fields=site_logo,site_icon",
                self.base_url
            ))))
            .await;
        if index.is_ok_and(|index| add(&index)) {
            return true;
        }
        let settings: Result<serde_json::Value, McpError> = self
            .execute_request_with_retry(
                self.authed(
                    self.client
                        .get(format!("{}/wp-json/wp/v2/settings", self.base_url)),
                ),
            )
            .await;
        settings.is_ok_and(|settings| add(&settings))
    }

    /// `get_post_markdown`（#814）。ブロックエディターの記事は原文から、
    /// クラシックエディターの記事は表示用のHTMLから（段落の`<p>`は、表示の
    /// ときにWordPressが付ける）
    pub(super) async fn get_post_markdown_text(
        &self,
        post_id: u64,
        post_type: &str,
    ) -> Result<String, McpError> {
        let post = self.get_post(post_id, post_type, true).await?;
        if post
            .content
            .as_ref()
            .is_some_and(|c| c.protected && c.raw.is_none())
        {
            return Err(McpError::ExternalApi(
                "This post is password-protected, and WordPress hid its content: get_post with format 'markdown' needs credentials that may edit it".to_string(),
            ));
        }
        let body = match post.content.as_ref() {
            Some(content) => match content.raw.as_deref() {
                Some(raw) if raw.contains("<!-- wp:") => html_to_markdown(&mark_dynamic_blocks(
                    &self.expand_synced_patterns(raw).await,
                )),
                _ => html_to_markdown(&content.rendered),
            },
            None => String::new(),
        };
        let title = post
            .title
            .raw
            .clone()
            .unwrap_or_else(|| plain(&post.title.rendered));
        let mut front = vec![
            format!("title: {}", yaml_string(&title)),
            format!("id: {}", display_opt_id(post.id)),
            format!(
                "type: {}",
                yaml_string(post.post_type.as_deref().unwrap_or(post_type))
            ),
            format!("status: {}", yaml_string(&post.status)),
        ];
        for (key, value) in [
            ("date", post.date.as_deref()),
            ("date_gmt", post.date_gmt.as_deref()),
            ("modified", post.modified.as_deref()),
            ("link", post.link.as_deref()),
        ] {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                front.push(format!("{key}: {}", yaml_string(value)));
            }
        }
        if let Some(slug) = post.slug.as_deref().filter(|s| !s.is_empty()) {
            front.push(format!(
                "slug: {}",
                yaml_string(&decode_slug_for_display(slug))
            ));
        }
        if let Some(author) = post.author.filter(|a| *a != 0) {
            let name = self
                .names_by_id("users", &[author])
                .await
                .into_iter()
                .next();
            match name {
                Some(name) => front.push(format!("author: {}", yaml_string(&name))),
                None => front.push(format!("author: {author}")),
            }
        }
        for (key, endpoint, ids) in [
            ("categories", "categories", post.categories.as_deref()),
            ("tags", "tags", post.tags.as_deref()),
        ] {
            let Some(ids) = ids.filter(|ids| !ids.is_empty()) else {
                continue;
            };
            let names = self.names_by_id(endpoint, ids).await;
            let values: Vec<String> = if names.len() == ids.len() {
                names.iter().map(|name| yaml_string(name)).collect()
            } else {
                ids.iter().map(u64::to_string).collect()
            };
            front.push(format!("{key}: [{}]", values.join(", ")));
        }
        if let Some(excerpt) = post
            .excerpt
            .as_ref()
            .and_then(|e| e.raw.as_deref())
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            front.push(format!("excerpt: {}", yaml_string(&plain(excerpt))));
        }
        if let Some(media_id) = post.featured_media.filter(|id| *id != 0) {
            // URLが分からなければ、IDを書く（PR #896のレビュー）
            match self
                .get_media_item(media_id)
                .await
                .ok()
                .and_then(|media| media.source_url)
                .filter(|url| !url.is_empty())
            {
                Some(url) => front.push(format!("featured_image: {}", yaml_string(&url))),
                None => front.push(format!("featured_media: {media_id}")),
            }
        }
        Ok(format!("---\n{}\n---\n\n{}", front.join("\n"), body))
    }

    /// 同期パターン（`<!-- wp:block {"ref":N} /-->`）を、その中身にする。
    /// 本文の原文には参照しか無い（PR #896のレビュー）。読めなかったものは、
    /// 本文が欠けていると書く
    async fn expand_synced_patterns(&self, raw: &str) -> String {
        static REF: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
            Regex::new(r"<!-- wp:block (\{[^>]*?\}) /-->").expect("static regex is valid")
        });
        let missing = |id: u64| {
            format!(
                "<p>(Synced pattern {id} could not be read, so its content is missing here)</p>"
            )
        };
        let too_large = |id: u64| {
            format!(
                "<p>(Synced pattern {id} was not expanded here because the post would become too large)</p>"
            )
        };
        let id_of = |found: &regex::Captures| {
            serde_json::from_str::<serde_json::Value>(&found[1])
                .ok()
                .and_then(|attrs| attrs.get("ref").and_then(|v| v.as_u64()))
        };
        let mut contents: std::collections::HashMap<u64, Option<String>> =
            std::collections::HashMap::new();
        let mut fetched_bytes = 0usize;
        let mut text = raw.to_string();
        // パターンの中のパターンも展開する。互いを含むものは、深さで止める
        for _ in 0..MAX_PATTERN_DEPTH {
            let refs: Vec<(std::ops::Range<usize>, Option<u64>)> = REF
                .captures_iter(&text)
                .map(|found| (found.get(0).expect("whole match").range(), id_of(&found)))
                .collect();
            if refs.is_empty() {
                return text;
            }
            // 読む数と、読んだ本文の合計の大きさに上限を設ける。超えた後は読まず、
            // 展開しなかったと書く（PR #896のレビュー）
            for id in refs.iter().filter_map(|(_, id)| *id) {
                if contents.contains_key(&id)
                    || contents.len() >= MAX_PATTERNS_READ
                    || fetched_bytes >= MAX_EXPANDED_BYTES
                {
                    continue;
                }
                let content = self.synced_pattern_content(id).await;
                let size = content.as_ref().map_or(0, String::len);
                fetched_bytes += size;
                if fetched_bytes > MAX_EXPANDED_BYTES {
                    // 上限を超えた本文は持たない
                    continue;
                }
                contents.insert(id, content);
            }
            // 一致した範囲の外は元の本文から写し、新しい本文を1度だけ作る
            // （参照ごとに全文を作り直さない。PR #896のレビュー）
            let mut expanded = String::with_capacity(text.len());
            let mut last = 0;
            for (range, id) in refs {
                expanded.push_str(&text[last..range.start]);
                last = range.end;
                let Some(id) = id else { continue };
                match contents.get(&id) {
                    Some(Some(content))
                        if expanded.len() + content.len() + (text.len() - last)
                            <= MAX_EXPANDED_BYTES =>
                    {
                        expanded.push_str(content)
                    }
                    Some(None) => expanded.push_str(&missing(id)),
                    // 大きすぎる、または上限のために読まなかったもの
                    _ => expanded.push_str(&too_large(id)),
                }
            }
            expanded.push_str(&text[last..]);
            text = expanded;
        }
        // 深さを超えたもの
        REF.replace_all(&text, |found: &regex::Captures| {
            id_of(found).map(missing).unwrap_or_default()
        })
        .into_owned()
    }

    /// 同期パターン（再利用ブロック）の原文
    async fn synced_pattern_content(&self, id: u64) -> Option<String> {
        let url = format!("{}/wp-json/wp/v2/blocks/{id}", self.base_url);
        let block: serde_json::Value = self
            .execute_request_with_retry(
                self.authed(self.client.get(&url).query(&[("context", "view")])),
            )
            .await
            .ok()?;
        block
            .pointer("/content/raw")
            .or_else(|| block.pointer("/content/rendered"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    /// IDの順の、名前（ユーザー・カテゴリー・タグ）。読めなかったものは
    /// 返さない（呼ぶ側は、数が合わなければIDを使う）
    async fn names_by_id(&self, endpoint: &str, ids: &[u64]) -> Vec<String> {
        let include = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let url = format!(
            "{}/wp-json/wp/v2/{}?include={}&per_page=100&_fields=id,name",
            self.base_url, endpoint, include
        );
        let found: Vec<serde_json::Value> = match self
            .execute_request_with_retry(self.authed(self.client.get(&url)))
            .await
        {
            Ok(found) => found,
            Err(_) => return Vec::new(),
        };
        ids.iter()
            .filter_map(|id| {
                found
                    .iter()
                    .find(|item| item.get("id").and_then(|v| v.as_u64()) == Some(*id))
                    .and_then(|item| item.get("name").and_then(|v| v.as_str()))
                    .map(plain)
            })
            .collect()
    }
}

/// 1つの記事で、中身の無いブロックの場所に書く知らせの数の上限
const MAX_DYNAMIC_BLOCK_NOTES: usize = 100;

/// 本文に中身が保存されていないブロック（`<!-- wp:latest-posts /-->`か、
/// 開始と終わりの間が空のもの）の場所に、知らせを入れる（#910）。中身はWordPressが表示のときに作るので、
/// Markdownには書き出せない。黙って落とさない。区切り線等、中身が要らない
/// ものは除く
fn mark_dynamic_blocks(content: &str) -> String {
    let mut marked = String::with_capacity(content.len());
    let mut last = 0;
    let (mut notes, mut more) = (0usize, 0usize);
    let blocks = super::blocks::delimiters(content);
    for (index, block) in blocks.iter().enumerate() {
        let end = if block.void {
            block.end
        } else {
            // 開始のすぐ後に、同じ名前の終わりがあるか（PR #917のレビュー）
            match blocks.get(index + 1) {
                Some(next)
                    if !block.closer
                        && next.closer
                        && next.name == block.name
                        && content[block.end..next.start].trim().is_empty() =>
                {
                    next.end
                }
                _ => continue,
            }
        };
        if matches!(
            block.name.as_str(),
            "core/block" | "core/paragraph" | "core/separator" | "core/spacer"
        ) {
            continue;
        }
        if notes >= MAX_DYNAMIC_BLOCK_NOTES {
            more += 1;
            continue;
        }
        notes += 1;
        marked.push_str(&content[last..block.start]);
        marked.push_str(&format!(
            "<p>(Block {} is not included: the post has no saved content for it; WordPress creates such content when the page is shown)</p>",
            block.name
        ));
        last = end;
    }
    marked.push_str(&content[last..]);
    if more > 0 {
        marked.push_str(&format!(
            "<p>({more} more blocks without saved content are not included)</p>"
        ));
    }
    marked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 中身の保存されていないブロックは、省いたことを書く（#910）
    #[test]
    fn test_mark_dynamic_blocks() {
        let markdown = html_to_markdown(&mark_dynamic_blocks(
            "<!-- wp:paragraph --><p>a</p><!-- /wp:paragraph -->\n<!-- wp:latest-posts {\"postsToShow\":3} /-->\n<!-- wp:separator /-->\n<!-- wp:my-plugin/list /-->\n<!-- wp:my-plugin/pair -->\n<!-- /wp:my-plugin/pair -->\n<!-- wp:my-plugin/saved --><p>b</p><!-- /wp:my-plugin/saved -->\n<!-- wp:paragraph --><!-- /wp:paragraph -->",
        ));
        assert!(markdown.starts_with("a\n"), "{markdown}");
        assert!(markdown.ends_with("b\n"), "{markdown}");
        assert_eq!(markdown.matches("is not included").count(), 3);
        for name in ["core/latest-posts", "my-plugin/list", "my-plugin/pair"] {
            assert!(
                markdown.contains(&format!("Block {name} is not included")),
                "{markdown}"
            );
        }
        assert!(!markdown.contains("separator"), "{markdown}");
        let marked = mark_dynamic_blocks(&"<!-- wp:a /-->".repeat(MAX_DYNAMIC_BLOCK_NOTES + 5));
        assert_eq!(
            marked.matches("Block core/a ").count(),
            MAX_DYNAMIC_BLOCK_NOTES
        );
        assert!(marked.contains("(5 more blocks"));
    }

    #[test]
    fn test_upload_key() {
        assert_eq!(
            upload_key("2024/05/photo-scaled.jpg"),
            "2024/05/photo".to_string()
        );
        assert_eq!(
            upload_key("2024/05/photo-300x200.jpg?x=1"),
            "2024/05/photo".to_string()
        );
        assert_eq!(
            upload_key("2024/05/%E5%86%99%E7%9C%9F.jpg"),
            "2024/05/写真".to_string()
        );
        assert_eq!(upload_key("a.png"), "a".to_string());
    }

    #[test]
    fn test_media_ids_in() {
        let content = r#"<!-- wp:image {"id":12,"sizeSlug":"large"} --><img class="wp-image-12"/><!-- wp:gallery {"ids":[3, 4]} -->[gallery ids="5,6"]<!-- wp:media-text {"mediaId":7} --><img data-id="8">"#;
        let mut ids: Vec<u64> = media_ids_in(content).into_iter().collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![3, 4, 5, 6, 7, 8, 12]);
    }

    fn media(id: u64, url: &str) -> WordPressMedia {
        serde_json::from_value(serde_json::json!({
            "id": id, "status": "inherit", "source_url": url,
            "media_details": {"sizes": {"thumbnail": {"source_url": url.replace(".jpg", "-150x150.jpg")}}}
        }))
        .unwrap()
    }

    #[test]
    fn test_used_media() {
        let mut used = UsedMedia::default();
        used.ids.insert(1);
        used.add_content("<img src=\"https://example.com/wp-content/uploads/2024/05/b-150x150.jpg\"> <a href=\"/wp-content/uploads/2024/05/%E5%86%99%E7%9C%9F.jpg\">x</a>");
        used.add_content(r#"<img src="https://example.com/wp-content/uploads/a.png"><img src="https://cdn.example.net/files/report.pdf?v=2">"#);
        for (id, url) in [
            (1, "https://example.com/wp-content/uploads/x/a.jpg"),
            (2, "https://example.com/wp-content/uploads/2024/05/b.jpg"),
            (3, "https://example.com/wp-content/uploads/2024/05/写真.jpg"),
            // 短いファイル名も、URLが同じなら使われている（PR #896のレビュー）
            (5, "https://example.com/wp-content/uploads/a.png"),
            (6, "https://cdn.example.net/files/report.pdf"),
        ] {
            assert!(used.uses(&media(id, url)), "{url}");
        }
        for (id, url) in [
            (4, "https://example.com/wp-content/uploads/2024/05/c.jpg"),
            // 別の月の、同じ名前のファイル
            (7, "https://example.com/wp-content/uploads/2023/01/b.jpg"),
        ] {
            assert!(!used.uses(&media(id, url)), "{url}");
        }
    }

    const LIST: &str = "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1";

    #[tokio::test]
    async fn test_get_site_health() {
        let check = |status: &str, label: &str| {
            serde_json::json!({
                "label": label, "status": status, "badge": {"label": "Security"},
                "description": "<p>Fine &amp; dandy</p>", "test": "x"
            })
            .to_string()
        };
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp-site-health/v1/tests/background-updates",
                "200 OK",
                check("good", "Updates work"),
            ),
            (
                "/wp-json/wp-site-health/v1/tests/https-status",
                "200 OK",
                check("critical", "No HTTPS"),
            ),
            (
                "/wp-json/wp-site-health/v1/tests/loopback-requests",
                "404 Not Found",
                r#"{"code":"rest_no_route","message":"No route was found","data":{"status":404}}"#
                    .to_string(),
            ),
            // 検査ごとに権限が違うことがある（PR #896のレビュー）
            (
                "/wp-json/wp-site-health/v1/tests/dotorg-communication",
                "403 Forbidden",
                r#"{"code":"rest_forbidden","message":"Sorry, you are not allowed to do that.","data":{"status":403}}"#.to_string(),
            ),
            (
                "/wp-json/wp-site-health/v1/tests/page-cache",
                "200 OK",
                serde_json::json!({
                    "label": "Page cache", "status": "recommended", "badge": {"label": "Performance"},
                    "description": "<p>Slow</p>", "test": "page_cache",
                    "actions": "<p><a href=\"https://example.org/cache?a=1&amp;b=2\" target=\"_blank\">Learn more about page cache</a></p>"
                })
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "check_site",
            serde_json::json!({"check": "site_health"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Site Health: 1 critical, 1 recommended, 1 good"),
            "{text}"
        );
        assert!(
            text.find("No HTTPS").unwrap() < text.find("Updates work").unwrap(),
            "{text}"
        );
        assert!(text.contains("Fine & dandy"), "{text}");
        // 対処の案内とリンク（PR #896のレビュー）
        assert!(
            text.contains("\"text\": \"Learn more about page cache\""),
            "{text}"
        );
        assert!(
            text.contains("\"https://example.org/cache?a=1&b=2\""),
            "{text}"
        );
        assert!(
            text.contains("Not available on this WordPress version: loopback-requests"),
            "{text}"
        );
        assert!(text.contains("so not run: dotorg-communication"), "{text}");
        // `authorization-header`は、mcp-rsの資格情報では正しく確かめられない
        assert!(
            text.contains("The authorization-header check is not run"),
            "{text}"
        );
        assert!(!text.contains("Could not run"), "{text}");

        // 権限が無ければ、何が要るかを言う
        let base = spawn_routing_server(vec![(
            "/wp-json/wp-site-health/",
            "403 Forbidden",
            r#"{"code":"rest_forbidden","message":"Sorry, you are not allowed to do that.","data":{"status":403}}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let error = call_tool_with(
            &handler,
            "check_site",
            serde_json::json!({"check": "site_health"}),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("view_site_health_checks"),
            "{error}"
        );

        // 1つも検査できなければ、エラーにし、認証ヘッダーが届くとは言わない
        // （#909）
        let base = spawn_routing_server(vec![(
            "/wp-json/wp-site-health/",
            "400 Bad Request",
            r#"{"code":"broken","message":"Broken","data":{"status":400}}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let error = call_tool_with(
            &handler,
            "check_site",
            serde_json::json!({"check": "site_health"}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("No Site Health check could be run: background-updates:"),
            "{error}"
        );
        assert!(!error.contains("authorization-header"), "{error}");
    }

    #[tokio::test]
    async fn test_get_users_reads_only_names() {
        let (base, requests) = spawn_routing_capturing_server(vec![(
            "/wp-json/wp/v2/users?",
            r#"[{"id":1,"name":"Ann &amp; Bob","slug":"ann"}]"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_site_info",
            serde_json::json!({"type": "users"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 users"), "{text}");
        assert!(text.contains("\"name\": \"Ann & Bob\""), "{text}");
        assert_eq!(
            requests.lock().await[0].0,
            "GET /wp-json/wp/v2/users?per_page=100&page=1&_fields=id,name,slug"
        );
    }

    #[tokio::test]
    async fn test_get_unused_media() {
        let upload = |id: u64, file: &str| {
            serde_json::json!({
                "id": id, "status": "inherit", "date": format!("2024-05-0{id}T00:00:00"),
                "mime_type": "image/jpeg", "title": {"rendered": file},
                "source_url": format!("https://example.com/wp-content/uploads/2024/05/{file}")
            })
        };
        let media = serde_json::json!([
            upload(1, "in-content.jpg"),
            upload(2, "featured.jpg"),
            upload(3, "unused.jpg"),
            upload(4, "logo.png"),
            upload(5, "by-class.jpg"),
        ])
        .to_string();
        let base = spawn_routing_server(vec![
            ("/wp-json/wp/v2/media?", "200 OK\r\nX-WP-Total: 5\r\nX-WP-TotalPages: 1", media),
            // `status=any`が含まない状態も読む（PR #896のレビュー）
            (
                "/wp-json/wp/v2/statuses",
                "200 OK",
                r#"{"publish":{},"draft":{},"trash":{},"members-only":{}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/posts?context=edit&status=draft,members-only,publish&",
                LIST,
                r#"[{"id":10,"content":{"raw":"<img src=\"https:\/\/example.com\/wp-content\/uploads\/2024\/05\/in-content-300x200.jpg\">","rendered":""},"featured_media":0}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/pages?context=edit&status=draft,members-only,publish&",
                LIST,
                r#"[{"id":11,"content":{"raw":"","rendered":"<img class=\"wp-image-5\">"},"featured_media":0}]"#.to_string(),
            ),
            ("/wp-json/wp/v2/types/product", "200 OK", product_type_json()),
            (
                "/wp-json/wp/v2/products?context=edit&status=draft,members-only,publish&",
                LIST,
                r#"[{"id":21,"content":{"raw":"","rendered":""},"featured_media":2}]"#.to_string(),
            ),
            // ロゴ・アイコンは、編集者でも読めるRESTの入口から（PR #896のレビュー）
            ("/wp-json/?", "200 OK", r#"{"site_logo":4,"site_icon":0}"#.to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_media", serde_json::json!({"unused": true}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Found 1 media files that no post seems to use, of 5"),
            "{text}"
        );
        assert!(text.contains("unused.jpg"), "{text}");
        for used in ["in-content.jpg", "featured.jpg", "logo.png", "by-class.jpg"] {
            assert!(!text.contains(used), "{used}: {text}");
        }
        assert!(
            text.contains("delete_item with type 'media' deletes a file permanently"),
            "{text}"
        );
        assert!(
            text.contains(
                "in these statuses: draft,members-only,publish, and at the site logo and icon."
            ),
            "{text}"
        );

        // 読めないカスタム投稿タイプは、見なかったと書く（そこで使う画像が
        // 候補に入りうる）
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/media?",
                LIST,
                serde_json::json!([upload(2, "featured.jpg")]).to_string(),
            ),
            ("/wp-json/wp/v2/posts?", LIST, "[]".to_string()),
            ("/wp-json/wp/v2/pages?", LIST, "[]".to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_media", serde_json::json!({"unused": true}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 media files"), "{text}");
        assert!(
            text.contains("These post types could not be read, so media used only there is listed too: product ("),
            "{text}"
        );
        // 状態・ロゴを読めなければ、見なかったと書く
        assert!(
            text.contains("WordPress did not list its post statuses"),
            "{text}"
        );
        assert!(
            text.contains("The site logo and icon could not be read"),
            "{text}"
        );

        // カスタム投稿タイプの一覧だけが断られても、続ける（PR #896のレビュー）
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/media?",
                LIST,
                serde_json::json!([upload(2, "featured.jpg")]).to_string(),
            ),
            ("/wp-json/wp/v2/posts?", LIST, "[]".to_string()),
            ("/wp-json/wp/v2/pages?", LIST, "[]".to_string()),
            ("/wp-json/wp/v2/types/product", "200 OK", product_type_json()),
            (
                "/wp-json/wp/v2/products?",
                "403 Forbidden",
                r#"{"code":"rest_forbidden_context","message":"Sorry, you are not allowed to edit posts in this post type.","data":{"status":403}}"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_media", serde_json::json!({"unused": true}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 media files"), "{text}");
        assert!(
            text.contains("These post types could not be read, so media used only there is listed too: products ("),
            "{text}"
        );
    }

    #[tokio::test]
    async fn test_get_post_markdown() {
        let post = serde_json::json!({
            "id": 7, "status": "publish", "type": "post",
            "date": "2026-01-02T03:04:05", "link": "https://example.com/p/",
            "slug": "%e6%97%a5%e6%9c%ac",
            "title": {"raw": "Hello & \"world\"", "rendered": "Hello &amp; &#8220;world&#8221;"},
            "content": {
                "raw": "<!-- wp:paragraph --><p>Body <strong>text</strong></p><!-- /wp:paragraph --><!-- wp:block {\"ref\":30} /--><!-- wp:block {\"ref\":31} /-->",
                "rendered": "<p>Body</p>", "protected": false
            },
            "excerpt": {"raw": "Short", "rendered": "<p>Short</p>"},
            "author": 3, "featured_media": 9, "categories": [4], "tags": []
        })
        .to_string();
        let base = spawn_routing_server(vec![
            ("/wp-json/wp/v2/posts/7", "200 OK", post),
            ("/wp-json/wp/v2/users?include=3", "200 OK", r#"[{"id":3,"name":"Ann"}]"#.to_string()),
            (
                "/wp-json/wp/v2/categories?include=4",
                "200 OK",
                r#"[{"id":4,"name":"News &amp; notes"}]"#.to_string(),
            ),
            // 同期パターンは、その中身にする。読めなければ、欠けていると書く
            // （PR #896のレビュー）
            (
                "/wp-json/wp/v2/blocks/30",
                "200 OK",
                r#"{"id":30,"content":{"raw":"<!-- wp:paragraph --><p>From pattern</p><!-- /wp:paragraph -->"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/media/9",
                "200 OK",
                r#"{"id":9,"status":"inherit","source_url":"https://example.com/wp-content/uploads/f.jpg"}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/posts/8",
                "200 OK",
                serde_json::json!({
                    "id": 8, "status": "draft", "type": "post",
                    "title": {"raw": "No URL", "rendered": "No URL"},
                    "content": {"raw": "", "rendered": "", "protected": false},
                    "featured_media": 10
                })
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/media/10",
                "200 OK",
                r#"{"id":10,"status":"inherit"}"#.to_string(),
            ),
            // 同じパターンを何度も参照する記事は、上限の大きさまで展開する
            // （PR #896のレビュー）
            (
                "/wp-json/wp/v2/posts/11",
                "200 OK",
                serde_json::json!({
                    "id": 11, "status": "draft", "type": "post",
                    "title": {"raw": "Many", "rendered": "Many"},
                    "content": {
                        "raw": "<!-- wp:block {\"ref\":32} /-->".repeat(6),
                        "rendered": "", "protected": false
                    }
                })
                .to_string(),
            ),
            // 読んだ本文が上限を超えたら、その後は読まない（PR #896のレビュー）
            (
                "/wp-json/wp/v2/posts/12",
                "200 OK",
                serde_json::json!({
                    "id": 12, "status": "draft", "type": "post",
                    "title": {"raw": "Huge", "rendered": "Huge"},
                    "content": {
                        "raw": "<!-- wp:block {\"ref\":33} /--><!-- wp:block {\"ref\":30} /-->",
                        "rendered": "", "protected": false
                    }
                })
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/blocks/33",
                "200 OK",
                serde_json::json!({
                    "id": 33,
                    "content": {"raw": format!("<p>{}</p>", "b".repeat(4_500_000))}
                })
                .to_string(),
            ),
            (
                "/wp-json/wp/v2/blocks/32",
                "200 OK",
                serde_json::json!({
                    "id": 32,
                    "content": {"raw": format!("<p>{}</p>", "a".repeat(1_000_000))}
                })
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "markdown", "post_id": 7}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            "---\ntitle: \"Hello & \\\"world\\\"\"\nid: 7\ntype: \"post\"\nstatus: \"publish\"\ndate: \"2026-01-02T03:04:05\"\nlink: \"https://example.com/p/\"\nslug: \"日本\"\nauthor: \"Ann\"\ncategories: [\"News & notes\"]\nexcerpt: \"Short\"\nfeatured_image: \"https://example.com/wp-content/uploads/f.jpg\"\n---\n\nBody **text**\n\nFrom pattern\n\n(Synced pattern 31 could not be read, so its content is missing here)\n"
        );

        // アイキャッチのURLが無ければ、IDを書く（PR #896のレビュー）
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "markdown", "post_id": 8}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).contains("\nfeatured_media: 10\n"),
            "{}",
            tool_text(&result)
        );

        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "markdown", "post_id": 11}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(text.matches(&"a".repeat(1_000_000)).count(), 4);
        assert_eq!(
            text.matches(
                "(Synced pattern 32 was not expanded here because the post would become too large)"
            )
            .count(),
            2
        );

        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "markdown", "post_id": 12}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            !text.contains("bbbb") && !text.contains("From pattern"),
            "{text}"
        );
        for id in [33, 30] {
            assert!(
                text.contains(&format!("(Synced pattern {id} was not expanded here because the post would become too large)")),
                "{text}"
            );
        }

        // 許していない投稿タイプは、読まずに断る
        let error = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "markdown", "post_id": 7, "post_type": "event"}),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("not allowed"), "{error}");
    }

    #[test]
    fn test_new_tools_are_read_only() {
        for name in [
            "get_site_health",
            "get_users",
            "get_unused_media",
            "get_post_markdown",
        ] {
            assert_eq!(
                wordpress_tool_annotations(name).read_only_hint,
                Some(true),
                "{name}"
            );
        }
    }

    #[test]
    fn test_yaml_string() {
        assert_eq!(
            yaml_string("A \"quoted\": title\n"),
            r#""A \"quoted\": title\n""#
        );
    }
}
