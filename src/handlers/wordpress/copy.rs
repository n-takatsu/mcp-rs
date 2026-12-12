//! 登録したサイトの間で、記事を写す（#813）
//!
//! 写す元のサイトは、そのサイトの資格情報で読み、写す先のサイトは、そのサイトの
//! 資格情報で書く。ほかのサイトの資格情報を、別のサイトへ送らない。画像を
//! 取ってくるのは、写す元のサイトと同じオリジンのURLだけで、リダイレクトは
//! 追わない（#787と同じ考え方）。

use super::*;

/// ツール名
pub const COPY_TOOL_NAME: &str = "copy_post_between_sites";

/// 本文の中から上げ直す画像の数の上限。1回の呼び出しで、写す先へのアップロードが
/// 多くなりすぎないように
const MAX_COPIED_IMAGES: usize = 20;

/// 写すときに選べること
#[derive(Debug, Clone)]
pub(crate) struct CopyOptions {
    pub post_id: u64,
    pub post_type: String,
    pub status: String,
    pub create_missing_terms: bool,
    pub rehost_images: bool,
    pub allow_duplicate: bool,
}

impl CopyOptions {
    /// ツールの引数から読む（`from_site`・`to_site`は呼ぶ側が読む）
    pub(crate) fn from_arguments(
        args: &HashMap<String, serde_json::Value>,
    ) -> Result<Self, McpError> {
        let post_id = args
            .get("post_id")
            .and_then(|v| v.as_u64())
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                McpError::InvalidParams("post_id must be a positive integer".to_string())
            })?;
        let text = |key: &str, default: &str| -> Result<String, McpError> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(default.to_string()),
                Some(serde_json::Value::String(s)) => Ok(s.clone()),
                Some(_) => Err(McpError::InvalidParams(format!("{key} must be a string"))),
            }
        };
        let flag = |key: &str, default: bool| -> Result<bool, McpError> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(default),
                Some(serde_json::Value::Bool(b)) => Ok(*b),
                Some(_) => Err(McpError::InvalidParams(format!(
                    "{key} must be true or false"
                ))),
            }
        };
        let status = text("status", "draft")?;
        if !matches!(status.as_str(), "draft" | "pending" | "private" | "publish") {
            return Err(McpError::InvalidParams(format!(
                "status must be one of: draft, pending, private, publish (got '{}')",
                truncate_chars_with_ellipsis(&status, MAX_ECHOED_INPUT_CHARS)
            )));
        }
        Ok(Self {
            post_id,
            post_type: text("post_type", "post")?,
            status,
            create_missing_terms: flag("create_missing_terms", false)?,
            rehost_images: flag("rehost_images", true)?,
            allow_duplicate: flag("allow_duplicate", false)?,
        })
    }
}

/// ツールの定義。`sites`は登録したサイトの名前
pub fn copy_tool_definition(sites: &[&str]) -> Tool {
    Tool {
        name: COPY_TOOL_NAME.to_string(),
        title: Some("Copy a post between sites".to_string()),
        description: "Copy a post or page from one registered WordPress site to another (for example, from staging to production). Copies the title, content, excerpt, slug, categories and tags (matched by name), and the featured image. Images in the content that are stored on the source site are uploaded again to the target site, and their URLs are rewritten. The copy is created as a draft unless you pass status. To avoid copying the same post twice, it is refused when the target site already has a post with the same slug, unless you pass allow_duplicate. Categories and tags that the target site does not have are not created unless you pass create_missing_terms: the result lists them.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "from_site": {
                    "type": "string",
                    "enum": sites,
                    "description": "Site to copy from"
                },
                "to_site": {
                    "type": "string",
                    "enum": sites,
                    "description": "Site to copy to (not the same as from_site)"
                },
                "post_id": {
                    "type": "integer",
                    "description": "ID of the post or page on from_site"
                },
                "post_type": {
                    "type": "string",
                    "description": "post (default) or page. Another post type works when both sites allow it (post_types in the config)"
                },
                "status": {
                    "type": "string",
                    "enum": ["draft", "pending", "private", "publish"],
                    "description": "Status of the copy. Defaults to draft"
                },
                "create_missing_terms": {
                    "type": "boolean",
                    "description": "Create the categories and tags that to_site does not have. Defaults to false: they are left out and listed in the result"
                },
                "rehost_images": {
                    "type": "boolean",
                    "description": "Upload the images in the content that are stored on from_site to to_site, and rewrite their URLs. Defaults to true"
                },
                "allow_duplicate": {
                    "type": "boolean",
                    "description": "Copy even when to_site already has a post with the same slug. Defaults to false"
                }
            },
            "required": ["from_site", "to_site", "post_id"]
        }),
        annotations: Some(wordpress_tool_annotations(COPY_TOOL_NAME)),
        ..Default::default()
    }
}

