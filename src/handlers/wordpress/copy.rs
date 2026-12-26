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

/// 上げ直したメディア（写す元のURL → 写す先のID・URL）。URLは、応答に
/// 無ければ`None`（本文は書き換えず、アイキャッチにはIDを使う。PR #900の
/// レビュー）
type Rehosted = HashMap<String, (u64, Option<String>)>;

/// この呼び出しで、写す先に作ったもの。途中で失敗したとき、エラーに添えて
/// 知らせる（PR #900のレビュー）
#[derive(Debug, Default)]
struct Created {
    /// 作ったカテゴリー・タグ（種類と名前とID）
    terms: Vec<String>,
    /// 作ったかもしれないが、IDが返らず確かめられないカテゴリー・タグ
    unconfirmed_terms: Vec<String>,
    /// 上げたメディアのID
    media: Vec<u64>,
    /// 送ったが、上がったかどうかが分からない画像のURL（#910）
    unconfirmed_media: Vec<String>,
}

impl Created {
    /// 失敗のエラーに、作ったものと、確かめ方を添える
    fn error(&self, error: McpError, to_name: &str, options: &CopyOptions) -> McpError {
        if self.terms.is_empty()
            && self.unconfirmed_terms.is_empty()
            && self.media.is_empty()
            && self.unconfirmed_media.is_empty()
        {
            return error;
        }
        // 応答の値は監査ログに残らないので、作ったものはその前に書く（PR #946の
        // レビュー）
        let mut text = error.to_string();
        let response = crate::mcp::error::response_note_at(&text)
            .map(|at| text.split_off(at))
            .unwrap_or_default();
        if !self.terms.is_empty() {
            text.push_str(&format!(
                ". Categories and tags created on '{to_name}' for this copy were kept: {}",
                self.terms.join(", ")
            ));
        }
        if !self.unconfirmed_terms.is_empty() {
            text.push_str(&format!(
                ". '{to_name}' answered without an ID for {}, so they may have been created: check with get_terms on '{to_name}'",
                self.unconfirmed_terms.join(", ")
            ));
        }
        if !self.media.is_empty() {
            text.push_str(&format!(
                ". Media uploaded to '{to_name}' for this copy were kept: IDs {}. Before deleting any of them with delete_item (type 'media' and id; a caller allowed only the previous tool can use delete_media with media_id in this version), {}",
                join_ids(&self.media),
                check_for_copy(to_name, options)
            ));
        }
        if !self.unconfirmed_media.is_empty() {
            text.push_str(&format!(
                ". {} image(s) may also have been uploaded to '{to_name}' without a confirmed ID: check with get_media on '{to_name}'",
                self.unconfirmed_media.len()
            ));
        }
        text.push_str(&response);
        McpError::ExternalApi(text)
    }
}

/// 上げる前に待機をやめた場合には、残存メディアの確認を案内しない
fn stopped_rehosting(created: &Created, url: &str) -> String {
    if created.unconfirmed_media.iter().any(|sent| sent == url) {
        format!(
            "{STOPPED_WAITING}; the target site may have the uploaded file: check it with get_media on the target site"
        )
    } else {
        STOPPED_WAITING.to_string()
    }
}

