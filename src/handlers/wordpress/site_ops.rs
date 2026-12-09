//! サイトの運用に使う、読むだけのツール（#814）
//!
//! - `get_site_health`: WordPressのサイトヘルスの検査（`/wp-site-health/v1`）
//! - `get_unused_media`: どの記事にも使われていないメディアの候補。消さない
//! - `get_users`: 投稿者の名前とID。メールアドレス等は読まない
//! - `get_post_markdown`: 記事を、front matter付きのMarkdownにする

use super::*;

/// WordPressがRESTで行うサイトヘルスの検査（`/wp-site-health/v1/tests/...`）。
/// 管理画面のサイトヘルスのほかの検査（PHPの版等）は、RESTで行えない
const SITE_HEALTH_TESTS: &[&str] = &[
    "background-updates",
    "loopback-requests",
    "https-status",
    "dotorg-communication",
    "authorization-header",
    "page-cache",
];

/// 検査の説明を切り詰める文字数
const HEALTH_DESCRIPTION_CHARS: usize = 400;

/// `get_unused_media`で並べる上限
pub(super) const MAX_UNUSED_MEDIA_LISTED: usize = 200;

/// 使われていないメディアを探すときに、あわせて見ないもの（結果に書く）
const UNUSED_MEDIA_NOTE: &str = "These are candidates only. mcp-rs looked at the content and featured image of every post and page (and allowed custom post type) in any status except the trash, and at the site logo and icon. It did not look at widgets, the theme's header and background images, menus, custom fields, or data that plugins keep (such as product galleries), and it cannot see other sites that link to a file. Check each one before deleting it: delete_media deletes a file permanently (the media library has no trash).";

/// アップロードのURLから、ファイルを表す部分（`/wp-content/uploads/`の後、
/// 拡張子と`-scaled`を除く）。大きさ違いの画像（`-300x200`）も、これで始まる
fn upload_stem(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = match path.find("/wp-content/uploads/") {
        Some(index) => &path[index + "/wp-content/uploads/".len()..],
        None => path.rsplit_once('/').map_or(path, |(_, file)| file),
    };
    let stem = match path.rsplit_once('.') {
        Some((stem, _)) if !stem.ends_with('/') => stem,
        _ => path,
    };
    let stem = stem.strip_suffix("-scaled").unwrap_or(stem);
    // 短すぎるものは、ほかの文字列に紛れる
    (stem.chars().count() >= 3).then(|| stem.to_string())
}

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