/// 写した結果
#[derive(Debug, Default)]
pub(crate) struct CopyReport {
    pub new_post_id: Option<u64>,
    pub lines: Vec<String>,
}

/// 上げ直したメディア（写す元のURL → 写す先のID・URL）
type Rehosted = HashMap<String, (u64, String)>;

impl WordPressHandler {
    /// ツールの呼び出しのレート制限を確かめる（サイトをまたぐツール用）
    pub(crate) async fn check_tool_rate_limit(&self) -> Result<(), McpError> {
        self.rate_limiter
            .check_rate_limit(RATE_LIMIT_CLIENT_ID)
            .await
            .map_err(|e| {
                warn!("WordPress tool call rate limited: {}", e);
                McpError::Other(format!("Rate limit exceeded: {}", e))
            })
    }

    /// サイトをまたぐツールの呼び出しを、このサイトの監査ログに残す
    pub(crate) async fn audit_cross_site_call(
        &self,
        tool_name: &str,
        target_id: Option<&str>,
        result: &Result<serde_json::Value, McpError>,
        started: std::time::Instant,
    ) {
        self.audit_tool_call(tool_name, target_id, result, started)
            .await;
    }

    /// このサイト（写す元）の記事を、`target`（写す先）に写す
    pub(crate) async fn copy_post_to(
        &self,
        target: &WordPressHandler,
        from_name: &str,
        to_name: &str,
        options: &CopyOptions,
    ) -> Result<CopyReport, McpError> {
        let mut report = CopyReport::default();
        // 写す先で使えない投稿タイプなら、読む前に断る
        let target_endpoint = target.post_type_endpoint(&options.post_type).await?;
        let post = self
            .get_post(options.post_id, &options.post_type, true)
            .await?;

        let raw_or_rendered = |content: Option<&WordPressContent>,
                               what: &str,
                               notes: &mut Vec<String>| {
            match content {
                Some(c) => match &c.raw {
                    Some(raw) => raw.clone(),
                    None => {
                        if !c.rendered.is_empty() {
                            notes.push(format!(
                                "The {what} was copied from the rendered HTML: '{from_name}' did not return the original (it needs credentials that can edit the post)"
                            ));
                        }
                        c.rendered.clone()
                    }
                },
                None => String::new(),
            }
        };
        let mut notes = Vec::new();
        let title = raw_or_rendered(Some(&post.title), "title", &mut notes);
        let mut content = raw_or_rendered(post.content.as_ref(), "content", &mut notes);
        let excerpt = raw_or_rendered(post.excerpt.as_ref(), "excerpt", &mut notes);
        notes.dedup();
        let slug = post.slug.clone().filter(|s| !s.is_empty());

        // 同じ記事を2回写さないよう、同じスラッグの記事があれば断る
        match &slug {
            Some(slug) if !options.allow_duplicate => {
                if let Some(existing) = target.find_post_by_slug(&target_endpoint, slug).await? {
                    return Err(McpError::InvalidParams(format!(
                        "'{to_name}' already has a {} with the slug '{slug}': {existing}. It may be an earlier copy. To copy anyway, pass allow_duplicate: true",
                        options.post_type
                    )));
                }
            }
            Some(_) => {}
            None => notes.push(format!(
                "The post has no slug yet (a draft that was never saved with one), so mcp-rs could not check whether '{to_name}' already has a copy"
            )),
        }

        // カテゴリー・タグは名前で合わせる（`post`だけ）
        let (categories, tags) = if options.post_type == "post" {
            let categories = self
                .copy_categories(
                    target,
                    post.categories.as_deref().unwrap_or(&[]),
                    to_name,
                    options,
                    &mut report,
                )
                .await?;
            let tags = self
                .copy_tags(
                    target,
                    post.tags.as_deref().unwrap_or(&[]),
                    to_name,
                    options,
                    &mut report,
                )
                .await?;
            (categories, tags)
        } else {
            (None, None)
        };

        let mut rehosted = Rehosted::new();
        let mut uploaded_ids = Vec::new();
        if options.rehost_images {
            content = self
                .rehost_content_images(
                    target,
                    &content,
                    &mut rehosted,
                    &mut uploaded_ids,
                    &mut report,
                )
                .await;
        }

        let featured_media_id = match post.featured_media.filter(|id| *id > 0) {
            Some(id) => {
                self.copy_featured_image(target, id, &mut rehosted, &mut uploaded_ids, &mut report)
                    .await
            }
            None => None,
        };

        let created = target
            .create_advanced_post(PostCreateParams {
                title,
                content,
                post_type: options.post_type.clone(),
                status: options.status.clone(),
                categories,
                tags,
                featured_media_id,
                slug,
                excerpt: Some(excerpt).filter(|e| !e.is_empty()),
                ..Default::default()
            })
            .await
            .map_err(|e| {
                if uploaded_ids.is_empty() {
                    e
                } else {
                    McpError::ExternalApi(format!(
                        "{e}. The media uploaded to '{to_name}' for this copy were kept: IDs {}. Delete them with delete_media if you do not retry",
                        join_ids(&uploaded_ids)
                    ))
                }
            })?;

        let new_id = created.id.unwrap_or_default();
        report.new_post_id = Some(new_id);
        let mut head = format!(
            "Copied {} {} from '{from_name}' to '{to_name}' as {} {} (status: {})",
            options.post_type, options.post_id, options.post_type, new_id, created.status
        );
        if let Some(link) = &created.link {
            head.push_str(&format!(": {link}"));
        }
        report.lines.insert(0, head);
        report.lines.extend(notes);
        Ok(report)
    }

