//! 投稿・固定ページ・カスタム投稿タイプのツール

use super::*;

/// `get_post`が本文をどの形で返すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PostContentFormat {
    /// 編集用の原文（取得できなければ表示用HTMLに切り替える）
    Raw,
    /// WordPressが整形した表示用HTML
    Rendered,
    /// 表示用HTMLからタグを除いたプレーンテキスト
    Text,
}

impl PostContentFormat {
    /// ツール引数の`format`を解釈する。省略・`null`は既定の`raw`とし、
    /// 文字列以外の値や未知の文字列はエラーにする。
    pub(super) fn parse(value: Option<&serde_json::Value>) -> Result<Self, McpError> {
        match value {
            None | Some(serde_json::Value::Null) => Ok(Self::Raw),
            Some(serde_json::Value::String(s)) if s == "raw" => Ok(Self::Raw),
            Some(serde_json::Value::String(s)) if s == "rendered" => Ok(Self::Rendered),
            Some(serde_json::Value::String(s)) if s == "text" => Ok(Self::Text),
            Some(other) => Err(McpError::InvalidParams(format!(
                "Invalid format {}: expected 'raw', 'rendered' or 'text'",
                truncate_chars_with_ellipsis(&other.to_string(), 100)
            ))),
        }
    }
}

/// タイトルや本文を指定の形で、切り詰めずに返す。原文を要求したが取得
/// できなかった場合は表示用HTMLを返す（その判定は`post_format_label`）。
pub(super) fn post_content_for_display(
    content: &WordPressContent,
    format: PostContentFormat,
) -> String {
    match format {
        PostContentFormat::Raw => content
            .raw
            .clone()
            .unwrap_or_else(|| content.rendered.clone()),
        PostContentFormat::Rendered => content.rendered.clone(),
        PostContentFormat::Text => html_to_plain_text(&content.rendered),
    }
}

/// `get_post`の出力で、タイトル・本文を実際にどの形で返したかを示す
/// ラベル。原文を要求したが取得できなかった場合はその旨を含める
/// （タイトルと本文は同じ応答から取るため、どちらかだけが原文になる
/// ことはない）。
pub(super) fn post_format_label(post: &WordPressPost, format: PostContentFormat) -> &'static str {
    // 本文のない投稿タイプ（#684）ではタイトルで見る
    let has_raw = post
        .content
        .as_ref()
        .map_or(post.title.raw.is_some(), |content| content.raw.is_some());
    match format {
        PostContentFormat::Raw if has_raw => "raw",
        PostContentFormat::Raw => {
            "rendered HTML (raw source unavailable: it requires credentials with edit permission)"
        }
        PostContentFormat::Rendered => "rendered HTML",
        PostContentFormat::Text => "plain text",
    }
}

/// 閲覧パスワード付きの投稿を表示用コンテキストで取得すると、WordPressは
/// 本文を空にして返す。空の本文を見たエージェントが投稿を上書きして
/// しまわないよう、その場合に添える注意書き。
pub(super) fn protected_content_note(post: &WordPressPost) -> Option<&'static str> {
    let content = post.content.as_ref()?;
    (content.protected && content.raw.is_none()).then_some(
        "This post is password-protected, so its content is hidden. Do not treat the content as empty or overwrite it.",
    )
}

/// 本文のない投稿タイプ（`editor`に対応していないカスタム投稿タイプ）の
/// 投稿に添える注意書き（#684）。空の本文と取り違えて書き込まないように
pub(super) const NO_CONTENT_FIELD_NOTE: &str =
    "This post type has no content field, so there is no content to show or update.";

/// 投稿のアイキャッチ画像（`featured_media`）を`get_post`の表示用に
/// まとめる。WordPressは未設定を`0`で返すため、`0`と欠落はどちらも
/// 未設定として扱う。画像のURLが取れなかった場合（メディアの取得に
/// 失敗した等）はIDだけを表示する。
pub(super) fn featured_media_label(media_id: Option<u64>, source_url: Option<&str>) -> String {
    match (media_id, source_url) {
        (None | Some(0), _) => "none".to_string(),
        (Some(id), Some(url)) if !url.is_empty() => format!("{} ({})", id, url),
        (Some(id), _) => id.to_string(),
    }
}

/// 投稿を確かめるURLの行（#836）。公開した投稿は`link`。まだ公開して
/// いない投稿（下書き・予約・レビュー待ち・非公開）は、WordPressの
/// プレビューと同じく`preview=true`を足す。ログインしないと見られないので、
/// そう添える（ログインせずに見られるURLは、Public Post Preview等の
/// プラグインが、サーバーで鍵を作るので、mcp-rsでは作れない）
pub(super) fn post_view_label(post: &WordPressPost) -> Option<String> {
    let link = post.link.as_deref().filter(|link| !link.is_empty())?;
    if post.status == "publish" {
        return Some(format!("Link: {link}"));
    }
    let separator = if link.contains('?') { '&' } else { '?' };
    Some(format!(
        "Preview: {link}{separator}preview=true (open it in a browser signed in to WordPress; it cannot be seen without signing in, and the URL changes when the post is published)"
    ))
}

/// `get_post`・`update_post`に出す公開日時。予約済みなら、そう添える
/// （#625）。WordPressの`date`は、サイトのタイムゾーンの時刻
pub(super) fn post_date_label(post: &WordPressPost) -> String {
    match (post.date.as_deref(), post.status.as_str()) {
        (Some(date), "future") => format!("{} (site time, scheduled)", date),
        (Some(date), _) => format!("{} (site time)", date),
        (None, _) => "N/A".to_string(),
    }
}

/// 作成する投稿の`status`を検証する。投稿作成系のツールはすべて
/// `create_advanced_post`を経由するため、そこで1度だけ呼ぶ（ツールごとに
/// 検証すると、ツールによって検証の有無がずれる）。
///
/// `future`（予約投稿）を日付なしで送ると、WordPressは即座に公開して
/// しまうため、日付が無い（空文字を含む）場合は拒否する。過去の日付の
/// 判定はサイトのタイムゾーンに依存するため行わない。
///
/// それ以外の値は許可リストで絞らずWordPressに任せる。プラグインが独自の
/// ステータス（PublishPressの`pitch`等）を追加していることがあり、不正な
/// 値はWordPressのエラー内容（`format_wp_error`）としてそのまま返るため。
pub(super) fn validate_post_status(status: &str, date: Option<&str>) -> Result<(), McpError> {
    let has_date = date.is_some_and(|d| !d.trim().is_empty());
    if status == "future" && !has_date {
        return Err(McpError::InvalidParams(
            "status 'future' (scheduled) requires a publish date; without it WordPress publishes the post immediately. Pass 'date' (ISO8601, site time) with create_post or update_post; with other tools, use 'draft' instead".to_string(),
        ));
    }
    Ok(())
}

/// 投稿作成系ツールの`status`引数。未指定時は、意図しない公開を避けるため
/// `draft`とする（`create_post`・`create_post_with_embeds`と同じ
/// 方針）。値の検証は`validate_post_status`で行う。
pub(super) fn post_status_or_draft(
    args: &HashMap<String, serde_json::Value>,
) -> Result<String, McpError> {
    match args.get("status") {
        None | Some(serde_json::Value::Null) => Ok("draft".to_string()),
        Some(serde_json::Value::String(s)) => Ok(s.clone()),
        Some(other) => Err(McpError::InvalidParams(format!(
            "Invalid status {}: expected a string",
            truncate_chars_with_ellipsis(&other.to_string(), 100)
        ))),
    }
}

/// 投稿・固定ページのスラッグの表示用の文字列。日本語のスラッグは
/// パーセントエンコードされて返るためデコードする。WordPressは、
/// スラッグを指定していない下書きにはスラッグを付けない（公開時に作る）。
pub(super) fn post_slug_label(post: &WordPressPost) -> String {
    match post.slug.as_deref() {
        Some(slug) if !slug.is_empty() => decode_slug_for_display(slug),
        _ => "none (WordPress generates one when the post is published)".to_string(),
    }
}

/// 投稿・固定ページ作成時の送信内容。WordPressは書き込み時にタイトル・
/// 本文を文字列（または`raw`）としてしか読まないため、読み取り用の
/// `WordPressPost`（`rendered`を持つ）をそのまま送ってはいけない。
/// 投稿作成系のツールはすべてこの関数を経由する。
pub(super) fn advanced_post_body(params: PostCreateParams) -> serde_json::Value {
    let mut post_data = serde_json::json!({
        "title": params.title,
        "content": params.content,
        "type": params.post_type,
        "status": params.status
    });

    // 予約投稿の場合は日時を設定
    if let Some(publish_date) = params.date {
        post_data["date"] = serde_json::Value::String(publish_date);
    }

    // カテゴリー・タグを設定。投稿タイプがその分類を持つことは、
    // `create_advanced_post`が送る前に確かめる（持たなければ断る。#755）
    if let Some(cats) = params.categories {
        post_data["categories"] = serde_json::json!(cats);
    }
    if let Some(tag_ids) = params.tags {
        post_data["tags"] = serde_json::json!(tag_ids);
    }

    // アイキャッチ画像を設定
    if let Some(media_id) = params.featured_media_id {
        post_data["featured_media"] = serde_json::Value::Number(media_id.into());
    }

    // スラッグを設定（未指定ならWordPressがタイトルから作る）
    if let Some(slug) = params.slug {
        post_data["slug"] = serde_json::Value::String(slug);
    }

    // 抜粋を設定（未指定ならWordPressが本文から作る。#759）
    if let Some(excerpt) = params.excerpt {
        post_data["excerpt"] = serde_json::Value::String(excerpt);
    }

    // メタデータを設定（SEO等）
    if let Some(metadata) = params.meta {
        post_data["meta"] = serde_json::Value::Object(
            metadata
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect(),
        );
    }

    // タクソノミーの項目（#642）
    if let Some(terms) = params.terms {
        for (taxonomy, ids) in terms {
            post_data[taxonomy] = serde_json::json!(ids);
        }
    }

    post_data
}