/// 写す先に記事ができたかの確かめ方。既定の写しは下書きで、`get_posts`は
/// `status`が無ければ公開済みだけを返すので、写したときの`post_type`・
/// `status`を添える（PR #900のレビュー）
fn check_for_copy(to_name: &str, options: &CopyOptions) -> String {
    format!(
        "check whether the {kind} was created on '{to_name}' and which media it uses: get_posts with site '{to_name}', post_type '{kind}' and status '{status}', then get_post on a match",
        kind = options.post_type,
        status = options.status
    )
}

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
        self.audit_tool_call(tool_name, target_id, None, result, started)
            .await;
    }

    /// サイトのURL（同じサイトを別の名前で登録していないかを確かめる）
    pub(crate) fn site_url(&self) -> &str {
        &self.base_url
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
        // パスワードで保護した記事は写さない。パスワードは写せないので、
        // 写しは誰でも読めてしまう。編集の文脈で読めなければ、本文も空になる
        // （#909）
        // 本文の無い投稿タイプでも、抜粋で保護が分かる。本文も抜粋も無い
        // 投稿タイプは、編集の文脈で返る`password`で見る。それも無ければ
        // （編集の文脈で読めなければ）、保護されているかが分からないので
        // 写さない（PR #911のレビュー）
        let password = post.extra.get("password").and_then(|p| p.as_str());
        let protected = [&post.content, &post.excerpt]
            .iter()
            .any(|part| part.as_ref().is_some_and(|c| c.protected))
            || password.is_some_and(|p| !p.is_empty());
        if post.content.is_none() && post.excerpt.is_none() && password.is_none() {
            return Err(McpError::InvalidParams(format!(
                "{} {} on '{from_name}' was not copied: it has no content or excerpt, and whether it is password-protected could not be checked (that needs reading it with edit rights on '{from_name}')",
                options.post_type, options.post_id
            )));
        }
        if protected {
            return Err(McpError::InvalidParams(format!(
                "{} {} on '{from_name}' is password-protected, so it was not copied: the password cannot be copied, and the copy would be readable without it. Remove the password on '{from_name}' first if the copy may be read by anyone",
                options.post_type, options.post_id
            )));
        }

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

        let mut created = Created::default();
        // カテゴリー・タグは名前で合わせる（`post`だけ）
        let (categories, tags) = if options.post_type == "post" {
            let categories = self
                .copy_terms(
                    target,
                    TermKind::Categories,
                    post.categories.as_deref().unwrap_or(&[]),
                    to_name,
                    options,
                    &mut report,
                    &mut created,
                )
                .await
                .map_err(|e| created.error(e, to_name, options))?;
            let tags = self
                .copy_terms(
                    target,
                    TermKind::Tags,
                    post.tags.as_deref().unwrap_or(&[]),
                    to_name,
                    options,
                    &mut report,
                    &mut created,
                )
                .await
                .map_err(|e| created.error(e, to_name, options))?;
            (categories, tags)
        } else {
            (None, None)
        };

        let mut rehosted = Rehosted::new();
        if options.rehost_images {
            content = self
                .rehost_content_images(target, &content, &mut rehosted, &mut created, &mut report)
                .await;
        }

        let featured_media_id = match post.featured_media.filter(|id| *id > 0) {
            Some(id) => {
                self.copy_featured_image(target, id, &mut rehosted, &mut created, &mut report)
                    .await
            }
            None => None,
        };

        let post_created = target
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
            .map_err(|e| created.error(e, to_name, options))?;

        // IDの無い応答は、作られたかどうかが分からない（PR #900のレビュー）
        let Some(new_id) = post_created.id.filter(|id| *id > 0) else {
            return Err(created.error(
                McpError::ExternalApi(format!(
                    "'{to_name}' answered without the ID of the new {}, so mcp-rs cannot tell whether it was created. Before copying again, {}",
                    options.post_type,
                    check_for_copy(to_name, options)
                )),
                to_name,
                options,
            ));
        };
        report.new_post_id = Some(new_id);
        let mut head = format!(
            "Copied {} {} from '{from_name}' to '{to_name}' as {} {} (status: {})",
            options.post_type, options.post_id, options.post_type, new_id, post_created.status
        );
        if let Some(link) = &post_created.link {
            head.push_str(&format!(": {link}"));
        }
        report.lines.insert(0, head);
        report.lines.extend(notes);
        Ok(report)
    }

    /// `endpoint`（`posts`等）で、スラッグが`slug`の記事を探す。ゴミ箱以外の
    /// どの状態でも探す。プラグインが足した状態も、WordPressが一覧に出す
    /// ものなら探す（#910）
    async fn find_post_by_slug(
        &self,
        endpoint: &str,
        slug: &str,
    ) -> Result<Option<String>, McpError> {
        let mut statuses: Vec<String> = ["publish", "future", "draft", "pending", "private"]
            .map(str::to_string)
            .to_vec();
        let listed = self.post_statuses_except_trash().await.unwrap_or_default();
        for status in listed.split(',').filter(|status| !status.is_empty()) {
            if !statuses.iter().any(|known| known == status) {
                statuses.push(status.to_string());
            }
        }
        let mut url = url::Url::parse(&format!("{}/wp-json/wp/v2/{}", self.base_url, endpoint))
            .map_err(|e| McpError::Other(format!("invalid site URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("slug", slug)
            .append_pair("status", &statuses.join(","))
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

    /// カテゴリーかタグを、名前で合わせる。写す先に無いものは、
    /// `create_missing_terms`のときだけ作る。作ったものは、1つ作るたびに
    /// `created`に入れる（後で失敗したとき、エラーに添えるため）
    #[allow(clippy::too_many_arguments)]
    async fn copy_terms(
        &self,
        target: &WordPressHandler,
        kind: TermKind,
        ids: &[u64],
        to_name: &str,
        options: &CopyOptions,
        report: &mut CopyReport,
        created: &mut Created,
    ) -> Result<Option<Vec<u64>>, McpError> {
        if ids.is_empty() {
            return Ok(None);
        }
        let source = self.term_names_and_ids(kind).await?;
        let names: Vec<String> = source
            .iter()
            .filter(|(_, id)| ids.contains(id))
            .map(|(name, _)| name.clone())
            .collect();
        // 写す元で名前の分からないIDは、黙って落とさず結果に書く（#909）
        let mut unknown: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| !source.iter().any(|(_, s)| s == id))
            .collect();
        unknown.sort_unstable();
        unknown.dedup();
        if !unknown.is_empty() {
            report.lines.push(format!(
                "Not set, because these {} IDs were not found on the source site, so their names are unknown: {}",
                kind.singular(),
                join_ids(&unknown)
            ));
        }
        let existing = target.term_names_and_ids(kind).await?;
        let mut matched = Vec::new();
        let mut missing = Vec::new();
        let mut made = Vec::new();
        let mut unassigned = Vec::new();
        for name in names {
            if let Some(id) = find_term(&existing, &name) {
                matched.push(id);
            } else if options.create_missing_terms {
                let id = match kind {
                    TermKind::Categories => {
                        target.create_category(&name, None, None, None).await?.id
                    }
                    TermKind::Tags => target.create_tag(&name, None, None).await?.id,
                };
                // IDが無ければ、作られたかもしれないが、記事には付けられない
                match id.filter(|id| *id > 0) {
                    Some(id) => {
                        created
                            .terms
                            .push(format!("{} '{name}' (ID {id})", kind.singular()));
                        matched.push(id);
                        made.push(name);
                    }
                    None => {
                        created
                            .unconfirmed_terms
                            .push(format!("{} '{name}'", kind.singular()));
                        unassigned.push(name);
                    }
                }
            } else {
                missing.push(name);
            }
        }
        let label = kind.plural();
        if !made.is_empty() {
            report.lines.push(format!(
                "Created {label} on '{to_name}': {}",
                made.join(", ")
            ));
        }
        if !unassigned.is_empty() {
            report.lines.push(format!(
                "These {label} were sent to '{to_name}', but it did not answer with their IDs, so they were not set on the copy. Check them on '{to_name}' (get_terms) and set them with update_post: {}",
                unassigned.join(", ")
            ));
        }
        if !missing.is_empty() {
            report.lines.push(format!(
                "Not set, because '{to_name}' does not have these {label} (pass create_missing_terms: true to create them): {}",
                missing.join(", ")
            ));
        }
        // 合うものが無ければ送らない（WordPressの既定のまま）
        Ok(Some(matched).filter(|ids| !ids.is_empty()))
    }

    /// カテゴリーかタグの、名前とID
    async fn term_names_and_ids(&self, kind: TermKind) -> Result<Vec<(String, u64)>, McpError> {
        Ok(match kind {
            TermKind::Categories => self
                .get_categories()
                .await?
                .into_iter()
                .filter_map(|c| c.id.map(|id| (c.name, id)))
                .collect(),
            TermKind::Tags => self
                .get_tags()
                .await?
                .into_iter()
                .filter_map(|t| t.id.map(|id| (t.name, id)))
                .collect(),
        })
    }

    /// 本文の画像のうち、このサイトにあるものを`target`に上げ直し、URLと
    /// メディアのIDを書き換えた本文を返す。上げ直せなかった画像は、元のURLの
    /// まま残し、結果に書く
    async fn rehost_content_images(
        &self,
        target: &WordPressHandler,
        content: &str,
        rehosted: &mut Rehosted,
        created: &mut Created,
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
        // 要求の期限が近く、上げ直さなかった画像（#916）。記事を作る時間を残す
        let mut not_tried = 0;
        for (index, url) in urls.iter().enumerate() {
            if index >= MAX_COPIED_IMAGES {
                skipped += 1;
                continue;
            }
            if crate::mcp::deadline_is_near() {
                not_tried += 1;
                continue;
            }
            let Ok(result) =
                crate::mcp::until_deadline_is_near(self.rehost_one(target, url, rehosted, created))
                    .await
            else {
                let note = stopped_rehosting(created, url);
                failed.push(format!("{url} ({note})"));
                continue;
            };
            match result {
                Ok(id) if rehosted.get(*url).is_some_and(|(_, u)| u.is_none()) => failed.push(
                    format!("{url} (the target site answered without the file URL of media {id})"),
                ),
                Ok(_) => {}
                Err(e) => failed.push(format!("{url} ({e})")),
            }
        }
        let uploaded = rehosted.values().filter(|(_, u)| u.is_some()).count();
        if uploaded > 0 {
            report.lines.push(format!(
                "Images uploaded again to the target site: {uploaded}"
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
        if not_tried > 0 {
            report.lines.push(format!(
                "{STOPPED_BEFORE_LIMIT} Images not uploaded again (they kept the source URL): {not_tried}"
            ));
        }

        // メディアのID（`wp-image-N`・ブロックの`"id":N`）も、新しいIDにする。
        // 同じIDの画像（大きさ違い等）が、すべて同じ新しいメディアになったとき
        // だけ（上げ直せなかったものが残れば、IDも元のまま。PR #900のレビュー）
        let mut by_id: HashMap<u64, Vec<Option<u64>>> = HashMap::new();
        for image in &ours {
            if let Some(old) = image.media_id {
                by_id.entry(old).or_default().push(
                    rehosted
                        .get(&image.url)
                        .and_then(|(new, url)| url.as_ref().map(|_| *new)),
                );
            }
        }
        let ids: HashMap<u64, u64> = by_id
            .into_iter()
            .filter_map(|(old, news)| {
                let first = (*news.first()?)?;
                news.iter()
                    .all(|n| *n == Some(first))
                    .then_some((old, first))
            })
            .collect();
        let urls: HashMap<String, String> = rehosted
            .iter()
            .filter_map(|(old, (_, new))| Some((old.clone(), new.clone()?)))
            .collect();
        rewrite_images(content, &urls, &ids)
    }

    async fn copy_featured_image(
        &self,
        target: &WordPressHandler,
        media_id: u64,
        rehosted: &mut Rehosted,
        created: &mut Created,
        report: &mut CopyReport,
    ) -> Option<u64> {
        // 要求の期限が近ければ写さない。記事を作る時間を残す（#916）
        if crate::mcp::deadline_is_near() {
            report.lines.push(format!(
                "The featured image was not copied: {STOPPED_BEFORE_LIMIT}"
            ));
            return None;
        }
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
        let Ok(result) =
            crate::mcp::until_deadline_is_near(self.rehost_one(target, &url, rehosted, created))
                .await
        else {
            let note = stopped_rehosting(created, &url);
            report
                .lines
                .push(format!("The featured image was not copied: {note}"));
            return None;
        };
        match result {
            Ok(new_id) => {
                // 本文の画像として上げ直したものを使うときも、代替テキストを写す
                // （本文の画像の上げ直しでは、送らない。PR #900のレビュー）
                if let Some(alt) = media.alt_text.clone().filter(|a| !a.is_empty()) {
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
        created: &mut Created,
    ) -> Result<u64, McpError> {
        if let Some((id, _)) = rehosted.get(url) {
            return Ok(*id);
        }
        // 前に送って、上がったか分からないものは、もう1度送らない（#910）
        if created.unconfirmed_media.iter().any(|sent| sent == url) {
            return Err(McpError::ExternalApi(
                "it was already sent once in this copy, and may have been uploaded; it was not sent again".to_string(),
            ));
        }
        let (bytes, filename, mime_type) = self.download_site_file(url).await?;
        // 応答を待っている間に打ち切られても、記事作成のエラーに添える
        created.unconfirmed_media.push(url.to_string());
        let media = match target.upload_media(&bytes, &filename, mime_type).await {
            Ok(media) => media,
            Err(error) => {
                if !outcome_unknown(&error) {
                    created.unconfirmed_media.pop();
                }
                return Err(error);
            }
        };
        // IDが無ければ、上げ直せたとしない（PR #900のレビュー）。URLが無ければ
        // IDだけを覚え、本文は書き換えない（アイキャッチには、そのIDを使う）
        let Some(id) = media.id.filter(|id| *id > 0) else {
            return Err(McpError::ExternalApi(
                "the target site answered without the media ID; it may have been uploaded"
                    .to_string(),
            ));
        };
        created.unconfirmed_media.pop();
        created.media.push(id);
        let new_url = media.source_url.filter(|u| !u.is_empty());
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
    // 引用符の中の`>`では、タグを終えない（PR #900のレビュー）
    let img = IMG.get_or_init(|| Regex::new(r#"(?is)<img\b(?:[^>"']|"[^"]*"|'[^']*')*>"#).unwrap());
    let src =
        SRC.get_or_init(|| Regex::new(r#"(?is)\ssrc\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    let id = ID.get_or_init(|| Regex::new(r"\bwp-image-(\d+)\b").unwrap());
    img.find_iter(content)
        .filter_map(|tag| {
            let tag = tag.as_str();
            let captures = src.captures(tag)?;
            let url = captures
                .get(1)
                .or_else(|| captures.get(2))?
                .as_str()
                .replace("&amp;", "&");
            if url.is_empty() {
                return None;
            }
            let media_id = id
                .captures(tag)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse().ok());
            Some(ContentImage { url, media_id })
        })
        .collect()
}

/// HTMLの属性値に入れる文字列をエスケープする
fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 本文の画像のURLとメディアのIDを書き換える。URLは、`src`・`href`の値が
/// 上げ直したURLと同じものだけを、1回で書き換える（一部が同じURL・書き換えた
/// 後の値は、書き換えない。PR #900のレビュー）。IDは、`wp-image-N`と、
/// `<!-- wp:image {...} -->`の`"id":N`だけを書き換える
pub(super) fn rewrite_images(
    content: &str,
    urls: &HashMap<String, String>,
    ids: &HashMap<u64, u64>,
) -> String {
    static ATTRIBUTE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let attribute = ATTRIBUTE.get_or_init(|| {
        Regex::new(r#"(?is)(\s(?:src|href)\s*=\s*)(?:"([^"]*)"|'([^']*)')"#).unwrap()
    });
    let text = attribute.replace_all(content, |c: &regex::Captures| {
        let (value, quote) = match (c.get(2), c.get(3)) {
            (Some(v), _) => (v.as_str(), '"'),
            (None, Some(v)) => (v.as_str(), '\''),
            _ => return c[0].to_string(),
        };
        match urls.get(&value.replace("&amp;", "&")) {
            // 属性値として、引用符もエスケープする（PR #900のレビュー）
            Some(new) => format!("{}{quote}{}{quote}", &c[1], escape_attribute(new)),
            None => c[0].to_string(),
        }
    });
    let text = text.into_owned();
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

/// カテゴリーかタグか
#[derive(Debug, Clone, Copy)]
enum TermKind {
    Categories,
    Tags,
}

impl TermKind {
    fn plural(self) -> &'static str {
        match self {
            Self::Categories => "categories",
            Self::Tags => "tags",
        }
    }

    fn singular(self) -> &'static str {
        match self {
            Self::Categories => "category",
            Self::Tags => "tag",
        }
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
    const SOURCE_CONTENT: &str = "<!-- wp:image {\"id\":12} -->\n<figure><img src=\"{base_url}/wp-content/uploads/cat.gif\" class=\"wp-image-12\"/></figure>\n<!-- /wp:image -->\n<p><img src=\"https://cdn.example/dog.gif\"></p>";

    async fn source_site() -> WordPressHandler {
        source_site_with(SOURCE_CONTENT).await
    }

    async fn source_site_with(raw_content: &str) -> WordPressHandler {
        let post = serde_json::json!({
            "id": 5,
            "slug": "hello-world",
            "status": "publish",
            "type": "post",
            "title": { "rendered": "Hello", "raw": "Hello" },
            "content": {
                "rendered": "<p>rendered</p>",
                "raw": raw_content
            },
            "excerpt": { "rendered": "<p>e</p>", "raw": "Short" },
            "categories": [3],
            "tags": [4],
            "featured_media": 7
        });
        source_site_from(post).await
    }

    async fn source_site_from(post: serde_json::Value) -> WordPressHandler {
        let base = spawn_routing_server(vec![
            ("/wp-json/wp/v2/posts/5", "200 OK", post.to_string()),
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

    /// 要求の期限が近ければ、画像を上げ直さずに記事を作る（#916）
    #[tokio::test]
    async fn test_copy_near_the_deadline_keeps_the_source_images() {
        let source = source_site().await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let report = crate::mcp::with_call_deadline(
            Duration::ZERO,
            source.copy_post_to(&target, "staging", "production", &options()),
        )
        .await
        .unwrap();
        let text = report.lines.join("\n");
        assert_eq!(report.new_post_id, Some(7), "{text}");
        assert!(
            text.contains(&format!(
                "{STOPPED_BEFORE_LIMIT} Images not uploaded again (they kept the source URL): 1"
            )),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "The featured image was not copied: {STOPPED_BEFORE_LIMIT}"
            )),
            "{text}"
        );
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("POST /wp-json/wp/v2/media")),
            "{requests:?}"
        );
        let (_, body) = requests
            .iter()
            .find(|(request, _)| request == "POST /wp-json/wp/v2/posts")
            .expect("the post should be created");
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert!(
            body.get("featured_media").is_none_or(|m| m.is_null()),
            "{body}"
        );
    }

    /// プラグインが足した状態の記事も、写しがあるかの確かめで探す（#910）
    #[tokio::test]
    async fn test_slug_check_includes_custom_statuses() {
        let (base, captured) = spawn_routing_capturing_server(vec![
            (
                "/wp-json/wp/v2/statuses",
                r#"{"publish":{},"draft":{},"trash":{},"archived":{}}"#.to_string(),
            ),
            ("/wp-json/wp/v2/posts", "[]".to_string()),
        ])
        .await;
        let target = with_credentials(handler_for_local_server(base));
        assert_eq!(target.find_post_by_slug("posts", "a").await.unwrap(), None);
        let requests = captured.lock().await;
        let (request, _) = requests.last().unwrap();
        assert!(
            request.contains("status=publish%2Cfuture%2Cdraft%2Cpending%2Cprivate%2Carchived"),
            "{request}"
        );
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

    /// 同じメディアの画像（大きさ違い）の片方を上げ直せなければ、IDは
    /// 元のまま。上げ直せた画像のURLだけを書き換える（PR #900のレビュー）
    #[tokio::test]
    async fn test_media_id_is_kept_when_some_of_its_images_were_not_uploaded() {
        let source = source_site_with(
            "<!-- wp:image {\"id\":12} -->\n<figure><img src=\"{base_url}/wp-content/uploads/cat.gif\" class=\"wp-image-12\"/></figure>\n<!-- /wp:image -->\n<!-- wp:image {\"id\":12} -->\n<figure><img src=\"{base_url}/missing/cat-300x200.gif\" class=\"wp-image-12\"/></figure>\n<!-- /wp:image -->",
        )
        .await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let report = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap();
        let text = report.lines.join("\n");
        assert!(
            text.contains("Images that could not be uploaded again kept the source URL"),
            "{text}"
        );
        let requests = captured.lock().await;
        let (_, body) = requests
            .iter()
            .find(|(request, _)| request == "POST /wp-json/wp/v2/posts")
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        let content = body["content"].as_str().unwrap();
        assert!(!content.contains("wp-image-50"), "{content}");
        assert_eq!(content.matches("wp-image-12").count(), 2, "{content}");
        assert!(
            content.contains(r#"src="https://target.example/uploads/new.gif""#),
            "{content}"
        );
        assert!(content.contains("/missing/cat-300x200.gif"), "{content}");
    }

    /// パスワードで保護した記事は、写す先に何も作らずに断る（#909）
    #[tokio::test]
    async fn test_password_protected_post_is_not_copied() {
        let source = source_site_from(serde_json::json!({
            "id": 5,
            "slug": "secret",
            "status": "publish",
            "type": "post",
            "title": { "rendered": "Secret", "raw": "Secret" },
            "content": { "rendered": "", "protected": true },
            "featured_media": 7
        }))
        .await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let error = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("post 5 on 'staging' is password-protected, so it was not copied"),
            "{error}"
        );
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("POST")),
            "{requests:?}"
        );
    }

    /// 本文の無い投稿タイプでも、抜粋が保護されていれば写さない（PR #911の
    /// レビュー）
    #[tokio::test]
    async fn test_post_with_protected_excerpt_is_not_copied() {
        let source = source_site_from(serde_json::json!({
            "id": 5,
            "slug": "secret",
            "status": "publish",
            "type": "post",
            "title": { "rendered": "Secret", "raw": "Secret" },
            "excerpt": { "rendered": "", "protected": true }
        }))
        .await;
        let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let error = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("is password-protected"), "{error}");
        let requests = captured.lock().await;
        assert!(
            !requests
                .iter()
                .any(|(request, _)| request.starts_with("POST")),
            "{requests:?}"
        );
    }

    /// 本文も抜粋も無い投稿タイプは、`password`で保護を見る。`password`も
    /// 無ければ、分からないので写さない（PR #911のレビュー）
    #[tokio::test]
    async fn test_post_without_content_or_excerpt_needs_password_field() {
        for post in [
            serde_json::json!({ "id": 5, "slug": "s", "status": "publish", "type": "post",
                "title": { "rendered": "S", "raw": "S" }, "password": "pw" }),
            serde_json::json!({ "id": 5, "slug": "s", "status": "publish", "type": "post",
                "title": { "rendered": "S", "raw": "S" } }),
        ] {
            let source = source_site_from(post.clone()).await;
            let (target_base, captured) = spawn_routing_capturing_server(target_routes("[]")).await;
            let target = with_credentials(handler_for_local_server(target_base));
            let error = source
                .copy_post_to(&target, "staging", "production", &options())
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("is password-protected")
                    || error.contains("whether it is password-protected could not be checked"),
                "{post}: {error}"
            );
            assert!(
                !captured
                    .lock()
                    .await
                    .iter()
                    .any(|(request, _)| request.starts_with("POST")),
                "{post}"
            );
        }
    }

    /// 写す元で見つからないカテゴリー・タグのIDは、結果に書く（#909）
    #[tokio::test]
    async fn test_unknown_source_term_ids_are_reported() {
        let source = source_site_from(serde_json::json!({
            "id": 5,
            "slug": "hello-world",
            "status": "publish",
            "type": "post",
            "title": { "rendered": "Hello", "raw": "Hello" },
            "content": { "rendered": "<p>x</p>", "raw": "<p>x</p>" },
            "categories": [3],
            "tags": [4, 99]
        }))
        .await;
        let (target_base, _) = spawn_routing_capturing_server(target_routes("[]")).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let report = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap();
        let text = report.lines.join("\n");
        assert!(
            text.contains(
                "these tag IDs were not found on the source site, so their names are unknown: 99"
            ),
            "{text}"
        );
        assert!(!text.contains("category IDs"), "{text}");
    }

    /// 写す先の応答に新しい記事のIDが無ければ、成功にしない
    #[tokio::test]
    async fn test_answer_without_the_new_post_id_is_an_error() {
        let source = source_site().await;
        let mut routes = target_routes("[]");
        routes[1].1 = r#"{"status":"draft","title":{"rendered":"Hello"}}"#.to_string();
        let (target_base, _) = spawn_routing_capturing_server(routes).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let error = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("answered without the ID of the new post"),
            "{error}"
        );
        // 上げた画像のIDと、消す前に確かめることを添える
        assert!(
            error.contains("Media uploaded to 'production' for this copy were kept: IDs 50"),
            "{error}"
        );
        assert!(!error.contains("without a confirmed ID"), "{error}");
        // 下書きも見つかるよう、写したときのpost_type・statusを添える
        assert!(
            error.contains("get_posts with site 'production', post_type 'post' and status 'draft'"),
            "{error}"
        );
    }

    /// アップロードの応答を待つのをやめても、記事作成エラーに確認先を添える
    #[tokio::test]
    async fn test_cancelled_upload_is_reported_with_post_error() {
        let source = source_site().await;
        let received = std::sync::Arc::new(tokio::sync::Notify::new());
        let app = axum::Router::new().route(
            "/wp-json/wp/v2/media",
            axum::routing::post({
                let received = received.clone();
                move |_: axum::body::Bytes| {
                    let received = received.clone();
                    async move {
                        received.notify_one();
                        std::future::pending::<axum::http::StatusCode>().await
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = with_credentials(handler_for_local_server(format!(
            "http://{}",
            listener.local_addr().unwrap()
        )));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let url = format!("{}/wp-content/uploads/feat.gif", source.base_url);
        let mut created = Created::default();
        let mut rehosted = Rehosted::new();
        tokio::select! {
            () = received.notified() => {}
            result = source.rehost_one(&target, &url, &mut rehosted, &mut created) => {
                panic!("upload completed before cancellation: {result:?}");
            }
            () = tokio::time::sleep(Duration::from_secs(5)) => panic!("upload did not reach target"),
        }
        server.abort();

        let error = created
            .error(
                McpError::ExternalApi("post failed".into()),
                "production",
                &options(),
            )
            .to_string();
        assert!(error.contains("post failed"), "{error}");
        assert!(
            error.contains("1 image(s) may also have been uploaded to 'production' without a confirmed ID: check with get_media"),
            "{error}"
        );
    }

    /// IDの無い応答の画像は、上がったか分からない。同じ画像をもう1度送らず、
    /// 失敗のエラーに添える（#910）
    #[tokio::test]
    async fn test_upload_without_an_id_is_not_sent_again() {
        let source = source_site_with("<img src=\"{base_url}/wp-content/uploads/feat.gif\">").await;
        let mut routes = target_routes("[]");
        routes[5].1 = r#"{"status":"inherit"}"#.to_string();
        routes[1].1 = r#"{"status":"draft","title":{"rendered":"Hello"}}"#.to_string();
        let (target_base, captured) = spawn_routing_capturing_server(routes).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let error = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("1 image(s) may also have been uploaded to 'production'"),
            "{error}"
        );
        let uploads = captured
            .lock()
            .await
            .iter()
            .filter(|(request, _)| request == "POST /wp-json/wp/v2/media")
            .count();
        assert_eq!(uploads, 1);
    }

    /// 写す先の応答にファイルのURLが無いメディアは、本文は書き換えないが、
    /// アイキャッチにはそのIDを使い、同じファイルを2回上げない（PR #900の
    /// レビュー）
    #[tokio::test]
    async fn test_upload_without_a_url_is_still_used_as_the_featured_image() {
        let source = source_site_with("<img src=\"{base_url}/wp-content/uploads/feat.gif\">").await;
        let mut routes = target_routes("[]");
        routes[5].1 = r#"{"id":50,"status":"inherit"}"#.to_string();
        let (target_base, captured) = spawn_routing_capturing_server(routes).await;
        let target = with_credentials(handler_for_local_server(target_base));

        let report = source
            .copy_post_to(&target, "staging", "production", &options())
            .await
            .unwrap();
        let text = report.lines.join("\n");
        assert!(text.contains("without the file URL of media 50"), "{text}");
        assert!(
            text.contains("Featured image: uploaded again as media 50"),
            "{text}"
        );
        let requests = captured.lock().await;
        let uploads = requests
            .iter()
            .filter(|(request, _)| request == "POST /wp-json/wp/v2/media")
            .count();
        assert_eq!(uploads, 1);
        let (_, body) = requests
            .iter()
            .find(|(request, _)| request == "POST /wp-json/wp/v2/posts")
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["featured_media"], 50);
        let content = body["content"].as_str().unwrap();
        assert!(
            content.contains("/wp-content/uploads/feat.gif"),
            "{content}"
        );
        assert!(!content.contains("target.example"), "{content}");
    }

    /// IDが返らなかったタームは、作ったものと分けて、確かめ方を添える
    #[test]
    fn test_error_separates_unconfirmed_terms() {
        let created = Created {
            terms: vec!["category 'News' (ID 3)".to_string()],
            unconfirmed_media: Vec::new(),
            unconfirmed_terms: vec!["tag 'rust'".to_string()],
            media: Vec::new(),
        };
        let error = created
            .error(
                McpError::ExternalApi("boom".to_string()),
                "production",
                &options(),
            )
            .to_string();
        assert!(
            error.contains("were kept: category 'News' (ID 3)."),
            "{error}"
        );
        assert!(
            error.contains(
                "without an ID for tag 'rust', so they may have been created: check with get_terms"
            ),
            "{error}"
        );
    }

    /// 応答の値を監査ログから除いても、作ったものは残る（PR #946のレビュー）
    #[test]
    fn test_created_items_stay_in_the_audit_text() {
        let created = Created {
            terms: vec!["category 'News' (ID 3)".to_string()],
            media: vec![50],
            ..Default::default()
        };
        let bad_term = serde_json::json!({ "id": "private-value" });
        let parse_error =
            super::super::terms::term_item::<super::super::types::WordPressCategory>(bad_term)
                .unwrap_err();
        let error = created.error(parse_error, "production", &options());
        assert!(error.to_string().contains("private-value"), "{error}");
        let logged = error.audit_text();
        assert!(logged.contains("category 'News' (ID 3)"), "{logged}");
        assert!(logged.contains("IDs 50"), "{logged}");
        assert!(!logged.contains("private-value"), "{logged}");
    }

    #[test]
    fn test_rewritten_url_is_escaped_for_the_attribute() {
        let urls = HashMap::from([(
            "https://a.example/cat.jpg".to_string(),
            "https://b.example/O'Neil&cat.jpg".to_string(),
        )]);
        let rewritten = rewrite_images(
            "<img src='https://a.example/cat.jpg'>",
            &urls,
            &HashMap::new(),
        );
        assert_eq!(
            rewritten,
            "<img src='https://b.example/O&#39;Neil&amp;cat.jpg'>"
        );
    }

    #[test]
    fn test_img_tag_with_a_quoted_greater_than_sign() {
        let images = content_images(r#"<img alt="A > B" src="https://a.example/cat.jpg">"#);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].url, "https://a.example/cat.jpg");
    }

    #[test]
    fn test_rewrite_images_changes_only_exact_attribute_values() {
        let content = r#"<img src="https://a.example/cat.jpg"><img src="https://a.example/cat.jpg?size=large"><p>https://a.example/cat.jpg</p><a href='https://a.example/cat.jpg'>x</a>"#;
        let urls = HashMap::from([(
            "https://a.example/cat.jpg".to_string(),
            "https://b.example/cat.jpg".to_string(),
        )]);
        let rewritten = rewrite_images(content, &urls, &HashMap::new());
        assert_eq!(
            rewritten,
            r#"<img src="https://b.example/cat.jpg"><img src="https://a.example/cat.jpg?size=large"><p>https://a.example/cat.jpg</p><a href='https://b.example/cat.jpg'>x</a>"#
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