    /// `endpoint`（`posts`等）で、スラッグが`slug`の記事を探す。ゴミ箱以外の
    /// どの状態でも探す
    async fn find_post_by_slug(
        &self,
        endpoint: &str,
        slug: &str,
    ) -> Result<Option<String>, McpError> {
        let mut url = url::Url::parse(&format!("{}/wp-json/wp/v2/{}", self.base_url, endpoint))
            .map_err(|e| McpError::Other(format!("invalid site URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("slug", slug)
            .append_pair("status", "publish,future,draft,pending,private")
            .append_pair("_fields", "id,status,link");
        let found: Vec<serde_json::Value> = self.fetch_json(url.as_str(), None).await?;
        Ok(found.first().map(|post| {
            format!(
                "ID {} ({})",
                post.get("id").and_then(|v| v.as_u64()).unwrap_or_default(),
                post.get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
            )
        }))
    }

    async fn copy_categories(
        &self,
        target: &WordPressHandler,
        ids: &[u64],
        to_name: &str,
        options: &CopyOptions,
        report: &mut CopyReport,
    ) -> Result<Option<Vec<u64>>, McpError> {
        if ids.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> = self
            .get_categories()
            .await?
            .into_iter()
            .filter(|c| c.id.is_some_and(|id| ids.contains(&id)))
            .map(|c| c.name)
            .collect();
        let existing: Vec<(String, u64)> = target
            .get_categories()
            .await?
            .into_iter()
            .filter_map(|c| c.id.map(|id| (c.name, id)))
            .collect();
        let mut matched = Vec::new();
        let mut missing = Vec::new();
        let mut created = Vec::new();
        for name in names {
            if let Some(id) = find_term(&existing, &name) {
                matched.push(id);
            } else if options.create_missing_terms {
                let category = target.create_category(&name, None, None, None).await?;
                matched.extend(category.id);
                created.push(name);
            } else {
                missing.push(name);
            }
        }
        report_terms(report, "categories", to_name, &created, &missing);
        // 合うものが無ければ送らない（WordPressの既定のまま）
        Ok(Some(matched).filter(|ids| !ids.is_empty()))
    }

    async fn copy_tags(
        &self,
        target: &WordPressHandler,
        ids: &[u64],
        to_name: &str,
        options: &CopyOptions,
        report: &mut CopyReport,
    ) -> Result<Option<Vec<u64>>, McpError> {
        if ids.is_empty() {
            return Ok(None);
        }
        let names: Vec<String> = self
            .get_tags()
            .await?
            .into_iter()
            .filter(|t| t.id.is_some_and(|id| ids.contains(&id)))
            .map(|t| t.name)
            .collect();
        let existing: Vec<(String, u64)> = target
            .get_tags()
            .await?
            .into_iter()
            .filter_map(|t| t.id.map(|id| (t.name, id)))
            .collect();
        let mut matched = Vec::new();
        let mut missing = Vec::new();
        let mut created = Vec::new();
        for name in names {
            if let Some(id) = find_term(&existing, &name) {
                matched.push(id);
            } else if options.create_missing_terms {
                let tag = target.create_tag(&name, None, None).await?;
                matched.extend(tag.id);
                created.push(name);
            } else {
                missing.push(name);
            }
        }
        report_terms(report, "tags", to_name, &created, &missing);
        // 合うものが無ければ送らない（WordPressの既定のまま）
        Ok(Some(matched).filter(|ids| !ids.is_empty()))
    }

    /// 本文の画像のうち、このサイトにあるものを`target`に上げ直し、URLと
    /// メディアのIDを書き換えた本文を返す。上げ直せなかった画像は、元のURLの
    /// まま残し、結果に書く
    async fn rehost_content_images(
        &self,
        target: &WordPressHandler,
        content: &str,
        rehosted: &mut Rehosted,
        uploaded_ids: &mut Vec<u64>,
        report: &mut CopyReport,
    ) -> String {
        let images = content_images(content);
        let (ours, others): (Vec<&ContentImage>, Vec<&ContentImage>) = images
            .iter()
            .partition(|image| same_origin(&image.url, &self.base_url));
        let mut other_urls: Vec<&str> = others.iter().map(|i| i.url.as_str()).collect();
        other_urls.sort();
        other_urls.dedup();
        if !other_urls.is_empty() {
            report.lines.push(format!(
                "Images not stored on the source site were kept as they are: {}",
                other_urls.len()
            ));
        }

        let mut urls: Vec<&str> = ours.iter().map(|i| i.url.as_str()).collect();
        urls.sort();
        urls.dedup();
        let mut failed = Vec::new();
        let mut skipped = 0;
        for (index, url) in urls.iter().enumerate() {
            if index >= MAX_COPIED_IMAGES {
                skipped += 1;
                continue;
            }
            if let Err(e) = self.rehost_one(target, url, rehosted, uploaded_ids).await {
                failed.push(format!("{url} ({e})"));
            }
        }
        if !rehosted.is_empty() {
            report.lines.push(format!(
                "Images uploaded again to the target site: {}",
                rehosted.len()
            ));
        }
        if !failed.is_empty() {
            report.lines.push(format!(
                "Images that could not be uploaded again kept the source URL: {}",
                failed.join("; ")
            ));
        }
        if skipped > 0 {
            report.lines.push(format!(
                "Only the first {MAX_COPIED_IMAGES} images were uploaded again; {skipped} kept the source URL"
            ));
        }

        // メディアのID（`wp-image-N`・ブロックの`"id":N`）も、新しいIDにする
        let mut ids = HashMap::new();
        for image in &ours {
            if let (Some(old), Some((new, _))) = (image.media_id, rehosted.get(&image.url)) {
                ids.insert(old, *new);
            }
        }
        let urls: HashMap<String, String> = rehosted
            .iter()
            .map(|(old, (_, new))| (old.clone(), new.clone()))
            .collect();
        rewrite_images(content, &urls, &ids)
    }

    async fn copy_featured_image(
        &self,
        target: &WordPressHandler,
        media_id: u64,
        rehosted: &mut Rehosted,
        uploaded_ids: &mut Vec<u64>,
        report: &mut CopyReport,
    ) -> Option<u64> {
        let media = match self.get_media_item(media_id).await {
            Ok(media) => media,
            Err(e) => {
                report
                    .lines
                    .push(format!("The featured image was not copied: {e}"));
                return None;
            }
        };
        let Some(url) = media.source_url.clone() else {
            report
                .lines
                .push("The featured image was not copied: it has no file URL".to_string());
            return None;
        };
        let reused = rehosted.contains_key(&url);
        match self.rehost_one(target, &url, rehosted, uploaded_ids).await {
            Ok(new_id) => {
                let alt = media.alt_text.clone().filter(|a| !a.is_empty());
                if let (Some(alt), false) = (alt, reused) {
                    let params = MediaUpdateParams {
                        alt_text: Some(alt),
                        ..Default::default()
                    };
                    if let Err(e) = target.update_media(new_id, params).await {
                        report.lines.push(format!(
                            "The alt text of the featured image was not copied: {e}"
                        ));
                    }
                }
                report
                    .lines
                    .push(format!("Featured image: uploaded again as media {new_id}"));
                Some(new_id)
            }
            Err(e) => {
                report
                    .lines
                    .push(format!("The featured image was not copied: {e}"));
                None
            }
        }
    }

    /// `url`（このサイトのファイル）を`target`に上げ直し、新しいメディアのIDを
    /// 返す。同じURLは1回だけ上げる
    async fn rehost_one(
        &self,
        target: &WordPressHandler,
        url: &str,
        rehosted: &mut Rehosted,
        uploaded_ids: &mut Vec<u64>,
    ) -> Result<u64, McpError> {
        if let Some((id, _)) = rehosted.get(url) {
            return Ok(*id);
        }
        let (bytes, filename, mime_type) = self.download_site_file(url).await?;
        let media = target.upload_media(&bytes, &filename, mime_type).await?;
        let id = media.id.unwrap_or_default();
        uploaded_ids.push(id);
        let new_url = media.source_url.unwrap_or_else(|| url.to_string());
        rehosted.insert(url.to_string(), (id, new_url));
        Ok(id)
    }

    /// このサイトのファイルを取ってくる。サイトと同じオリジンのURLだけで、
    /// リダイレクトは追わない（資格情報を、ほかの場所へ送らないように）
    pub(super) async fn download_site_file(
        &self,
        url: &str,
    ) -> Result<(Vec<u8>, String, &'static str), McpError> {
        if !same_origin(url, &self.base_url) {
            return Err(McpError::InvalidParams(
                "the file is not on the source site".to_string(),
            ));
        }
        let filename = url::Url::parse(url)
            .ok()
            .and_then(|u| {
                u.path_segments()
                    .and_then(|mut s| s.next_back().map(str::to_string))
            })
            .map(|name| percent_decode_name(&name))
            .filter(|name| !name.is_empty())
            .ok_or_else(|| McpError::InvalidParams("the URL has no file name".to_string()))?;
        let extension = filename_extension(&filename)
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let mime_type = ALLOWED_UPLOADS
            .iter()
            .find(|(_, extensions)| extensions.contains(&extension.as_str()))
            .map(|(mime, _)| *mime)
            .ok_or_else(|| {
                McpError::InvalidParams(format!(
                    "'.{extension}' files cannot be uploaded with upload_media"
                ))
            })?;
        let mut request = self.rest_client.get(url);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        let response = request
            .send()
            .await
            .map_err(|e| McpError::ExternalApi(format!("could not download the file: {e}")))?;
        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "could not download the file: HTTP {}",
                response.status()
            )));
        }
        let bytes = read_body_bytes_limited(response, MAX_UPLOAD_SIZE_BYTES).await?;
        Ok((bytes, filename, mime_type))
    }
}