/// `post_type`の引数の説明で、許したカスタム投稿タイプを並べる前の文
/// （#684。複数のサイトでは、全サイトのものに置き換える）
pub(crate) const CUSTOM_POST_TYPES_NOTE: &str = "Custom post types allowed in the config";

/// ツールの`post_type`の引数（`enum`が`post`・`page`のもの）に、設定で
/// 許したカスタム投稿タイプを足す（#642）。AIには、使える型だけを見せる
pub(super) fn with_allowed_post_types(tool: &mut Tool, allowed: &[String]) {
    if allowed.is_empty() {
        return;
    }
    let Some(post_type) = tool
        .input_schema
        .get_mut("properties")
        .and_then(|p| p.get_mut("post_type"))
        .and_then(|p| p.as_object_mut())
    else {
        return;
    };
    let Some(values) = post_type.get_mut("enum").and_then(|e| e.as_array_mut()) else {
        return;
    };
    for name in allowed {
        values.push(serde_json::json!(name));
    }
    let description = post_type
        .get("description")
        .and_then(|d| d.as_str())
        .unwrap_or("Content type")
        .to_string();
    post_type.insert(
        "description".to_string(),
        serde_json::json!(format!(
            "{description} {CUSTOM_POST_TYPES_NOTE}: {}",
            allowed.join(", ")
        )),
    );
}

/// `create_post`の`meta`で、作成の応答で確かめられなかった名前を知らせる
/// （#783）。REST APIに登録されていないメタ（`_`で始まるもの等）は、
/// WordPressが黙って捨て、応答の`meta`にも無い。ただし、登録されていても
/// 応答に出ないメタ（`context`が`view`だけ）もあるので、保存しなかったとは
/// 言い切らない。公開するメタが無いサイトは`meta: []`を返すので、空として
/// 扱う。応答に`meta`が無ければ、どれも確かめられないと知らせる
/// （PR #886のレビュー）
pub(super) fn unsaved_meta_note(sent: &[String], post: &WordPressPost) -> String {
    if sent.is_empty() {
        return String::new();
    }
    let unconfirmed: Vec<&str> = match post.extra.get("meta") {
        Some(serde_json::Value::Object(saved)) => sent
            .iter()
            .filter(|key| !saved.contains_key(key.as_str()))
            .map(String::as_str)
            .collect(),
        Some(serde_json::Value::Array(items)) if items.is_empty() => {
            sent.iter().map(String::as_str).collect()
        }
        _ => {
            return format!(
                ". The response has no meta, so mcp-rs could not confirm that the meta {} were saved. The item is saved, so do not create it again; check with get_post or the plugin's abilities (get_abilities)",
                sent.join(", ")
            )
        }
    };
    if unconfirmed.is_empty() {
        return String::new();
    }
    format!(
        ". The meta {} are not in the response, so they may not have been saved: WordPress silently drops meta not registered in its REST API. The item is saved, so do not create it again. For SEO plugin values, use the plugin's abilities (get_abilities, e.g. yoast-seo/update-post-seo-data with run_ability)",
        unconfirmed.join(", ")
    )
}

impl WordPressHandler {
    /// 投稿の一覧。`status`が無ければ、公開済みの投稿だけ（WordPressの
    /// 既定）。`future`・`draft`等や`any`、カンマ区切りで、予約済み・下書き
    /// の投稿も取れる（#625）
    pub(super) async fn get_posts(
        &self,
        status: Option<&str>,
    ) -> Result<Vec<WordPressPost>, McpError> {
        let query = PostListQuery {
            status: status.map(str::to_string),
            ..Default::default()
        };
        Ok(self.list("posts", &query).await?.0)
    }

    /// Get all WordPress pages
    pub(super) async fn get_pages(&self) -> Result<Vec<WordPressPost>, McpError> {
        Ok(self.list("pages", &PostListQuery::default()).await?.0)
    }

    /// 投稿（`posts`）・固定ページ（`pages`）の一覧（#637）。検索・絞り込み・
    /// ページを指定していれば、そのページだけを読み、ページの情報も返す。
    /// 指定していなければ、全件を読む（`fetch_all_pages`の上限まで）
    pub(super) async fn list(
        &self,
        endpoint: &str,
        query: &PostListQuery,
    ) -> Result<(Vec<WordPressPost>, Option<ListPage>), McpError> {
        info!(
            "Fetching WordPress {} from: {}/wp-json/wp/v2/{}",
            endpoint, self.base_url, endpoint
        );
        let filters = query.query_string();
        let filters = if filters.is_empty() {
            String::new()
        } else {
            format!("&{filters}")
        };
        if !query.is_single_page() {
            let (items, _total) = self
                .fetch_all_pages(|page| {
                    format!(
                        "{}/wp-json/wp/v2/{}?per_page=100&page={}{}",
                        self.base_url, endpoint, page, filters
                    )
                })
                .await?;
            return Ok((items, None));
        }
        let per_page = query.per_page.unwrap_or(DEFAULT_LIST_PER_PAGE);
        let page = query.page.unwrap_or(1);
        let url = format!(
            "{}/wp-json/wp/v2/{}?per_page={}&page={}{}",
            self.base_url, endpoint, per_page, page, filters
        );
        let mut request = self.client.get(&url);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        let (items, total_pages, total): (Vec<WordPressPost>, u32, u64) = self
            .execute_request_with_retry_capturing_total_pages(request, None)
            .await?;
        Ok((
            items,
            Some(ListPage {
                page,
                per_page,
                total_pages,
                total,
            }),
        ))
    }

    /// Get both posts and pages
    pub async fn get_all_content(
        &self,
    ) -> Result<(Vec<WordPressPost>, Vec<WordPressPost>), McpError> {
        let posts_future = self.get_posts(None);
        let pages_future = self.get_pages();

        let (posts, pages) = tokio::try_join!(posts_future, pages_future)?;

        Ok((posts, pages))
    }