/// メディアが、本文等（`haystack`）・IDの集まり（`used_ids`）で使われているか
fn media_is_used(
    media: &WordPressMedia,
    haystack: &str,
    used_ids: &std::collections::HashSet<u64>,
) -> bool {
    if media.id.is_some_and(|id| used_ids.contains(&id)) {
        return true;
    }
    // 日本語等のファイル名は、本文とメディアのURLとで、%で書くかが違うことがある
    media_urls(media)
        .iter()
        .filter_map(|url| upload_stem(url))
        .any(|stem| {
            let encoded = stem
                .split('/')
                .map(|segment| urlencoding::encode(segment).into_owned())
                .collect::<Vec<_>>()
                .join("/");
            haystack.contains(&stem)
                || haystack.contains(&encoded)
                || urlencoding::decode(&stem)
                    .is_ok_and(|decoded| haystack.contains(decoded.as_ref()))
        })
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
        let mut denied: Option<McpError> = None;
        for (test, result) in results {
            match result {
                Ok(check) => checks.push(serde_json::json!({
                    "test": test,
                    "status": check.get("status"),
                    "category": check.pointer("/badge/label"),
                    "label": plain(check.get("label").and_then(|v| v.as_str()).unwrap_or("")),
                    "description": truncate_chars_with_ellipsis(
                        &plain(check.get("description").and_then(|v| v.as_str()).unwrap_or("")),
                        HEALTH_DESCRIPTION_CHARS
                    ),
                })),
                Err(error) if error.to_string().contains("(rest_no_route)") => {
                    unavailable.push(test)
                }
                Err(error) if is_edit_context_denied(&error) => {
                    denied.get_or_insert(error);
                }
                Err(error) => failed.push(format!("{test}: {error}")),
            }
        }
        if checks.is_empty() {
            if let Some(error) = denied {
                return Err(McpError::ExternalApi(format!(
                    "{error}. Site Health needs the view_site_health_checks capability (administrators have it), and the WordPress user in the mcp-rs config may not have it"
                )));
            }
            if failed.is_empty() {
                return Err(McpError::ExternalApi(
                    "This WordPress does not offer Site Health over the REST API (it needs WordPress 5.6 or later)".to_string(),
                ));
            }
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
        if !failed.is_empty() {
            text.push_str(&format!("\nCould not run: {}", failed.join("; ")));
        }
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
        let mut haystack = String::new();
        let mut used_ids: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut endpoints = vec!["posts".to_string(), "pages".to_string()];
        // 読めなかったカスタム投稿タイプ。そこで使うメディアは、候補に入りうる
        let mut not_checked: Vec<String> = Vec::new();
        for post_type in self.allowed_post_types.iter() {
            match self.post_type_endpoint(post_type).await {
                Ok(endpoint) => endpoints.push(endpoint),
                Err(error) => not_checked.push(format!("{post_type} ({error})")),
            }
        }
        for endpoint in &endpoints {
            let read = self
                .fetch_all_pages::<serde_json::Value>(|page| {
                    format!(
                        "{}/wp-json/wp/v2/{}?context=edit&status=any&per_page=100&page={}&_fields=id,content,featured_media",
                        self.base_url, endpoint, page
                    )
                })
                .await;
            let items = match read {
                Ok((items, _total)) => items,
                Err(error) if is_edit_context_denied(&error) => {
                    return Err(McpError::ExternalApi(format!(
                        "{error}. get_unused_media reads every post, including drafts, so it needs credentials that may edit others' posts (Editor or Administrator)"
                    )))
                }
                // 投稿・固定ページを読めなければ、候補を出さない
                Err(error) if endpoint == "posts" || endpoint == "pages" => return Err(error),
                Err(error) => {
                    not_checked.push(format!("{endpoint} ({error})"));
                    continue;
                }
            };
            for item in &items {
                if let Some(id) = item.get("featured_media").and_then(|v| v.as_u64()) {
                    used_ids.insert(id);
                }
                for key in ["raw", "rendered"] {
                    if let Some(text) = item
                        .pointer(&format!("/content/{key}"))
                        .and_then(|v| v.as_str())
                    {
                        haystack.push_str(text);
                        haystack.push('\n');
                    }
                }
            }
        }
        // サイトのロゴ・アイコン。読めなければ、見ないまま続ける
        let settings: Result<serde_json::Value, McpError> = self
            .execute_request_with_retry(
                self.authed(
                    self.client
                        .get(format!("{}/wp-json/wp/v2/settings", self.base_url)),
                ),
            )
            .await;
        if let Ok(settings) = settings {
            for key in ["site_logo", "site_icon"] {
                if let Some(id) = settings.get(key).and_then(|v| v.as_u64()) {
                    used_ids.insert(id);
                }
            }
        }
        // ブロックの属性の中では、`/`が`\/`になっていることがある
        let haystack = haystack.replace("\\/", "/");
        used_ids.extend(media_ids_in(&haystack));
        let mut unused: Vec<&WordPressMedia> = media
            .iter()
            .filter(|item| !media_is_used(item, &haystack, &used_ids))
            .collect();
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
        let mut text = format!(
            "Found {} media files that no post seems to use, of {} in the media library{}:\n{}\n{}",
            unused.len(),
            media.len(),
            more,
            serde_json::to_string_pretty(&listed).unwrap_or_default(),
            UNUSED_MEDIA_NOTE
        );
        if !not_checked.is_empty() {
            text.push_str(&format!(
                "\nThese post types could not be read, so media used only there is listed too: {}",
                not_checked.join("; ")
            ));
        }
        Ok(text)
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
                "This post is password-protected, and WordPress hid its content: get_post_markdown needs credentials that may edit it".to_string(),
            ));
        }
        let body = match post.content.as_ref() {
            Some(content) => {
                let html = match content.raw.as_deref() {
                    Some(raw) if raw.contains("<!-- wp:") => raw,
                    _ => content.rendered.as_str(),
                };
                html_to_markdown(html)
            }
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
            match self.get_media_item(media_id).await {
                Ok(media) => {
                    if let Some(url) = media.source_url.filter(|u| !u.is_empty()) {
                        front.push(format!("featured_image: {}", yaml_string(&url)));
                    }
                }
                Err(_) => front.push(format!("featured_media: {media_id}")),
            }
        }
        Ok(format!("---\n{}\n---\n\n{}", front.join("\n"), body))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_upload_stem() {
        assert_eq!(
            upload_stem("https://example.com/wp-content/uploads/2024/05/photo-scaled.jpg"),
            Some("2024/05/photo".to_string())
        );
        assert_eq!(
            upload_stem("https://example.com/wp-content/uploads/2024/05/photo-300x200.jpg?x=1"),
            Some("2024/05/photo-300x200".to_string())
        );
        assert_eq!(
            upload_stem("https://cdn.example.com/files/report.pdf"),
            Some("report".to_string())
        );
        assert_eq!(upload_stem("https://example.com/a.png"), None);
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
    fn test_media_is_used() {
        let used = std::collections::HashSet::from([1]);
        let haystack = "<img src=\"https://example.com/wp-content/uploads/2024/05/b-150x150.jpg\"> 2024/05/%E5%86%99%E7%9C%9F.jpg";
        assert!(media_is_used(
            &media(1, "https://example.com/wp-content/uploads/x/a.jpg"),
            haystack,
            &used
        ));
        assert!(media_is_used(
            &media(2, "https://example.com/wp-content/uploads/2024/05/b.jpg"),
            haystack,
            &used
        ));
        assert!(media_is_used(
            &media(3, "https://example.com/wp-content/uploads/2024/05/写真.jpg"),
            haystack,
            &used
        ));
        assert!(!media_is_used(
            &media(4, "https://example.com/wp-content/uploads/2024/05/c.jpg"),
            haystack,
            &used
        ));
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
                "200 OK",
                check("recommended", "Loopback"),
            ),
            (
                "/wp-json/wp-site-health/v1/tests/authorization-header",
                "200 OK",
                check("good", "Auth header"),
            ),
            (
                "/wp-json/wp-site-health/v1/tests/page-cache",
                "404 Not Found",
                r#"{"code":"rest_no_route","message":"No route was found","data":{"status":404}}"#
                    .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_site_health", serde_json::json!({}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Site Health: 1 critical, 1 recommended, 2 good"),
            "{text}"
        );
        assert!(
            text.find("No HTTPS").unwrap() < text.find("Updates work").unwrap(),
            "{text}"
        );
        assert!(text.contains("Fine & dandy"), "{text}");
        assert!(
            text.contains("Not available on this WordPress version: page-cache"),
            "{text}"
        );
        assert!(
            text.contains("Could not run: dotorg-communication"),
            "{text}"
        );

        // 権限が無ければ、何が要るかを言う
        let base = spawn_routing_server(vec![(
            "/wp-json/wp-site-health/",
            "403 Forbidden",
            r#"{"code":"rest_forbidden","message":"Sorry, you are not allowed to do that.","data":{"status":403}}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let error = call_tool_with(&handler, "get_site_health", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("view_site_health_checks"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_get_users_reads_only_names() {
        let (base, requests) = spawn_routing_capturing_server(vec![(
            "/wp-json/wp/v2/users?",
            r#"[{"id":1,"name":"Ann &amp; Bob","slug":"ann"}]"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_users", serde_json::json!({}))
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
            (
                "/wp-json/wp/v2/posts?context=edit&status=any",
                LIST,
                r#"[{"id":10,"content":{"raw":"<img src=\"https:\/\/example.com\/wp-content\/uploads\/2024\/05\/in-content-300x200.jpg\">","rendered":""},"featured_media":0}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/pages?context=edit&status=any",
                LIST,
                r#"[{"id":11,"content":{"raw":"","rendered":"<img class=\"wp-image-5\">"},"featured_media":0}]"#.to_string(),
            ),
            ("/wp-json/wp/v2/types/product", "200 OK", product_type_json()),
            (
                "/wp-json/wp/v2/products?context=edit&status=any",
                LIST,
                r#"[{"id":21,"content":{"raw":"","rendered":""},"featured_media":2}]"#.to_string(),
            ),
            ("/wp-json/wp/v2/settings", "200 OK", r#"{"site_logo":4,"site_icon":0}"#.to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(&handler, "get_unused_media", serde_json::json!({}))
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
            text.contains("delete_media deletes a file permanently"),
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
        let result = call_tool_with(&handler, "get_unused_media", serde_json::json!({}))
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 media files"), "{text}");
        assert!(
            text.contains("These post types could not be read, so media used only there is listed too: product ("),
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
                "raw": "<!-- wp:paragraph --><p>Body <strong>text</strong></p><!-- /wp:paragraph -->",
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
            (
                "/wp-json/wp/v2/media/9",
                "200 OK",
                r#"{"id":9,"status":"inherit","source_url":"https://example.com/wp-content/uploads/f.jpg"}"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post_markdown",
            serde_json::json!({"post_id": 7}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            "---\ntitle: \"Hello & \\\"world\\\"\"\nid: 7\ntype: \"post\"\nstatus: \"publish\"\ndate: \"2026-01-02T03:04:05\"\nlink: \"https://example.com/p/\"\nslug: \"日本\"\nauthor: \"Ann\"\ncategories: [\"News & notes\"]\nexcerpt: \"Short\"\nfeatured_image: \"https://example.com/wp-content/uploads/f.jpg\"\n---\n\nBody **text**\n"
        );

        // 許していない投稿タイプは、読まずに断る
        let error = call_tool_with(
            &handler,
            "get_post_markdown",
            serde_json::json!({"post_id": 7, "post_type": "event"}),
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