/// 本文の画像
#[derive(Debug, PartialEq)]
pub(super) struct ContentImage {
    pub url: String,
    /// `class="wp-image-N"`のN（メディアのID）
    pub media_id: Option<u64>,
}

/// 本文の`<img>`の`src`と、メディアのID
pub(super) fn content_images(content: &str) -> Vec<ContentImage> {
    static IMG: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static SRC: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ID: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let img = IMG.get_or_init(|| Regex::new(r"(?is)<img\b[^>]*>").unwrap());
    let src = SRC.get_or_init(|| Regex::new(r#"(?is)\ssrc\s*=\s*["']([^"']+)["']"#).unwrap());
    let id = ID.get_or_init(|| Regex::new(r"\bwp-image-(\d+)\b").unwrap());
    img.find_iter(content)
        .filter_map(|tag| {
            let tag = tag.as_str();
            let url = src.captures(tag)?.get(1)?.as_str().replace("&amp;", "&");
            let media_id = id
                .captures(tag)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse().ok());
            Some(ContentImage { url, media_id })
        })
        .collect()
}

/// 本文の画像のURLとメディアのIDを書き換える。IDは、`wp-image-N`と、
/// `<!-- wp:image {...} -->`の`"id":N`だけを書き換える
pub(super) fn rewrite_images(
    content: &str,
    urls: &HashMap<String, String>,
    ids: &HashMap<u64, u64>,
) -> String {
    let mut text = content.to_string();
    // 長いURLから置き換える（短いURLが、長いURLの一部のことがある）
    let mut pairs: Vec<(&String, &String)> = urls.iter().collect();
    pairs.sort_by_key(|(old, _)| std::cmp::Reverse(old.len()));
    for (old, new) in pairs {
        text = text.replace(old.as_str(), new);
        let escaped_old = old.replace('&', "&amp;");
        if escaped_old != *old {
            text = text.replace(&escaped_old, &new.replace('&', "&amp;"));
        }
    }
    if ids.is_empty() {
        return text;
    }
    static CLASS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static BLOCK: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ID: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let class = CLASS.get_or_init(|| Regex::new(r"\bwp-image-(\d+)\b").unwrap());
    let block = BLOCK.get_or_init(|| Regex::new(r"<!--\s*wp:image\s+\{[^\n]*?\}\s*/?-->").unwrap());
    let id = ID.get_or_init(|| Regex::new(r#""id"\s*:\s*(\d+)"#).unwrap());
    let replace_id =
        |old: &str| -> Option<u64> { old.parse().ok().and_then(|n: u64| ids.get(&n).copied()) };
    let text = class.replace_all(&text, |c: &regex::Captures| match replace_id(&c[1]) {
        Some(new) => format!("wp-image-{new}"),
        None => c[0].to_string(),
    });
    block
        .replace_all(&text, |c: &regex::Captures| {
            id.replace_all(&c[0], |inner: &regex::Captures| {
                match replace_id(&inner[1]) {
                    Some(new) => format!("\"id\":{new}"),
                    None => inner[0].to_string(),
                }
            })
            .into_owned()
        })
        .into_owned()
}

/// `url`が、`base_url`と同じオリジン（スキーム・ホスト・ポート）か
pub(super) fn same_origin(url: &str, base_url: &str) -> bool {
    let (Ok(url), Ok(base)) = (url::Url::parse(url), url::Url::parse(base_url)) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.origin() == base.origin()
}

/// 名前で項目を探す。同じ名前が無ければ、大文字・小文字を区別せずに探す
fn find_term(existing: &[(String, u64)], name: &str) -> Option<u64> {
    existing
        .iter()
        .find(|(n, _)| n == name)
        .or_else(|| {
            existing
                .iter()
                .find(|(n, _)| n.to_lowercase() == name.to_lowercase())
        })
        .map(|(_, id)| *id)
}

fn report_terms(
    report: &mut CopyReport,
    kind: &str,
    to_name: &str,
    created: &[String],
    missing: &[String],
) {
    if !created.is_empty() {
        report.lines.push(format!(
            "Created {kind} on '{to_name}': {}",
            created.join(", ")
        ));
    }
    if !missing.is_empty() {
        report.lines.push(format!(
            "Not set, because '{to_name}' does not have these {kind} (pass create_missing_terms: true to create them): {}",
            missing.join(", ")
        ));
    }
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// URLのファイル名の`%XX`を戻す（戻せなければそのまま）
fn percent_decode_name(name: &str) -> String {
    url::form_urlencoded::parse(format!("n={}", name.replace('+', "%2B")).as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_content_images_reads_src_and_media_id() {
        let content = r#"<!-- wp:image {"id":12,"sizeSlug":"large"} -->
<figure class="wp-block-image size-large"><img src="https://a.example/wp-content/uploads/2026/01/cat-1024x768.jpg" alt="" class="wp-image-12"/></figure>
<!-- /wp:image -->
<p><img src='https://cdn.example/x.png?a=1&amp;b=2'></p>"#;
        assert_eq!(
            content_images(content),
            vec![
                ContentImage {
                    url: "https://a.example/wp-content/uploads/2026/01/cat-1024x768.jpg"
                        .to_string(),
                    media_id: Some(12),
                },
                ContentImage {
                    url: "https://cdn.example/x.png?a=1&b=2".to_string(),
                    media_id: None,
                },
            ]
        );
    }

    #[test]
    fn test_rewrite_images_replaces_urls_and_ids() {
        let content = r#"<!-- wp:image {"id":12,"sizeSlug":"large"} -->
<figure><img src="https://a.example/u/cat.jpg" class="wp-image-12"/></figure>
<!-- /wp:image -->
<!-- wp:paragraph {"id":12} --><p>wp-image-123 stays</p><!-- /wp:paragraph -->"#;
        let urls = HashMap::from([(
            "https://a.example/u/cat.jpg".to_string(),
            "https://b.example/u/cat.jpg".to_string(),
        )]);
        let ids = HashMap::from([(12, 40)]);
        let rewritten = rewrite_images(content, &urls, &ids);
        assert!(
            rewritten.contains(r#"<!-- wp:image {"id":40,"sizeSlug":"large"} -->"#),
            "{rewritten}"
        );
        assert!(
            rewritten.contains(r#"src="https://b.example/u/cat.jpg" class="wp-image-40""#),
            "{rewritten}"
        );
        // ほかのブロックの"id"と、別のIDは変えない
        assert!(
            rewritten.contains(r#"<!-- wp:paragraph {"id":12} -->"#),
            "{rewritten}"
        );
        assert!(rewritten.contains("wp-image-123 stays"), "{rewritten}");
    }

    #[test]
    fn test_same_origin() {
        assert!(same_origin("https://a.example/x.jpg", "https://a.example"));
        assert!(!same_origin("http://a.example/x.jpg", "https://a.example"));
        assert!(!same_origin(
            "https://a.example:8443/x.jpg",
            "https://a.example"
        ));
        assert!(!same_origin(
            "https://cdn.a.example/x.jpg",
            "https://a.example"
        ));
        assert!(!same_origin(
            "data:image/png;base64,AAAA",
            "https://a.example"
        ));
    }

    #[test]
    fn test_find_term_prefers_the_exact_name() {
        let existing = vec![("news".to_string(), 1), ("News".to_string(), 2)];
        assert_eq!(find_term(&existing, "News"), Some(2));
        assert_eq!(find_term(&existing, "NEWS"), Some(1));
        assert_eq!(find_term(&existing, "Other"), None);
    }

    fn with_credentials(mut handler: WordPressHandler) -> WordPressHandler {
        handler.username = Some("user".to_string());
        handler.password = Some("app password".to_string());
        handler
    }

    /// 写す元のサイト。投稿5（本文に、このサイトの画像と、ほかの場所の画像）、
    /// カテゴリー「News」、タグ「rust」、アイキャッチ画像（メディア7）
    async fn source_site() -> WordPressHandler {
        let post = serde_json::json!({
            "id": 5,
            "slug": "hello-world",
            "status": "publish",
            "type": "post",
            "title": { "rendered": "Hello", "raw": "Hello" },
            "content": {
                "rendered": "<p>rendered</p>",
                "raw": "<!-- wp:image {\"id\":12} -->\n<figure><img src=\"{base_url}/wp-content/uploads/cat.gif\" class=\"wp-image-12\"/></figure>\n<!-- /wp:image -->\n<p><img src=\"https://cdn.example/dog.gif\"></p>"
            },
            "excerpt": { "rendered": "<p>e</p>", "raw": "Short" },
            "categories": [3],
            "tags": [4],
            "featured_media": 7
        })
        .to_string();
        let base = spawn_routing_server(vec![
            ("/wp-json/wp/v2/posts/5", "200 OK", post),
            (
                "/wp-json/wp/v2/categories",
                "200 OK",
                r#"[{"id":3,"name":"News","slug":"news","description":""}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/tags",
                "200 OK",
                r#"[{"id":4,"name":"rust","slug":"rust","description":""}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/media/7",
                "200 OK",
                r#"{"id":7,"status":"inherit","alt_text":"A cat","source_url":"{base_url}/wp-content/uploads/feat.gif"}"#.to_string(),
            ),
            ("/wp-content/uploads/", "200 OK", "GIF89a-image".to_string()),
        ])
        .await;
        with_credentials(handler_for_local_server(base))
    }

    fn target_routes(existing: &str) -> Vec<(&'static str, String)> {
        vec![
            ("/wp-json/wp/v2/posts?", existing.to_string()),
            ("/wp-json/wp/v2/posts", post_response_json("hello-world")),
            ("/wp-json/wp/v2/categories", "[]".to_string()),
            (
                "/wp-json/wp/v2/taxonomies",
                r#"{"category":{"rest_base":"categories"},"post_tag":{"rest_base":"tags"}}"#
                    .to_string(),
            ),
            (
                "/wp-json/wp/v2/tags",
                r#"[{"id":9,"name":"Rust","slug":"rust","description":""}]"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/media",
                r#"{"id":50,"status":"inherit","source_url":"https://target.example/uploads/new.gif"}"#.to_string(),
            ),
        ]
    }

    fn options() -> CopyOptions {
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({ "post_id": 5 })).unwrap();
        CopyOptions::from_arguments(&args).unwrap()
    }

    #[tokio::test]
    async fn test_copy_post_to_another_site() {
        let source = source_site().await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let report = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap();
        let text = report.lines.join("\n");
        assert_eq!(report.new_post_id, Some(7));
        assert!(
            text.starts_with(
                "Copied post 5 from 'staging' to 'production' as post 7 (status: draft)"
            ),
            "{text}"
        );
        assert!(text.contains("does not have these categories (pass create_missing_terms: true to create them): News"), "{text}");
        assert!(
            text.contains("Images not stored on the source site were kept as they are: 1"),
            "{text}"
        );
        assert!(
            text.contains("Images uploaded again to the target site: 1"),
            "{text}"
        );
        assert!(
            text.contains("Featured image: uploaded again as media 50"),
            "{text}"
        );

        let requests = captured.lock().await;
        let (_, body) = requests
            .iter()
            .find(|(request, _)| request == "POST /wp-json/wp/v2/posts")
            .expect("the post should be created");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["status"], "draft");
        assert_eq!(body["title"], "Hello");
        assert_eq!(body["slug"], "hello-world");
        assert_eq!(body["excerpt"], "Short");
        assert_eq!(body["tags"], serde_json::json!([9]));
        assert_eq!(body["featured_media"], 50);
        let content = body["content"].as_str().unwrap();
        assert!(
            content.contains(r#"<!-- wp:image {"id":50} -->"#),
            "{content}"
        );
        assert!(
            content.contains(r#"src="https://target.example/uploads/new.gif" class="wp-image-50""#),
            "{content}"
        );
        assert!(content.contains("https://cdn.example/dog.gif"), "{content}");
        // アイキャッチ画像の代替テキストも写す
        assert!(
            requests
                .iter()
                .any(|(request, body)| request == "PUT /wp-json/wp/v2/media/50"
                    && body.contains("A cat")),
            "{requests:?}"
        );
        // 無いカテゴリーは作らない
        assert!(!requests
            .iter()
            .any(|(request, _)| request.starts_with("POST /wp-json/wp/v2/categories")));
    }

    #[tokio::test]
    async fn test_copy_is_refused_when_the_slug_exists() {
        let source = source_site().await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes(
            r#"[{"id":77,"status":"publish","link":"https://target.example/hello-world/"}]"#,
        ))
        .await;
        let target = with_credentials(handler_for_local_server(target_base));

        let error = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "'production' already has a post with the slug 'hello-world': ID 77 (publish)"
            ),
            "{error}"
        );
        assert!(error.contains("allow_duplicate: true"), "{error}");
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("POST")),
            "{requests:?}"
        );
    }

    #[test]
    fn test_options_defaults_and_validation() {
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({ "post_id": 5 })).unwrap();
        let options = CopyOptions::from_arguments(&args).unwrap();
        assert_eq!(options.status, "draft");
        assert_eq!(options.post_type, "post");
        assert!(!options.create_missing_terms);
        assert!(options.rehost_images);
        assert!(!options.allow_duplicate);

        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({ "post_id": 5, "status": "future" }))
                .unwrap();
        assert!(CopyOptions::from_arguments(&args).is_err());
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({ "post_id": 0 })).unwrap();
        assert!(CopyOptions::from_arguments(&args).is_err());
    }
}