    /// 投稿・固定ページを1件取得する。
    ///
    /// `include_raw`が真なら、編集用の原文（`raw`）を含めるため
    /// `context=edit`で取得し、拒否された場合のみ表示用コンテキストで
    /// 取り直す（その場合`raw`は`None`になる）。認証情報が無い場合は
    /// `context=edit`が必ず拒否されるため、最初から表示用コンテキストで
    /// 取得する。
    pub async fn get_post(
        &self,
        post_id: u64,
        post_type: &str,
        include_raw: bool,
    ) -> Result<WordPressPost, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);

        info!("Fetching WordPress {}: {}", post_type, post_id);
        let has_credentials = self.username.is_some() && self.password.is_some();
        if !include_raw || !has_credentials {
            return self.fetch_post(&url, None).await;
        }

        match self.fetch_post(&url, Some("edit")).await {
            Err(edit_error) if is_edit_context_denied(&edit_error) => {
                warn!(
                    "Fetching {} {} with context=edit was denied, falling back to the view context: {}",
                    post_type, post_id, edit_error
                );
                self.fetch_post(&url, None).await
            }
            result => result,
        }
    }

    pub(super) async fn fetch_post(
        &self,
        url: &str,
        context: Option<&str>,
    ) -> Result<WordPressPost, McpError> {
        let mut request = self.client.get(url);
        if let Some(context) = context {
            request = request.query(&[("context", context)]);
        }
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        self.execute_request_with_retry(request).await
    }

    /// Create a new WordPress post (basic version for backward compatibility)
    pub async fn create_post(
        &self,
        title: String,
        content: String,
        status: Option<String>,
    ) -> Result<WordPressPost, McpError> {
        let params = PostCreateParams {
            title,
            content,
            post_type: "post".to_string(),
            // 意図しない公開を避けるため、未指定時はdraftを既定値とする
            status: status.unwrap_or_else(|| "draft".to_string()),
            ..Default::default()
        };
        self.create_advanced_post(params).await
    }

    /// Create a new WordPress post with advanced options
    pub async fn create_advanced_post(
        &self,
        params: PostCreateParams,
    ) -> Result<WordPressPost, McpError> {
        validate_post_status(&params.status, params.date.as_deref())?;

        // 投稿タイプに応じてエンドポイントを決定
        let endpoint = self.post_type_endpoint(&params.post_type).await?;
        check_terms_conflict(
            params.terms.as_ref(),
            params.categories.is_some(),
            params.tags.is_some(),
        )?;
        self.check_terms_taxonomies(
            &params.post_type,
            params.terms.as_ref(),
            params.categories.as_deref(),
            params.tags.as_deref(),
            true,
        )
        .await?;
        let url = format!("{}/wp-json/wp/v2/{}", self.base_url, endpoint);
        let post_data = advanced_post_body(params);

        let mut request = self.client.post(&url).json(&post_data);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        // 429・接続の失敗だけ再送する（POSTなので、5xx・期限切れは再送せず、
        // 確かめる案内を付ける。#750）。WordPressのエラーコード
        // （empty_content等）は`format_wp_error`でエラーに含まれる
        self.execute_request_with_retry(request).await
    }

    /// 投稿タイプのREST APIの場所（#642）。`post`・`page`はそのまま。
    /// カスタム投稿タイプは、設定の`post_types`にあるものだけを、サイトの
    /// `/wp/v2/types/<名前>`の`rest_base`で（`wp/v2`にあるものだけ）
    pub(super) async fn post_type_endpoint(&self, post_type: &str) -> Result<String, McpError> {
        match post_type {
            "post" => return Ok("posts".to_string()),
            "page" => return Ok("pages".to_string()),
            _ => {}
        }
        if !is_slug(post_type) {
            return Err(McpError::InvalidParams(format!(
                "post_type '{}' is not a post type name",
                truncate_chars_with_ellipsis(post_type, MAX_ECHOED_INPUT_CHARS)
            )));
        }
        if !self.allowed_post_types.iter().any(|t| t == post_type) {
            return Err(McpError::InvalidParams(format!(
                "post_type '{post_type}' is not allowed: mcp-rs uses only post, page{}. To use it, add it to post_types in [handlers.wordpress] (see get_post_types)",
                self.allowed_post_types
                    .iter()
                    .map(|t| format!(", {t}"))
                    .collect::<String>()
            )));
        }
        if let Some(endpoint) = self.type_endpoints.lock().await.get(post_type) {
            return Ok(endpoint.clone());
        }
        let url = format!("{}/wp-json/wp/v2/types/{}", self.base_url, post_type);
        let info: serde_json::Value = self.fetch_json(&url, None).await.map_err(|e| {
            McpError::ExternalApi(format!(
                "post type '{post_type}' was not found in the site's REST API: {e}"
            ))
        })?;
        let namespace = info
            .get("rest_namespace")
            .and_then(|v| v.as_str())
            .unwrap_or("wp/v2");
        let endpoint = info
            .get("rest_base")
            .and_then(|v| v.as_str())
            .filter(|base| is_slug(base) && namespace == "wp/v2")
            .ok_or_else(|| {
                McpError::ExternalApi(format!(
                    "post type '{post_type}' is not available under /wp/v2 of the REST API (namespace '{namespace}'), so mcp-rs cannot use it"
                ))
            })?
            .to_string();
        self.type_endpoints
            .lock()
            .await
            .insert(post_type.to_string(), endpoint.clone());
        Ok(endpoint)
    }

    /// Create post with categories and tags
    pub async fn create_post_with_categories_tags(
        &self,
        title: String,
        content: String,
        status: Option<String>,
        categories: Option<Vec<u64>>,
        tags: Option<Vec<u64>>,
        featured_media_id: Option<u64>,
    ) -> Result<WordPressPost, McpError> {
        self.create_advanced_post(PostCreateParams {
            title,
            content,
            post_type: "post".to_string(),
            // 意図しない公開を避けるため、未指定時はdraftを既定値とする
            status: status.unwrap_or_else(|| "draft".to_string()),
            date: None,
            categories,
            tags,
            featured_media_id,
            meta: None,
            slug: None,
            excerpt: None,
            terms: None,
        })
        .await
    }

    /// Update post categories and tags
    pub async fn update_post_categories_tags(
        &self,
        post_id: u64,
        post_type: &str,
        categories: Option<Vec<u64>>,
        tags: Option<Vec<u64>>,
    ) -> Result<WordPressPost, McpError> {
        self.update_post(
            post_id,
            post_type,
            PostUpdateParams {
                categories,
                tags,
                ..Default::default()
            },
        )
        .await
    }

    /// Update an existing WordPress post or page
    pub async fn update_post(
        &self,
        post_id: u64,
        post_type: &str,
        params: PostUpdateParams,
    ) -> Result<WordPressPost, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        check_terms_conflict(
            params.terms.as_ref(),
            params.categories.is_some(),
            params.tags.is_some(),
        )?;
        self.check_terms_taxonomies(
            post_type,
            params.terms.as_ref(),
            params.categories.as_deref(),
            params.tags.as_deref(),
            true,
        )
        .await?;
        // この確認は、書き込むときにもIDがあることまでは保証しない。確認の後、
        // 書き込みの前に別の管理者が項目を消すと、WordPressはそのIDを黙って
        // 飛ばし、ほかの項目を外して成功と返す（PR #781のレビュー。確認と
        // 書き込みを1つにする方法がREST APIに無いため、そのままにする）
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);

        info!("Updating WordPress {}: {}", post_type, post_id);

        // 日付の無い`future`は、すぐに公開されてしまう（#625）。既に予約
        // 済みの投稿（公開日時が未来）なら、日付を送らなくても予約のまま。
        // そのときは`status`を送らない（#759）。読んだ後に別の編集者が予約を
        // 取り消していると、`future`を送り直すことで、予約が戻るか、すぐに
        // 公開されてしまうため
        let mut status = params.status;
        if status.as_deref() == Some("future") {
            let has_date = params.date.as_deref().is_some_and(|d| !d.trim().is_empty());
            if !has_date {
                if self.get_post(post_id, post_type, false).await?.status != "future" {
                    validate_post_status("future", None)?;
                }
                status = None;
            }
        }

        let mut update_data = serde_json::Map::new();

        if let Some(title) = params.title {
            update_data.insert("title".to_string(), serde_json::Value::String(title));
        }

        if let Some(content) = params.content {
            update_data.insert("content".to_string(), serde_json::Value::String(content));
        }

        if let Some(excerpt) = params.excerpt {
            update_data.insert("excerpt".to_string(), serde_json::Value::String(excerpt));
        }

        if let Some(status) = status {
            update_data.insert("status".to_string(), serde_json::Value::String(status));
        }

        if let Some(slug) = params.slug {
            update_data.insert("slug".to_string(), serde_json::Value::String(slug));
        }

        // タクソノミーの項目（#642）
        if let Some(terms) = params.terms {
            for (taxonomy, ids) in terms {
                update_data.insert(taxonomy, serde_json::json!(ids));
            }
        }

        if let Some(date) = params.date.filter(|d| !d.trim().is_empty()) {
            update_data.insert("date".to_string(), serde_json::Value::String(date));
        }

        if let Some(cats) = params.categories {
            update_data.insert(
                "categories".to_string(),
                serde_json::Value::Array(
                    cats.into_iter()
                        .map(|id| serde_json::Value::Number(serde_json::Number::from(id)))
                        .collect(),
                ),
            );
        }

        if let Some(tag_ids) = params.tags {
            update_data.insert(
                "tags".to_string(),
                serde_json::Value::Array(
                    tag_ids
                        .into_iter()
                        .map(|id| serde_json::Value::Number(serde_json::Number::from(id)))
                        .collect(),
                ),
            );
        }

        if let Some(media_id) = params.featured_media_id {
            update_data.insert(
                "featured_media".to_string(),
                serde_json::Value::Number(serde_json::Number::from(media_id)),
            );
        }

        if let Some(metadata) = params.meta {
            update_data.insert(
                "meta".to_string(),
                serde_json::Value::Object(
                    metadata
                        .into_iter()
                        .map(|(k, v)| (k, serde_json::Value::String(v)))
                        .collect(),
                ),
            );
        }

        let mut request = self.client.put(&url).json(&update_data);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        self.execute_request_with_retry(request).await
    }

    /// Delete a WordPress post or page
    pub async fn delete_post(
        &self,
        post_id: u64,
        post_type: &str,
        force: bool,
    ) -> Result<serde_json::Value, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);

        let mut request = self.client.delete(&url);

        if force {
            request = request.query(&[("force", "true")]);
        }

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!(
            "Deleting WordPress {}: {} (force: {})",
            post_type, post_id, force
        );
        self.execute_request_with_retry(request).await
    }

    /// Set featured image for existing post
    pub(super) async fn set_featured_image(
        &self,
        post_id: u64,
        media_id: u64,
    ) -> Result<WordPressPost, McpError> {
        let url = format!("{}/wp-json/wp/v2/posts/{}", self.base_url, post_id);

        let update_data = serde_json::json!({ "featured_media": media_id });

        let mut request = self.client.put(&url).json(&update_data);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!("Setting featured image {} for post {}", media_id, post_id);
        self.execute_request_with_retry(request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    #[test]
    fn test_post_content_format_parse() {
        use serde_json::json;
        assert_eq!(
            PostContentFormat::parse(None).unwrap(),
            PostContentFormat::Raw
        );
        assert_eq!(
            PostContentFormat::parse(Some(&json!(null))).unwrap(),
            PostContentFormat::Raw
        );
        assert_eq!(
            PostContentFormat::parse(Some(&json!("rendered"))).unwrap(),
            PostContentFormat::Rendered
        );
        assert_eq!(
            PostContentFormat::parse(Some(&json!("text"))).unwrap(),
            PostContentFormat::Text
        );
        // 未知の文字列も、文字列以外の値も、既定値で黙って続けずにエラーにする
        for invalid in [json!("full"), json!(1), json!(true)] {
            assert!(matches!(
                PostContentFormat::parse(Some(&invalid)),
                Err(McpError::InvalidParams(_))
            ));
        }
    }

    #[test]
    fn test_post_content_for_display_returns_full_content() {
        let paragraph = "日本語の本文です。".repeat(50);
        let raw = format!(
            "<!-- wp:paragraph -->\n<p>{}</p>\n<!-- /wp:paragraph -->",
            paragraph
        );
        let content = WordPressContent {
            rendered: format!("<p>{}</p>\n", paragraph),
            raw: Some(raw.clone()),
            protected: false,
        };

        // 原文はブロック区切りを含めてそのまま、切り詰めずに返す
        assert_eq!(
            post_content_for_display(&content, PostContentFormat::Raw),
            raw
        );
        assert_eq!(
            post_content_for_display(&content, PostContentFormat::Rendered),
            content.rendered
        );

        // プレーンテキストも100文字で切り詰めない
        let text = post_content_for_display(&content, PostContentFormat::Text);
        assert_eq!(text.trim(), paragraph);
        assert!(text.chars().count() > 100);
    }

    /// 登録されていないメタは、WordPressが黙って捨てる。応答の`meta`に無い
    /// 名前を知らせる（#783）
    #[test]
    fn test_unsaved_meta_note() {
        let post = |meta: Option<serde_json::Value>| -> WordPressPost {
            let mut json =
                serde_json::json!({"id": 7, "status": "draft", "title": {"rendered": "t"}});
            if let Some(meta) = meta {
                json["meta"] = meta;
            }
            serde_json::from_value(json).unwrap()
        };
        let sent = vec![
            "_yoast_wpseo_metadesc".to_string(),
            "_unregistered".to_string(),
        ];
        let note = unsaved_meta_note(
            &sent,
            &post(Some(serde_json::json!({"_yoast_wpseo_metadesc": "x"}))),
        );
        assert!(
            note.contains("The meta _unregistered are not in the response, so they may not"),
            "{note}"
        );
        assert!(!note.contains("_yoast_wpseo_metadesc"), "{note}");
        // 全部確かめられた・送っていないなら、何も言わない
        assert_eq!(
            unsaved_meta_note(
                &sent[..1],
                &post(Some(serde_json::json!({"_yoast_wpseo_metadesc": "x"})))
            ),
            ""
        );
        assert_eq!(unsaved_meta_note(&[], &post(None)), "");
        // 公開するメタが無いサイトの`meta: []`は、空として扱う
        // （PR #886のレビュー）
        let note = unsaved_meta_note(&sent, &post(Some(serde_json::json!([]))));
        assert!(
            note.contains("The meta _yoast_wpseo_metadesc, _unregistered are not in the response"),
            "{note}"
        );
        // 応答に`meta`が無ければ、確かめられないと知らせる
        let note = unsaved_meta_note(&sent, &post(None));
        assert!(note.contains("could not confirm that the meta"), "{note}");
        assert!(note.contains("do not create it again"), "{note}");
    }

    /// 確かめるURL（#836）。公開した投稿は`link`、まだのものはプレビュー
    #[test]
    fn test_post_view_label() {
        let post = |status: &str, link: Option<&str>| WordPressPost {
            status: status.to_string(),
            link: link.map(str::to_string),
            ..post_with_content(WordPressContent::default())
        };
        assert_eq!(
            post_view_label(&post("publish", Some("https://example.com/hello/"))).unwrap(),
            "Link: https://example.com/hello/"
        );
        for status in ["draft", "future", "pending", "private"] {
            let label = post_view_label(&post(status, Some("https://example.com/?p=7"))).unwrap();
            assert!(
                label.starts_with("Preview: https://example.com/?p=7&preview=true (open it in a browser signed in"),
                "{status}: {label}"
            );
        }
        let label = post_view_label(&post("draft", Some("https://example.com/hello/"))).unwrap();
        assert!(
            label.starts_with("Preview: https://example.com/hello/?preview=true "),
            "{label}"
        );
        assert_eq!(post_view_label(&post("draft", None)), None);
        assert_eq!(post_view_label(&post("draft", Some(""))), None);
    }

    #[test]
    fn test_featured_media_label() {
        // WordPressは未設定を0で返す。欠落も未設定として扱う
        assert_eq!(featured_media_label(Some(0), None), "none");
        assert_eq!(featured_media_label(None, None), "none");
        assert_eq!(
            featured_media_label(Some(0), Some("https://example.com/a.png")),
            "none"
        );
        // URLが取れた場合はIDとURL
        assert_eq!(
            featured_media_label(Some(123), Some("https://example.com/a.png")),
            "123 (https://example.com/a.png)"
        );
        // URLが取れなかった（メディア取得失敗・空文字）場合はIDのみ
        assert_eq!(featured_media_label(Some(123), None), "123");
        assert_eq!(featured_media_label(Some(123), Some("")), "123");
    }

    #[test]
    fn test_post_format_label_reports_raw_fallback() {
        let with_raw = post_with_content(WordPressContent {
            rendered: "<p>x</p>".to_string(),
            raw: Some("x".to_string()),
            protected: false,
        });
        assert_eq!(post_format_label(&with_raw, PostContentFormat::Raw), "raw");
        assert_eq!(
            post_content_for_display(&with_raw.title, PostContentFormat::Raw),
            "Don't"
        );

        // 原文を要求したが取れなかった場合、タイトル・本文とも表示用HTMLに
        // なり、ラベルでその旨を示す
        let without_raw = post_with_content(WordPressContent {
            rendered: "<p>x</p>".to_string(),
            raw: None,
            protected: false,
        });
        assert!(post_format_label(&without_raw, PostContentFormat::Raw)
            .contains("raw source unavailable"));
        assert_eq!(
            post_content_for_display(&without_raw.title, PostContentFormat::Raw),
            "Don&#8217;t"
        );
        assert_eq!(
            post_format_label(&without_raw, PostContentFormat::Rendered),
            "rendered HTML"
        );
    }

    #[test]
    fn test_protected_content_note() {
        // 閲覧パスワード付きで、表示用コンテキストのため本文が空のとき
        let hidden = post_with_content(WordPressContent {
            rendered: String::new(),
            raw: None,
            protected: true,
        });
        assert!(protected_content_note(&hidden).is_some());

        // 編集用コンテキストで原文が取れていれば注意書きは不要
        let editable = post_with_content(WordPressContent {
            rendered: String::new(),
            raw: Some("secret body".to_string()),
            protected: true,
        });
        assert!(protected_content_note(&editable).is_none());

        let public = post_with_content(WordPressContent {
            rendered: "<p>x</p>".to_string(),
            raw: None,
            protected: false,
        });
        assert!(protected_content_note(&public).is_none());
    }

    #[test]
    fn test_wordpress_content_raw_is_optional_and_not_serialized_when_absent() {
        // context=viewの応答（rawなし）とcontext=editの応答（rawあり）の両方を読める
        let view: WordPressContent =
            serde_json::from_str(r#"{"rendered":"<p>x</p>","protected":false}"#).unwrap();
        assert_eq!(view.raw, None);
        let edit: WordPressContent =
            serde_json::from_str(r#"{"rendered":"<p>x</p>","raw":"x","protected":false}"#).unwrap();
        assert_eq!(edit.raw.as_deref(), Some("x"));

        // rawがNoneのときは送信内容に含めない（既存の送信内容を変えない）
        let serialized = serde_json::to_value(&view).unwrap();
        assert!(serialized.get("raw").is_none());
    }

    #[tokio::test]
    async fn test_get_post_rejects_invalid_format_before_network() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let mut args = HashMap::new();
        args.insert("post_id".to_string(), serde_json::json!(1));
        args.insert("format".to_string(), serde_json::json!("full"));

        let result = handler
            .call_tool(ToolCallParams {
                name: "get_post".to_string(),
                arguments: Some(args),
            })
            .await;

        assert!(matches!(result, Err(McpError::InvalidParams(_))));
    }

    #[test]
    fn test_advanced_post_body_sends_title_and_content_as_strings() {
        // create_post_with_featured_imageは以前、読み取り用のWordPressPostを
        // そのまま送っており、タイトル・本文が{"rendered": ...}になっていた。
        // WordPressは書き込み時にこれを読まず、HTTP 400（empty_content）に
        // なっていた。現在はこの関数を経由する
        let body = advanced_post_body(PostCreateParams {
            title: "Hello".to_string(),
            content: "<p>Body</p>".to_string(),
            featured_media_id: Some(42),
            ..Default::default()
        });

        assert_eq!(body["title"], serde_json::json!("Hello"));
        assert_eq!(body["content"], serde_json::json!("<p>Body</p>"));
        assert_eq!(body["featured_media"], serde_json::json!(42));
        assert_eq!(body["status"], serde_json::json!("draft"));
    }

    #[test]
    fn test_advanced_post_body_sends_slug_only_when_given() {
        let body = advanced_post_body(PostCreateParams {
            title: "こんにちは".to_string(),
            slug: Some("hello".to_string()),
            ..Default::default()
        });
        assert_eq!(body["slug"], serde_json::json!("hello"));

        // 省略時は送らない（WordPressにタイトルから作らせる）
        let body = advanced_post_body(PostCreateParams::default());
        assert!(body.get("slug").is_none());
    }

    #[test]
    fn test_post_slug_label() {
        let post_with_slug = |slug: Option<&str>| -> WordPressPost {
            serde_json::from_value(serde_json::json!({
                "id": 1,
                "slug": slug,
                "status": "draft",
                "title": {"rendered": ""},
                "content": {"rendered": ""}
            }))
            .unwrap()
        };

        assert_eq!(post_slug_label(&post_with_slug(Some("hello"))), "hello");
        // 日本語のスラッグはパーセントエンコードされて返るのでデコードする
        assert_eq!(
            post_slug_label(&post_with_slug(Some("%e3%83%86%e3%82%b9%e3%83%88"))),
            "テスト"
        );
        // スラッグ未指定の下書きは空文字列で返る
        assert!(post_slug_label(&post_with_slug(Some(""))).starts_with("none"));
        assert!(post_slug_label(&post_with_slug(None)).starts_with("none"));
    }

    #[tokio::test]
    async fn test_update_post_tool_sends_slug_and_shows_actual_slug() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_response_json("my-first-post")).await;
        let handler = handler_for_local_server(base_url);

        let args: HashMap<String, serde_json::Value> = [
            ("post_id".to_string(), serde_json::json!(7)),
            ("slug".to_string(), serde_json::json!("my-first-post")),
        ]
        .into_iter()
        .collect();
        let result = handler
            .call_tool(ToolCallParams {
                name: "update_post".to_string(),
                arguments: Some(args),
            })
            .await
            .unwrap();

        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        // スラッグだけを送り、タイトル・本文等は送らない
        assert_eq!(sent, serde_json::json!({"slug": "my-first-post"}));
        assert!(tool_text(&result).contains("Slug: my-first-post"));
    }

    /// `update_post`の`excerpt`は、PUTの本文まで通す。`get_post`は抜粋を
    /// 出す（#774。`review_post_seo`のプロンプトの手順）
    #[tokio::test]
    async fn test_update_post_sends_excerpt_and_get_post_shows_it() {
        let mut post: serde_json::Value = serde_json::from_str(&post_response_json("x")).unwrap();
        post["excerpt"] = serde_json::json!({"rendered": "<p>短い要約</p>"});
        let (base_url, captured) = spawn_body_capturing_server(post.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "excerpt": "短い要約"}),
        )
        .await
        .unwrap();
        assert!(!tool_text(&result).contains("did not save the excerpt"));
        {
            let bodies = captured.lock().await;
            let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
            assert_eq!(sent, serde_json::json!({"excerpt": "短い要約"}));
        }

        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"post_id": 7, "format": "text"}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).contains("Title: テスト\nExcerpt: 短い要約"),
            "{}",
            tool_text(&result)
        );

        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "excerpt": 1}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("excerpt must be a string")),
            "{:?}",
            result
        );
    }

    /// 抜粋に対応しない投稿タイプで抜粋を渡したら、保存されていないことを
    /// 伝える（#774）。抜粋だけなら、何も変わらないのでエラーにする（#779）
    #[tokio::test]
    async fn test_update_post_says_when_excerpt_was_not_saved() {
        let (base_url, _captured) = spawn_body_capturing_server(post_response_json("x")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "excerpt": "短い要約"}),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true);
        assert!(
            tool_text(&result).starts_with(
                "WordPress did not save the excerpt of post ID 7, because this post type does not support excerpts. No other change was given"
            ),
            "{}",
            tool_text(&result)
        );

        // 空の`terms`・空の`date`は送らないので、変更に数えない（#779）
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "excerpt": "短い要約", "terms": {}, "date": ""}),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true, "{}", tool_text(&result));

        // ほかの項目もあれば、ほかの変更は保存されたと伝える
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 7, "title": "新しい題", "excerpt": "短い要約"}),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], false);
        assert!(
            tool_text(&result).ends_with("WordPress did not save the excerpt: this post type does not support excerpts. The other changes are saved"),
            "{}",
            tool_text(&result)
        );
    }

    /// スラッグのある投稿の更新（#750）。スラッグを渡さなければ送らず、今の
    /// スラッグのまま。文字・数字の無いスラッグは、送る前に断る
    #[tokio::test]
    async fn test_update_post_keeps_existing_slug_and_refuses_symbol_only_slug() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_response_json("existing-slug")).await;
        let handler = handler_for_local_server(base_url);
        let call = |args: serde_json::Value| {
            let args: HashMap<String, serde_json::Value> = serde_json::from_value(args).unwrap();
            handler.call_tool(ToolCallParams {
                name: "update_post".to_string(),
                arguments: Some(args),
            })
        };

        let result = call(serde_json::json!({"post_id": 7, "title": "新しい題"}))
            .await
            .unwrap();
        assert!(tool_text(&result).contains("Slug: existing-slug"));
        {
            let bodies = captured.lock().await;
            assert_eq!(bodies.len(), 1);
            let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
            assert_eq!(sent, serde_json::json!({"title": "新しい題"}));
        }

        // `&amp;`もWordPressが取り除いて空にするので、送る前に断る（#750）
        for slug in ["!!!", "&amp;"] {
            let result = call(serde_json::json!({"post_id": 7, "slug": slug})).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("letter or digit")),
                "slug: {slug}, got: {:?}",
                result
            );
        }
        assert_eq!(captured.lock().await.len(), 1);
    }

    /// 無いメディアのIDでも、WordPressは投稿を保存する（#750）。投稿は
    /// 作ったと返し、画像は付いていないことと`set_featured_image`を伝える
    #[tokio::test]
    async fn test_create_post_reports_unset_featured_image() {
        async fn call(handler: &WordPressHandler) -> Result<serde_json::Value, McpError> {
            let args: HashMap<String, serde_json::Value> = serde_json::from_value(
                serde_json::json!({"title": "t", "content": "c", "featured_media_id": 42}),
            )
            .unwrap();
            handler
                .call_tool(ToolCallParams {
                    name: "create_post".to_string(),
                    arguments: Some(args),
                })
                .await
        }
        let post_with_media = |media: u64| {
            let mut post: serde_json::Value =
                serde_json::from_str(&post_response_json("t")).unwrap();
            post["featured_media"] = serde_json::json!(media);
            post["link"] = serde_json::json!("https://example.com/?p=7");
            post.to_string()
        };

        let (base_url, captured) = spawn_body_capturing_server(post_with_media(0)).await;
        let handler = handler_for_local_server(base_url);
        let result = call(&handler).await.unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("did not set media 42") && text.contains("with ID: 7"),
            "got: {text}"
        );
        assert!(text.contains("set_featured_image"), "got: {text}");
        assert_eq!(result["isError"], false);
        assert_eq!(captured.lock().await.len(), 1);

        let (base_url, _) = spawn_body_capturing_server(post_with_media(42)).await;
        let handler = handler_for_local_server(base_url);
        let result = call(&handler).await.unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Created post with ID: 7"), "got: {text}");
        assert!(!text.contains("did not set"), "got: {text}");
        // 下書きを確かめるURL（#836）
        assert!(
            text.contains("\nPreview: https://example.com/?p=7&preview=true"),
            "got: {text}"
        );
    }

    /// 前の版のツールの名前は、今のツールとして動かし、次の版でなくなることと
    /// 代わりのツールを結果に書き添える。以前の`create_post_with_featured_image`
    /// は、画像が無ければ送らずに断る（#795）
    #[tokio::test]
    async fn test_renamed_tools_still_work() {
        let (base_url, captured) = spawn_body_capturing_server(post_response_json("t")).await;
        let handler = handler_for_local_server(base_url);
        for (old, current, args) in [
            (
                "create_advanced_post",
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "post_type": "page"}),
            ),
            (
                "create_post_with_categories_tags",
                "create_post",
                serde_json::json!({"title": "t", "content": "c"}),
            ),
            (
                "create_post_with_featured_image",
                "create_post",
                serde_json::json!({"title": "t", "content": "c", "featured_media_id": 0}),
            ),
            (
                "update_post_categories_tags",
                "update_post",
                serde_json::json!({"post_id": 7, "tags": []}),
            ),
        ] {
            let result = call_tool_with(&handler, old, args).await.unwrap();
            let text = tool_text(&result);
            assert!(
                text.ends_with(&format!(
                    "Note: the tool {old} will be removed in the next version of mcp-rs. Use {current} instead, with the same arguments"
                )),
                "{old}: {text}"
            );
        }
        assert_eq!(captured.lock().await.len(), 4);
        // 一覧には出さない
        let tools = handler.list_tools().await.unwrap();
        for old in [
            "create_advanced_post",
            "create_post_with_categories_tags",
            "create_post_with_featured_image",
            "update_post_categories_tags",
        ] {
            assert!(tools.iter().all(|tool| tool.name != old), "{old}");
        }

        let result = call_tool_with(
            &handler,
            "create_post_with_featured_image",
            serde_json::json!({"title": "t", "content": "c"}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "Missing featured_media_id"),
            "{result:?}"
        );
        assert_eq!(captured.lock().await.len(), 4);
    }

    /// 前の版の名前で呼ばれたら、前の版のツールに無かった引数は使わない。
    /// APIキーは前の版の名前で判定するので、そのツールにできなかったことを
    /// させない（PR #872のレビュー）
    #[tokio::test]
    async fn test_renamed_tools_ignore_arguments_they_did_not_take() {
        let (base_url, captured) = spawn_body_capturing_server(post_response_json("t")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post_categories_tags",
            serde_json::json!({
                "post_id": 7,
                "tags": [],
                "content": "書き換え",
                "status": "publish",
                "title": "x"
            }),
        )
        .await
        .unwrap();
        // 以前と同じく、保存されたカテゴリー・タグを結果に出す
        let text = tool_text(&result);
        assert!(
            text.contains(", Categories: ") && text.contains(", Tags: "),
            "{text}"
        );
        call_tool_with(
            &handler,
            "create_post_with_categories_tags",
            serde_json::json!({
                "title": "t",
                "content": "c",
                "date": "2030-01-01T00:00:00",
                "meta": {"_yoast_wpseo_metadesc": "x"},
                "excerpt": "e"
            }),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        let sent: Vec<serde_json::Value> = bodies
            .iter()
            .map(|body| serde_json::from_str(body).unwrap())
            .collect();
        assert_eq!(sent[0], serde_json::json!({"tags": []}));
        for key in ["date", "meta", "excerpt"] {
            assert!(sent[1].get(key).is_none(), "{key}: {}", sent[1]);
        }
        assert_eq!(sent[1]["title"], "t");
    }

    /// 画像を設定できなかった固定ページには、`set_featured_image`（投稿だけを
    /// 変える）ではなく`update_post`を案内する（PR #872のレビュー）
    #[tokio::test]
    async fn test_create_page_without_featured_image_points_to_update_post() {
        let (base_url, _) = spawn_body_capturing_server(post_response_json("t")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({
                "title": "t",
                "content": "c",
                "post_type": "page",
                "featured_media_id": 42
            }),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("use update_post with this ID, post_type 'page' and featured_media_id"),
            "{text}"
        );
        assert!(!text.contains("set_featured_image"), "{text}");
    }

    #[tokio::test]
    async fn test_create_post_tools_send_slug() {
        for (tool, extra) in [
            ("create_post", None),
            ("create_advanced_post", None),
            (
                "create_post_with_featured_image",
                Some(("featured_media_id", 5)),
            ),
            ("create_post_with_categories_tags", None),
            ("create_post_with_embeds", None),
        ] {
            // WordPressが重複を避けて変えた、実際のスラッグを表示すること
            let (base_url, captured) =
                spawn_body_capturing_server(post_response_json("hello-2")).await;
            let handler = handler_for_local_server(base_url);

            let mut args: HashMap<String, serde_json::Value> = [
                ("title".to_string(), serde_json::json!("こんにちは")),
                ("content".to_string(), serde_json::json!("本文")),
                ("slug".to_string(), serde_json::json!("hello")),
            ]
            .into_iter()
            .collect();
            if let Some((key, value)) = extra {
                args.insert(key.to_string(), serde_json::json!(value));
            }

            let result = handler
                .call_tool(ToolCallParams {
                    name: tool.to_string(),
                    arguments: Some(args),
                })
                .await
                .unwrap_or_else(|e| panic!("{} failed: {:?}", tool, e));

            let bodies = captured.lock().await;
            assert_eq!(bodies.len(), 1, "{}", tool);
            let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
            assert_eq!(sent["slug"], serde_json::json!("hello"), "{}", tool);
            assert!(
                tool_text(&result).contains("Slug: hello-2"),
                "{}: {}",
                tool,
                tool_text(&result)
            );
        }
    }

    #[tokio::test]
    async fn test_post_tools_declare_slug_argument() {
        let handler = handler_for_local_server("http://127.0.0.1:1".to_string());
        let tools = handler.list_tools().await.unwrap();
        for name in ["create_post", "update_post"] {
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            assert_eq!(
                tool.input_schema["properties"]["slug"]["type"],
                serde_json::json!("string"),
                "{}",
                name
            );
        }
    }

    #[test]
    fn test_post_status_or_draft() {
        use serde_json::json;
        let mut args = HashMap::new();
        assert_eq!(post_status_or_draft(&args).unwrap(), "draft");

        args.insert("status".to_string(), json!(null));
        assert_eq!(post_status_or_draft(&args).unwrap(), "draft");

        args.insert("status".to_string(), json!("publish"));
        assert_eq!(post_status_or_draft(&args).unwrap(), "publish");

        // 文字列以外は、既定値で黙って続けずに入力エラーにする
        args.insert("status".to_string(), json!(1));
        assert!(matches!(
            post_status_or_draft(&args),
            Err(McpError::InvalidParams(_))
        ));
    }

    #[test]
    fn test_validate_post_status() {
        // 標準のステータスに加え、プラグインが追加する独自のステータスも
        // 拒否しない（不正な値はWordPressのエラーとして返る）
        for status in ["publish", "draft", "pending", "private", "pitch"] {
            assert!(validate_post_status(status, None).is_ok(), "{}", status);
        }
        // 予約投稿は日付があれば受け付ける
        assert!(validate_post_status("future", Some("2030-01-01T09:00:00")).is_ok());

        // 日付なし（空文字を含む）のfutureは、WordPressが即座に公開して
        // しまうため拒否する。日付を指定できるツールも案内する
        for date in [None, Some(""), Some("  ")] {
            assert!(
                matches!(
                    validate_post_status("future", date),
                    Err(McpError::InvalidParams(ref msg)) if msg.contains("create_post")
                ),
                "date: {:?}",
                date
            );
        }
    }

    #[tokio::test]
    async fn test_create_advanced_post_validates_status_before_network() {
        // 投稿作成系のツールはすべてcreate_advanced_postを経由するため、
        // そこでの検証がすべてのツールに効く（到達不能なホストへの
        // ネットワークI/Oより前に拒否されること）
        let handler = rate_limited_handler(RateLimitConfig::default());
        let result = handler
            .create_advanced_post(PostCreateParams {
                title: "t".to_string(),
                content: "c".to_string(),
                status: "future".to_string(),
                ..Default::default()
            })
            .await;
        assert!(matches!(result, Err(McpError::InvalidParams(_))));

        let mut args = HashMap::new();
        args.insert("title".to_string(), serde_json::json!("t"));
        args.insert("content".to_string(), serde_json::json!("c"));
        args.insert("featured_media_id".to_string(), serde_json::json!(1));
        args.insert("status".to_string(), serde_json::json!("future"));
        let result = handler
            .call_tool(ToolCallParams {
                name: "create_post_with_featured_image".to_string(),
                arguments: Some(args),
            })
            .await;
        assert!(matches!(result, Err(McpError::InvalidParams(_))));
    }

    #[test]
    fn test_post_create_params_default_status_is_draft() {
        assert_eq!(PostCreateParams::default().status, "draft");
    }

    #[tokio::test]
    async fn test_post_creation_tools_document_draft_default() {
        // ツール定義上の既定値も、実装の既定（draft）とそろっていること
        let tools = rate_limited_handler(RateLimitConfig::default())
            .list_tools()
            .await
            .unwrap();
        let tool = tools.iter().find(|t| t.name == "create_post").unwrap();
        assert_eq!(
            tool.input_schema["properties"]["status"]["default"],
            serde_json::json!("draft"),
            "create_post should default to draft"
        );
    }

    // ---- #625: 既存の投稿を予約投稿にする ----

    /// `date`と`future`を送ると、予約投稿になる。結果に公開日時を出す
    #[tokio::test]
    async fn test_update_post_schedules_with_date() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_json_with("future", "2030-01-01T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_update_post(
            &handler,
            serde_json::json!({
                "post_id": 7,
                "status": "future",
                "date": "2030-01-01T10:00:00"
            }),
        )
        .await
        .unwrap();

        let bodies = captured.lock().await;
        // 日付があれば、投稿を取りに行かずに更新だけを送る
        assert_eq!(bodies.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"status": "future", "date": "2030-01-01T10:00:00"})
        );
        assert!(
            tool_text(&result).contains("Date: 2030-01-01T10:00:00 (site time, scheduled)"),
            "{}",
            tool_text(&result)
        );
    }

    /// 日付だけを変える（予約の日時の変更・公開日時の修正）
    #[tokio::test]
    async fn test_update_post_sends_date_only() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_json_with("draft", "2030-02-01T09:00:00")).await;
        let handler = handler_for_local_server(base_url);
        call_update_post(
            &handler,
            serde_json::json!({"post_id": 7, "date": "2030-02-01T09:00:00"}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(sent, serde_json::json!({"date": "2030-02-01T09:00:00"}));
    }

    /// 日付の無い`future`は、予約済みでない投稿なら断り、更新を送らない
    /// （WordPressがすぐに公開してしまうため）
    #[tokio::test]
    async fn test_update_post_refuses_future_without_date_for_a_draft() {
        for date in [None, Some(""), Some("  ")] {
            let (base_url, captured) =
                spawn_body_capturing_server(post_json_with("draft", "2026-11-18T23:00:00")).await;
            let handler = handler_for_local_server(base_url);
            let mut args = serde_json::json!({"post_id": 7, "status": "future"});
            if let Some(date) = date {
                args["date"] = serde_json::json!(date);
            }
            let result = call_update_post(&handler, args).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("requires a publish date")),
                "date {:?}: {:?}",
                date,
                result
            );
            // 今の状態を確かめる読み取り（本文の無いGET）だけで、更新は送らない
            let bodies = captured.lock().await;
            assert!(bodies.iter().all(|body| body.is_empty()), "{:?}", bodies);
        }
    }

    /// 既に予約済みの投稿なら、日付を送らずに`future`のまま更新できる
    #[tokio::test]
    async fn test_update_post_keeps_an_already_scheduled_post() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_json_with("future", "2030-01-01T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        call_update_post(
            &handler,
            serde_json::json!({"post_id": 7, "status": "future", "title": "新しい題"}),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        let sent: Vec<serde_json::Value> = bodies
            .iter()
            .filter(|body| !body.is_empty())
            .map(|body| serde_json::from_str(body).unwrap())
            .collect();
        // 予約を保つだけなら`status`は送らない（#759。読んだ後に予約が
        // 取り消されていても、`future`を送り直して戻さないように）
        assert_eq!(sent, vec![serde_json::json!({"title": "新しい題"})]);
    }

    #[test]
    fn test_post_date_label() {
        let post = |status: &str, date: Option<&str>| -> WordPressPost {
            let mut value: serde_json::Value =
                serde_json::from_str(&post_json_with(status, "x")).unwrap();
            value["date"] = serde_json::json!(date);
            serde_json::from_value(value).unwrap()
        };
        assert_eq!(
            post_date_label(&post("future", Some("2030-01-01T10:00:00"))),
            "2030-01-01T10:00:00 (site time, scheduled)"
        );
        assert_eq!(
            post_date_label(&post("publish", Some("2026-11-18T19:00:00"))),
            "2026-11-18T19:00:00 (site time)"
        );
        assert_eq!(post_date_label(&post("draft", None)), "N/A");
    }

    /// `get_posts`の`status`を、WordPressの一覧の`status`で送る
    #[tokio::test]
    async fn test_get_posts_with_status_lists_scheduled_posts() {
        let list = format!("[{}]", post_json_with("future", "2030-01-01T10:00:00"));
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts?per_page=100&page=1&status=future",
            "200 OK",
            list,
        )])
        .await;
        let handler = handler_for_local_server(base);
        let args: HashMap<String, serde_json::Value> =
            [("status".to_string(), serde_json::json!("future"))]
                .into_iter()
                .collect();
        let result = handler
            .call_tool(ToolCallParams {
                name: "get_posts".to_string(),
                arguments: Some(args),
            })
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 posts"), "{}", text);
        assert!(text.contains("\"status\": \"future\""), "{}", text);
        assert!(text.contains("2030-01-01T10:00:00"), "{}", text);
    }

    // ---- #598: 応答の大きさ・ページ数の上限 ----

    /// 検索・絞り込みを渡すと、そのページだけを、符号化したURLで読む
    #[tokio::test]
    async fn test_get_posts_with_search_reads_one_page() {
        let list = format!("[{}]", post_json_with("publish", "2026-11-10T10:00:00"));
        // 状態行の後ろに、ページのヘッダーを足す
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts?per_page=5&page=2&search=hello+world&categories=3%2C4",
            "200 OK\r\nX-WP-Total: 6\r\nX-WP-TotalPages: 2",
            list,
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = handler
            .call_tool(ToolCallParams {
                name: "get_posts".to_string(),
                arguments: Some(list_args(serde_json::json!({
                    "search": "hello world",
                    "categories": [3, 4],
                    "per_page": 5,
                    "page": 2
                }))),
            })
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Found 1 posts (page 2 of 2, 5 per page; 6 in total):"),
            "{text}"
        );
    }

    /// 固定ページも同じ。ページの既定は20件
    #[tokio::test]
    async fn test_get_pages_with_search_uses_the_default_page_size() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/pages?per_page=20&page=1&search=about",
            "200 OK\r\nX-WP-Total: 0\r\nX-WP-TotalPages: 0",
            "[]".to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = handler
            .call_tool(ToolCallParams {
                name: "get_pages".to_string(),
                arguments: Some(list_args(serde_json::json!({"search": "about"}))),
            })
            .await
            .unwrap();
        assert!(
            tool_text(&result).starts_with("Found 0 pages (page 1 of 1, 20 per page; 0 in total):")
        );
    }

    // ---- #639: コメントの管理 ----

    /// 設定で許したカスタム投稿タイプは、サイトの`rest_base`の場所を使う
    #[tokio::test]
    async fn test_custom_post_type_uses_rest_base() {
        let list = serde_json::json!([product_json()]).to_string();
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/types/product",
                "200 OK",
                product_type_json(),
            ),
            (
                "/wp-json/wp/v2/products?per_page=100&page=1",
                "200 OK\r\nX-WP-Total: 1\r\nX-WP-TotalPages: 1",
                list,
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        assert_eq!(handler.post_type_endpoint("post").await.unwrap(), "posts");
        assert_eq!(handler.post_type_endpoint("page").await.unwrap(), "pages");
        let result = call_tool_with(
            &handler,
            "get_posts",
            serde_json::json!({"post_type": "product"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.starts_with("Found 1 products:"), "{text}");
        assert!(text.contains("マグカップ"), "{text}");
        // 2回目は、サイトに聞かない
        assert!(handler.type_endpoints.lock().await.contains_key("product"));
    }

    /// 設定に無い型・名前の形でない型は、サイトに送らない
    #[tokio::test]
    async fn test_custom_post_type_must_be_allowed() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (post_type, message) in [
            ("event", "post_type 'event' is not allowed: mcp-rs uses only post, page, product. To use it, add it to post_types"),
            ("../users", "is not a post type name"),
        ] {
            let result = call_tool_with(
                &handler,
                "get_post",
                serde_json::json!({"post_id": 1, "post_type": post_type}),
            )
            .await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{post_type}: {:?}",
                result
            );
        }
    }

    /// `wp/v2`の外（WooCommerceの`wc/v3`等）にある型は使えない
    #[tokio::test]
    async fn test_custom_post_type_outside_wp_v2_is_refused() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/types/product",
            "200 OK",
            r#"{"slug":"product","rest_base":"products","rest_namespace":"wc/v3"}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let err = handler.post_type_endpoint("product").await.unwrap_err();
        assert!(err.to_string().contains("namespace 'wc/v3'"), "{err}");
    }

    /// `terms`で、独自のタクソノミーの項目を付け替える
    #[tokio::test]
    async fn test_update_post_sends_terms() {
        let (base_url, captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({
                "post_id": 21,
                "post_type": "product",
                "terms": {"product_cat": [12, 15], "product_tag": []}
            }),
        )
        .await
        .unwrap();
        let requests = captured.lock().await;
        let (request, body) = requests.last().unwrap();
        assert_eq!(request, "PUT /wp-json/wp/v2/products/21");
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"product_cat": [12, 15], "product_tag": []})
        );
    }

    /// 抜粋とタグに対応しない投稿タイプに、抜粋と空の`tags`だけを渡したら、
    /// どちらも保存されないのでエラー（PR #781のレビュー）
    #[tokio::test]
    async fn test_excerpt_with_unsupported_empty_tags_is_an_error() {
        let (base_url, _captured) = spawn_routing_capturing_server(product_routes()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({
                "post_id": 21,
                "post_type": "product",
                "excerpt": "要約",
                "tags": []
            }),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true, "{}", tool_text(&result));

        // アイキャッチ画像も、応答に反映されていなければ数えない
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({
                "post_id": 21,
                "post_type": "product",
                "excerpt": "要約",
                "featured_media_id": 42
            }),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true, "{}", tool_text(&result));

        // 本文も、応答に本文が無ければ数えない（PR #773の3回目のレビュー）。
        // 本文に対応する投稿タイプなら、今までどおり一部成功
        let mut without_content = product_json();
        without_content.as_object_mut().unwrap().remove("content");
        for (product, is_error) in [(without_content, true), (product_json(), false)] {
            let mut routes = product_routes();
            routes[3].1 = product.to_string();
            let (base_url, _captured) = spawn_routing_capturing_server(routes).await;
            let handler = handler_for_local_server(base_url);
            let result = call_tool_with(
                &handler,
                "update_post",
                serde_json::json!({
                    "post_id": 21,
                    "post_type": "product",
                    "excerpt": "要約",
                    "content": "本文"
                }),
            )
            .await
            .unwrap();
            assert_eq!(result["isError"], is_error, "{}", tool_text(&result));
        }
    }

    /// 本文のない投稿タイプ（`editor`に対応していない）の投稿も読め、
    /// 空の本文としては見せない（#684）
    #[tokio::test]
    async fn test_get_post_of_type_without_content() {
        let mut product = product_json();
        let object = product.as_object_mut().unwrap();
        object.remove("content");
        object.remove("title");
        let post: WordPressPost = serde_json::from_value(product.clone()).unwrap();
        assert!(post.content.is_none());
        assert_eq!(post.title.rendered, "");
        // 本文のないまま書き出しても、`content`を含めない
        assert!(serde_json::to_value(&post)
            .unwrap()
            .get("content")
            .is_none());

        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/types/product",
                "200 OK",
                product_type_json(),
            ),
            ("/wp-json/wp/v2/products/21", "200 OK", product.to_string()),
            (
                "/wp-json/wp/v2/taxonomies?type=product",
                "200 OK",
                r#"{"product_cat":{"rest_base":"product_cat"}}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/categories",
                "200 OK\r\nX-WP-TotalPages: 1",
                "[]".to_string(),
            ),
            (
                "/wp-json/wp/v2/tags",
                "200 OK\r\nX-WP-TotalPages: 1",
                "[]".to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"post_id": 21, "post_type": "product"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("Note: This post type has no content field"),
            "{text}"
        );
        assert!(text.ends_with("Content:\n(none)"), "{text}");
    }

    /// `create_advanced_post`の`excerpt`は、スキーマから送る本文まで通す
    /// （#759。`draft_post`のプロンプトが抜粋を書かせる）
    #[tokio::test]
    async fn test_create_advanced_post_sends_excerpt() {
        let body = advanced_post_body(PostCreateParams {
            excerpt: Some("短い要約".to_string()),
            ..Default::default()
        });
        assert_eq!(body["excerpt"], "短い要約");
        let body = advanced_post_body(PostCreateParams::default());
        assert!(body.get("excerpt").is_none(), "{body}");

        let (base_url, captured) = spawn_body_capturing_server(post_response_json("t")).await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({"title": "t", "content": "c", "excerpt": "短い要約"}),
        )
        .await
        .unwrap();
        let result = call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({"title": "t", "content": "c", "excerpt": 1}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("excerpt")),
            "{result:?}"
        );
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(sent["excerpt"], "短い要約");

        let tools = handler.list_tools().await.unwrap();
        let tool = tools
            .iter()
            .find(|tool| tool.name == "create_post")
            .unwrap();
        assert!(tool.input_schema["properties"]["excerpt"].is_object());
    }

    /// `set_featured_image`は、応答の`featured_media`を要求したIDと照らし
    /// 合わせる（#759。無いメディアのIDでも成功と報告していた）
    #[tokio::test]
    async fn test_set_featured_image_checks_the_response() {
        let post_with_media = |media: u64| {
            let mut post: serde_json::Value =
                serde_json::from_str(&post_response_json("t")).unwrap();
            post["featured_media"] = serde_json::json!(media);
            post["link"] = serde_json::json!("https://example.com/?p=7");
            post.to_string()
        };
        let args = serde_json::json!({"post_id": 7, "media_id": 42});

        let (base_url, _) = spawn_body_capturing_server(post_with_media(0)).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(&handler, "set_featured_image", args.clone())
            .await
            .unwrap();
        assert_eq!(result["isError"], true);
        let text = tool_text(&result);
        assert!(text.contains("did not set media 42"), "{text}");

        let (base_url, _) = spawn_body_capturing_server(post_with_media(42)).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(&handler, "set_featured_image", args)
            .await
            .unwrap();
        assert_eq!(result["isError"], false);
        assert!(
            tool_text(&result).starts_with("Set featured image 42 for post 7"),
            "{}",
            tool_text(&result)
        );
    }

    /// 抜粋に対応しない投稿タイプ（`excerpt`の無い独自の投稿タイプ）では、
    /// WordPressは抜粋を黙って捨て、応答にも`excerpt`が無い。作ったことと、
    /// 抜粋は保存されていないことを伝える（PR #763のレビュー。固定ページは
    /// RESTで抜粋を受け付けるので当たらない。ここでは、応答に`excerpt`の無い
    /// ことだけを再現する）
    #[tokio::test]
    async fn test_create_advanced_post_reports_unsaved_excerpt() {
        let args = serde_json::json!({
            "title": "t", "content": "c", "post_type": "page", "excerpt": "要約"
        });
        // 応答に`excerpt`が無い（抜粋に対応しない投稿タイプの応答を再現）
        let (base_url, captured) = spawn_body_capturing_server(post_response_json("t")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(&handler, "create_post", args.clone())
            .await
            .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Created page with ID: 7")
                && text.contains("did not save the excerpt")
                && text.contains("do not create it again"),
            "{text}"
        );
        assert_eq!(result["isError"], false);
        assert_eq!(captured.lock().await.len(), 1);

        // 応答に`excerpt`があれば、注意を添えない
        let mut post: serde_json::Value = serde_json::from_str(&post_response_json("t")).unwrap();
        post["excerpt"] = serde_json::json!({"raw": "要約", "rendered": "<p>要約</p>"});
        let (base_url, _) = spawn_body_capturing_server(post.to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(&handler, "create_post", args).await.unwrap();
        assert!(
            !tool_text(&result).contains("excerpt"),
            "{}",
            tool_text(&result)
        );
    }

    // ---- #876: 一覧・トップページ・埋め込みのツールをまとめる ----

    /// `get_posts`の`post_type`で、固定ページと、投稿と固定ページの全部を読む
    #[tokio::test]
    async fn test_get_posts_lists_pages_and_all() {
        let (base, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/pages", posts_page(&[3])),
            ("/wp-json/wp/v2/posts", posts_page(&[1, 2])),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_posts",
            serde_json::json!({"post_type": "page", "orderby": "menu_order", "per_page": 5}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).starts_with("Found 1 pages"),
            "{}",
            tool_text(&result)
        );
        assert!(captured.lock().await.iter().any(|(request, _)| request
            .starts_with("GET /wp-json/wp/v2/pages?per_page=5&page=1")
            && request.contains("orderby=menu_order")));

        let result = call_tool_with(
            &handler,
            "get_posts",
            serde_json::json!({"post_type": "all"}),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).starts_with("Found 2 posts and 1 pages:\nPosts:\n"),
            "{}",
            tool_text(&result)
        );
        // 前の版の名前
        let result = call_tool_with(
            &handler,
            "get_all_content",
            serde_json::json!({"search": "x"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&result).starts_with("Found 2 posts and 1 pages"));
        assert!(tool_text(&result).ends_with("Use get_posts instead, with post_type 'all'"));
        let result = call_tool_with(&handler, "get_pages", serde_json::json!({"search": "x"}))
            .await
            .unwrap();
        assert!(tool_text(&result).starts_with("Found 1 pages"));
        // 前の版のget_pagesと同じく、カテゴリー・タグの絞り込みは断る
        let result = call_tool_with(
            &handler,
            "get_pages",
            serde_json::json!({"categories": [1]}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("pages have no")),
            "{result:?}"
        );

        for (args, message) in [
            (
                serde_json::json!({"post_type": "all", "search": "x"}),
                "takes no other arguments (not search)",
            ),
            (
                serde_json::json!({"post_type": "page", "tags": [1]}),
                "pages have no tags",
            ),
            (
                serde_json::json!({"orderby": "menu_order"}),
                "orderby must be one of",
            ),
        ] {
            let result = call_tool_with(&handler, "get_posts", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{args}: {result:?}"
            );
        }
    }

    /// `set_front_page`は、固定ページか最新の投稿かを選ぶ
    #[tokio::test]
    async fn test_set_front_page_chooses_page_or_posts() {
        let settings = serde_json::json!({"show_on_front": "page"}).to_string();
        let (base, captured) =
            spawn_routing_capturing_server(vec![("/wp-json/wp/v2/settings", settings)]).await;
        let handler = handler_for_local_server(base);
        for (tool, args, expected_body, expected_text) in [
            (
                "set_front_page",
                serde_json::json!({"page_id": 9}),
                serde_json::json!({"show_on_front": "page", "page_on_front": 9}),
                "Front page set to static page ID: 9 (Show on front: page)",
            ),
            (
                "set_front_page",
                serde_json::json!({"show": "posts", "posts_page_id": 4}),
                serde_json::json!({"show_on_front": "posts", "page_for_posts": 4}),
                "Front page set to latest posts (Posts page ID: 4)",
            ),
            (
                "set_front_page_to_posts",
                serde_json::json!({"page_id": 9}),
                serde_json::json!({"show_on_front": "posts"}),
                "Front page set to latest posts",
            ),
            // 0は、投稿の一覧のページの割り当てを外す（v0.32.0と同じ。#909）
            (
                "set_front_page_to_posts",
                serde_json::json!({"posts_page_id": 0}),
                serde_json::json!({"show_on_front": "posts", "page_for_posts": 0}),
                "Front page set to latest posts (no posts page)",
            ),
            (
                "set_front_page",
                serde_json::json!({"show": "posts", "posts_page_id": 0}),
                serde_json::json!({"show_on_front": "posts", "page_for_posts": 0}),
                "Front page set to latest posts (no posts page)",
            ),
        ] {
            captured.lock().await.clear();
            let result = call_tool_with(&handler, tool, args).await.unwrap();
            assert!(
                tool_text(&result).starts_with(expected_text),
                "{}",
                tool_text(&result)
            );
            let sent: serde_json::Value =
                serde_json::from_str(&captured.lock().await.last().unwrap().1).unwrap();
            assert_eq!(sent, expected_body, "{tool}");
        }
        for (args, message) in [
            (serde_json::json!({}), "Missing page_id"),
            (serde_json::json!({"show": "page"}), "Missing page_id"),
            (
                serde_json::json!({"show": "posts", "page_id": 9}),
                "page_id is used only with show 'page'",
            ),
            (
                serde_json::json!({"page_id": 9, "posts_page_id": 4}),
                "posts_page_id is used only with show 'posts'",
            ),
            (serde_json::json!({"show": "blog"}), "show must be"),
            (
                serde_json::json!({"page_id": 9, "posts_page_id": 0}),
                "posts_page_id is used only with show 'posts'",
            ),
            (
                serde_json::json!({"show": "posts", "posts_page_id": "4"}),
                "posts_page_id must be a positive integer",
            ),
        ] {
            captured.lock().await.clear();
            let result = call_tool_with(&handler, "set_front_page", args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{args}: {result:?}"
            );
            assert!(captured.lock().await.is_empty());
        }
    }

    /// `create_post`は、本文の後ろに動画・SNSを埋め込み、埋め込まなかった
    /// URLを知らせる。Markdownの本文の後ろにも足す
    #[tokio::test]
    async fn test_create_post_embeds_urls() {
        let (base_url, captured) = spawn_body_capturing_server(post_response_json("hello")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({
                "title": "t",
                "content": "本文",
                "content_format": "markdown",
                "youtube_urls": ["https://youtu.be/dQw4w9WgXcQ", "https://vimeo.com/1"],
                "social_urls": ["https://x.com/user/status/1"]
            }),
        )
        .await
        .unwrap();
        assert!(
            tool_text(&result).ends_with("\nNot embedded (unsupported URL): https://vimeo.com/1"),
            "{}",
            tool_text(&result)
        );
        let sent: serde_json::Value = serde_json::from_str(&captured.lock().await[0]).unwrap();
        let content = sent["content"].as_str().unwrap();
        assert!(
            content.starts_with(
                "<!-- wp:paragraph -->\n<p>本文</p>\n<!-- /wp:paragraph -->\n\n<iframe"
            ),
            "{content}"
        );
        assert!(
            content.contains("youtube.com/embed/dQw4w9WgXcQ"),
            "{content}"
        );
        assert!(
            content.ends_with("\n\nhttps://x.com/user/status/1"),
            "{content}"
        );

        // 前の版のcreate_advanced_postは、埋め込みの引数を読まなかった
        captured.lock().await.clear();
        call_tool_with(
            &handler,
            "create_advanced_post",
            serde_json::json!({"title": "t", "content": "c", "youtube_urls": ["https://youtu.be/dQw4w9WgXcQ"]}),
        )
        .await
        .unwrap();
        let sent: serde_json::Value = serde_json::from_str(&captured.lock().await[0]).unwrap();
        assert_eq!(sent["content"], "c");

        let result = call_tool_with(
            &handler,
            "create_post",
            serde_json::json!({"title": "t", "content": "c", "youtube_urls": "https://youtu.be/x"}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("youtube_urls must be an array")),
            "{result:?}"
        );
    }

    /// まとめた後のツールの数（#876）
    #[tokio::test]
    async fn test_wordpress_tool_count() {
        let tools = rate_limited_handler(RateLimitConfig::default())
            .list_tools()
            .await
            .unwrap();
        // 33個目は`check_social_preview`（#836）、34個目は`check_post_structure`（#783）
        // 35〜37個目は、Abilities APIの`get_abilities`・`get_ability_result`・
        // `run_ability`（#885）。38・39個目は、汎用のRESTツール（#788）
        // 40〜45個目は、サイト内検索・プラグインとテーマの一覧・再利用ブロック・
        // ブロックパターン（#786）、46〜50個目はメニュー（#786）。51〜55個目は、運用の小さな
        // 道具（コメントの一括処理・サイトヘルス・投稿者・使われていないメディア・
        // Markdownの書き出し。#814）。56個目は、ページの表示の速さを測る
        // `measure_page_speed`（#838）
        assert_eq!(tools.len(), 56);
        for old in [
            "get_categories",
            "get_tags",
            "create_category",
            "update_category",
            "delete_category",
            "create_tag",
            "update_tag",
            "delete_tag",
            "get_pages",
            "get_all_content",
            "set_front_page_to_posts",
            "create_post_with_embeds",
        ] {
            assert!(tools.iter().all(|t| t.name != old), "{old}");
            let current = current_tool_name(old).unwrap();
            assert!(
                tools.iter().any(|t| t.name == current),
                "{old} -> {current}"
            );
        }
    }
}
