//! メディアのツール

use super::*;

/// `DELETE /wp/v2/media/{id}`の応答。`force=true`（完全削除）では
/// `{"deleted": true, "previous": {...}}`の形で削除前のメディアが返り、
/// ゴミ箱への移動（対応しているサイトのみ）ではメディアそのものが返る。
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum DeleteMediaResponse {
    Deleted {
        #[allow(dead_code)]
        deleted: bool,
        previous: WordPressMedia,
    },
    Trashed(WordPressMedia),
}

impl WordPressHandler {
    /// Upload media file to WordPress
    ///
    /// `multipart/form-data`（フィールド名`file`）で送信する。WordPressは
    /// この経路（`$_FILES`）ではUTF-8のファイル名をそのまま受け付けるため、
    /// 日本語等のファイル名もサニタイズせず渡してよい（以前の生バイナリ+
    /// `Content-Disposition`方式では、WordPress互換にするため非ASCII文字を
    /// `_`に置き換えていたが、その結果タイトルが空になり`unnamed-file`に
    /// なってしまっていた）。あわせて`title`フィールドにファイル名から
    /// 拡張子を除いた部分を渡し、メディアのタイトルが`unnamed-file`に
    /// ならないようにする。
    pub async fn upload_media(
        &self,
        file_data: &[u8],
        filename: &str,
        mime_type: &str,
    ) -> Result<WordPressMedia, McpError> {
        let mime_type = validate_upload(file_data, filename, mime_type)?;

        let url = format!("{}/wp-json/wp/v2/media", self.base_url);
        let title = filename_stem(filename).to_string();

        info!(
            "Uploading media file: {} ({})",
            truncate_chars_with_ellipsis(filename, MAX_ECHOED_INPUT_CHARS),
            mime_type
        );

        self.execute_request_with_retry_rebuilding(|| {
            let part = reqwest::multipart::Part::bytes(file_data.to_vec())
                .file_name(filename.to_string())
                .mime_str(mime_type)
                .expect("ALLOWED_UPLOADS contains only valid MIME types");
            let form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("title", title.clone());

            let mut request = self.client.post(&url).multipart(form);
            if let (Some(username), Some(password)) = (&self.username, &self.password) {
                request = request.basic_auth(username, Some(password));
            }
            request
        })
        .await
    }

    /// Get all media files
    /// 戻り値の`u64`はWordPressが`X-WP-Total`で報告する総件数
    /// （`items.len()`と一致するはず — 一致すれば全件取得できている
    /// ことの確認材料になる）。
    pub async fn get_media(&self) -> Result<(Vec<WordPressMedia>, u64), McpError> {
        info!(
            "Fetching WordPress media from: {}/wp-json/wp/v2/media",
            self.base_url
        );
        self.fetch_all_pages(|page| {
            format!(
                "{}/wp-json/wp/v2/media?per_page=100&page={}",
                self.base_url, page
            )
        })
        .await
    }

    /// 画像だけの一覧（`media_type=image`。#783）
    pub(super) async fn get_image_media(&self) -> Result<(Vec<WordPressMedia>, u64), McpError> {
        self.fetch_all_pages(|page| {
            format!(
                "{}/wp-json/wp/v2/media?media_type=image&per_page=100&page={}",
                self.base_url, page
            )
        })
        .await
    }

    /// Get a single media file by ID
    pub async fn get_media_item(&self, media_id: u64) -> Result<WordPressMedia, McpError> {
        let url = format!("{}/wp-json/wp/v2/media/{}", self.base_url, media_id);

        let mut request = self.client.get(&url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!("Fetching WordPress media item: {}", media_id);
        self.execute_request_with_retry(request).await
    }

    /// Update media item (title, alt text, caption, description)
    pub async fn update_media(
        &self,
        media_id: u64,
        params: MediaUpdateParams,
    ) -> Result<WordPressMedia, McpError> {
        let url = format!("{}/wp-json/wp/v2/media/{}", self.base_url, media_id);

        info!("Updating WordPress media: {}", media_id);

        let mut update_data = serde_json::Map::new();

        if let Some(title) = params.title {
            update_data.insert("title".to_string(), serde_json::Value::String(title));
        }

        if let Some(alt_text) = params.alt_text {
            update_data.insert("alt_text".to_string(), serde_json::Value::String(alt_text));
        }

        if let Some(caption) = params.caption {
            update_data.insert("caption".to_string(), serde_json::Value::String(caption));
        }

        if let Some(description) = params.description {
            update_data.insert(
                "description".to_string(),
                serde_json::Value::String(description),
            );
        }

        if let Some(post_id) = params.post {
            update_data.insert(
                "post".to_string(),
                serde_json::Value::Number(serde_json::Number::from(post_id)),
            );
        }

        let mut request = self.client.put(&url).json(&update_data);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        self.execute_request_with_retry(request).await
    }

    /// Delete a media file
    pub async fn delete_media(
        &self,
        media_id: u64,
        force: Option<bool>,
    ) -> Result<WordPressMedia, McpError> {
        let force_delete = force.unwrap_or(false);
        let url = if force_delete {
            format!(
                "{}/wp-json/wp/v2/media/{}?force=true",
                self.base_url, media_id
            )
        } else {
            format!("{}/wp-json/wp/v2/media/{}", self.base_url, media_id)
        };

        let mut request = self.client.delete(&url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        info!(
            "Deleting WordPress media: {} (force: {})",
            media_id, force_delete
        );
        let response: DeleteMediaResponse = self.execute_request_with_retry(request).await?;
        Ok(match response {
            DeleteMediaResponse::Deleted { previous, .. } => previous,
            DeleteMediaResponse::Trashed(media) => media,
        })
    }

    /// 画像のURLのうち、このサイトのメディアライブラリのファイルを探す
    /// （Markdownの画像をメディアのIDと結び付ける、#875）。探すのは
    /// サイトと同じホストのURLだけで、多くても`MAX_MEDIA_IMAGE_LOOKUPS`個。
    /// 見つからない・探せない（権限が無い・通信の失敗等）画像は、結果に
    /// 入れない（URLのまま入れる）。
    ///
    /// 記事の保存を待たせすぎないよう、同時に送る問い合わせは
    /// `MEDIA_IMAGE_LOOKUP_CONCURRENCY`個まで、再送はせず、全体で
    /// `MEDIA_IMAGE_LOOKUP_TIMEOUT`を超えたら、そこまでに見つかった分だけを
    /// 使う（PR #880のレビュー）
    pub(super) async fn find_media_images(&self, urls: &[String]) -> MediaImages {
        self.find_media_images_within(urls, MEDIA_IMAGE_LOOKUP_TIMEOUT)
            .await
    }

    /// `find_media_images`と同じ。全体で`timeout`を超えたら打ち切る
    async fn find_media_images_within(&self, urls: &[String], timeout: Duration) -> MediaImages {
        use futures::StreamExt;

        let candidates: Vec<&String> = urls
            .iter()
            .filter(|url| is_same_host(url, &self.base_url))
            .take(MAX_MEDIA_IMAGE_LOOKUPS)
            .collect();
        // 問い合わせの型を先に決めて箱に入れる（ストリームの中のクロージャーの
        // ままでは、`call_tool`の`Send`の推論が通らない）
        type Lookup<'f> = std::pin::Pin<
            Box<dyn std::future::Future<Output = (&'f String, Option<MediaImage>)> + Send + 'f>,
        >;
        let futures: Vec<Lookup<'_>> = candidates
            .into_iter()
            .map(|url| -> Lookup<'_> {
                Box::pin(async move { (url, self.find_media_image(url).await) })
            })
            .collect();
        let mut lookups =
            futures::stream::iter(futures).buffer_unordered(MEDIA_IMAGE_LOOKUP_CONCURRENCY);
        let deadline = tokio::time::Instant::now() + timeout;
        let mut found = MediaImages::new();
        loop {
            match tokio::time::timeout_at(deadline, lookups.next()).await {
                Ok(Some((url, Some(media)))) => {
                    found.insert(url.clone(), media);
                }
                Ok(Some((_, None))) => {}
                Ok(None) => break,
                Err(_) => {
                    debug!("Stopped looking up the media of images: it took too long");
                    break;
                }
            }
        }
        found
    }

    /// 画像のURLのメディアを探す。ファイル名の語でメディアを検索し、
    /// 元のファイルか大きさ違いのファイルのURLが同じものを選ぶ
    async fn find_media_image(&self, url: &str) -> Option<MediaImage> {
        let words = media_search_words(url)?;
        let mut search = url::Url::parse(&format!("{}/wp-json/wp/v2/media", self.base_url)).ok()?;
        search
            .query_pairs_mut()
            .append_pair("search", &words)
            .append_pair("media_type", "image")
            .append_pair("per_page", "100")
            .append_pair("_fields", "id,source_url,media_details");
        let mut request = self.client.get(search.as_str());
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        // 見つからなくてもURLのまま入れるだけなので、再送しない
        match self
            .execute_request_once::<Vec<serde_json::Value>>(request)
            .await
        {
            Ok(items) => media_image_for_url(&items, url),
            Err(e) => {
                debug!("Could not look up the media of an image: {}", e);
                None
            }
        }
    }
}

/// Markdownの画像のうち、メディアを探す数の上限（#875）。本文1つの変換で
/// 送る問い合わせが多くなりすぎないように
const MAX_MEDIA_IMAGE_LOOKUPS: usize = 20;

/// メディアを探す問い合わせを、同時に送る数（PR #880のレビュー）
const MEDIA_IMAGE_LOOKUP_CONCURRENCY: usize = 4;

/// メディアを探すのにかける時間の上限（全体、PR #880のレビュー）。超えたら、
/// 残りの画像はURLのまま入れる
const MEDIA_IMAGE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// `url`が、サイト（`base_url`）と同じホストのhttp(s)のURLか
fn is_same_host(url: &str, base_url: &str) -> bool {
    let (Ok(url), Ok(base)) = (url::Url::parse(url), url::Url::parse(base_url)) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.host_str() == base.host_str()
}

/// 画像のURLのファイル名から、メディアを検索する語を作る。拡張子と、
/// WordPressが付ける大きさ違い（`-300x200`）・縮小（`-scaled`）・回転
/// （`-rotated`）の印を除き、`-`・`_`で区切る（アップロードしたときの
/// タイトルが、`-`の代わりに空白を使っていても見つかるように）
fn media_search_words(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let name = parsed.path_segments()?.next_back()?;
    let name = percent_decode(name);
    let mut stem = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(stem, _)| stem);
    if let Some((rest, size)) = stem.rsplit_once('-') {
        if size
            .split_once('x')
            .is_some_and(|(w, h)| is_digits(w) && is_digits(h))
        {
            stem = rest;
        }
    }
    for suffix in ["-scaled", "-rotated"] {
        stem = stem.strip_suffix(suffix).unwrap_or(stem);
    }
    let words: Vec<&str> = stem
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// URLのパスの`%XX`を戻す（日本語等のファイル名）
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                decoded.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// 検索したメディア（`id`・`source_url`・`media_details`）から、`url`の
/// ファイルのメディアと大きさを選ぶ。元のファイルなら`full`、大きさ違いの
/// ファイルなら、その大きさの名前
fn media_image_for_url(items: &[serde_json::Value], url: &str) -> Option<MediaImage> {
    items.iter().find_map(|item| {
        let id = item.get("id")?.as_u64()?;
        if item.get("source_url").and_then(|v| v.as_str()) == Some(url) {
            return Some(MediaImage {
                id,
                size_slug: "full".to_string(),
            });
        }
        let sizes = item.get("media_details")?.get("sizes")?.as_object()?;
        sizes.iter().find_map(|(name, size)| {
            let is_slug = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            (is_slug && size.get("source_url").and_then(|v| v.as_str()) == Some(url)).then(|| {
                MediaImage {
                    id,
                    size_slug: name.clone(),
                }
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    /// upload_mediaが日本語ファイル名でも`multipart::Part`/`Form`の構築に
    /// 失敗しない（パニックしない）ことを確認する回帰テスト。以前の
    /// 生バイナリ+`Content-Disposition`方式は`try_clone()`できないという
    /// 別の不具合を踏んでいたが、今回の不具合（日本語ファイル名が
    /// `unnamed-file`になる）はASCIIへのサニタイズが原因だったため、
    /// `multipart::Form`に切り替えた現在の実装ではサニタイズ自体を行わず
    /// 元のファイル名をそのまま`file_name()`に渡せることを確認する。
    #[test]
    fn test_upload_media_builds_multipart_form_with_non_ascii_filename() {
        let file_data: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47]; // PNGマジックナンバー
        let filename = "テスト画像.png";
        let mime_type = "image/png";

        let part = reqwest::multipart::Part::bytes(file_data)
            .file_name(filename.to_string())
            .mime_str(mime_type)
            .expect("valid mime_type must build a Part");
        let _form = reqwest::multipart::Form::new()
            .part("file", part)
            .text("title", filename_stem(filename).to_string());
    }

    #[tokio::test]
    async fn test_upload_media_runs_validation_before_network() {
        // upload_media自体が検証を通すこと（到達不能なダミーURLに対して
        // ネットワークI/Oが発生する前に拒否されること）を確認する
        let handler = rate_limited_handler(RateLimitConfig::default());

        let result = handler
            .upload_media(b"#!/bin/sh", "x.sh", "application/x-sh")
            .await;

        assert!(matches!(result, Err(McpError::InvalidParams(_))));
    }

    /// 許可フォルダの外を指したエラーに、stdioのときだけ許可フォルダを出す
    /// （#819）。既定（HTTP・WebSocket）では出さない
    #[tokio::test]
    async fn test_upload_media_file_path_error_lists_dirs_only_when_asked() {
        let root = tempfile::tempdir().unwrap();
        let allowed = root.path().join("allowed");
        let outside = root.path().join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("photo.png"), PNG_HEADER).unwrap();
        let outside_arg = serde_json::json!(outside.join("photo.png").to_string_lossy());
        let shown = display_dir(&std::fs::canonicalize(&allowed).unwrap());

        // 既定: フォルダを出さない
        let handler = handler_with_upload_dirs(&[allowed.as_path()]);
        let msg = invalid_params_message(
            call_upload(&handler, &[("file_path", outside_arg.clone())]).await,
        );
        assert_eq!(msg, UPLOAD_PATH_NOT_ALLOWED);

        // stdio: 許可フォルダと次の手を出す。無いファイルでも同じ文
        let handler =
            handler_with_upload_dirs(&[allowed.as_path()]).with_upload_dirs_in_errors(true);
        for path in [outside.join("photo.png"), allowed.join("missing.png")] {
            let msg = invalid_params_message(
                call_upload(
                    &handler,
                    &[("file_path", serde_json::json!(path.to_string_lossy()))],
                )
                .await,
            );
            assert!(msg.starts_with(UPLOAD_PATH_NOT_ALLOWED), "got: {msg}");
            assert!(msg.contains(&shown), "got: {msg}");
            assert!(
                msg.contains("Copy the file into one of these folders"),
                "got: {msg}"
            );
        }
        // 相対パス等、ほかのエラーは変えない
        let msg = invalid_params_message(
            call_upload(&handler, &[("file_path", serde_json::json!("photo.png"))]).await,
        );
        assert_eq!(msg, "file_path must be an absolute path");
    }

    #[tokio::test]
    async fn test_upload_media_file_path_argument_validation() {
        let dir = tempfile::tempdir().unwrap();
        let fake_png = dir.path().join("fake.png");
        std::fs::write(&fake_png, b"this is not a png").unwrap();
        let handler = handler_with_upload_dirs(&[dir.path()]);
        let fake_png_arg = serde_json::json!(fake_png.to_string_lossy());

        // 拡張子だけ.pngのテキストは、中身の検証で拒否される
        let msg = invalid_params_message(
            call_upload(&handler, &[("file_path", fake_png_arg.clone())]).await,
        );
        assert!(
            msg.contains("does not match declared mime_type"),
            "got: {}",
            msg
        );

        // file_dataとfile_pathの同時指定・どちらも無し
        let msg = invalid_params_message(
            call_upload(
                &handler,
                &[
                    ("file_path", fake_png_arg),
                    ("file_data", serde_json::json!("AAAA")),
                ],
            )
            .await,
        );
        assert!(msg.contains("not both"), "got: {}", msg);
        let msg = invalid_params_message(call_upload(&handler, &[]).await);
        assert!(
            msg.contains("Missing file_data or file_path"),
            "got: {}",
            msg
        );

        // 拡張子からMIMEタイプを決められないファイル
        let env_file = dir.path().join("x.env");
        std::fs::write(&env_file, b"SECRET=1").unwrap();
        let msg = invalid_params_message(
            call_upload(
                &handler,
                &[("file_path", serde_json::json!(env_file.to_string_lossy()))],
            )
            .await,
        );
        assert!(msg.contains("Cannot determine mime_type"), "got: {}", msg);

        // upload_allowed_dirs未設定のハンドラーではfile_path自体が無効
        let disabled = handler_with_upload_dirs(&[]);
        let msg = invalid_params_message(
            call_upload(
                &disabled,
                &[("file_path", serde_json::json!(fake_png.to_string_lossy()))],
            )
            .await,
        );
        assert!(msg.contains("file_path is disabled"), "got: {}", msg);
    }

    #[tokio::test]
    async fn test_delete_media_force_parses_deleted_previous_response() {
        // force=trueの応答は{deleted, previous}の形。解析でき、再送しないこと
        let body = serde_json::json!({"deleted": true, "previous": sample_media_json(383)});
        let (base_url, count) = spawn_fixed_response_server("200 OK", body.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let media = handler.delete_media(383, Some(true)).await.unwrap();
        assert_eq!(media.id, Some(383));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_delete_media_trash_response_still_parses() {
        // ゴミ箱移動に対応したサイトでは、メディアそのものが返る
        let body = sample_media_json(7);
        let (base_url, _) = spawn_fixed_response_server("200 OK", body.to_string()).await;
        let handler = handler_for_local_server(base_url);

        let media = handler.delete_media(7, None).await.unwrap();
        assert_eq!(media.id, Some(7));
    }

    #[tokio::test]
    async fn test_call_tool_rejects_oversized_base64_before_decoding() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let mut args = HashMap::new();
        args.insert(
            "file_data".to_string(),
            serde_json::json!("A".repeat(MAX_UPLOAD_BASE64_LEN + 4)),
        );
        args.insert("filename".to_string(), serde_json::json!("big.png"));
        args.insert("mime_type".to_string(), serde_json::json!("image/png"));

        let result = handler
            .call_tool(ToolCallParams {
                name: "upload_media".to_string(),
                arguments: Some(args),
            })
            .await;

        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("too large")),
            "got: {:?}",
            result
        );
    }

    /// 画像のURLのファイル名から、メディアを検索する語を作る（#875）
    #[test]
    fn test_media_search_words() {
        let words = |url: &str| media_search_words(url);
        assert_eq!(
            words("https://example.com/wp-content/uploads/2026/12/my-cat_photo-300x200.jpg"),
            Some("my cat photo".to_string())
        );
        assert_eq!(
            words("https://example.com/wp-content/uploads/big-scaled.jpg"),
            Some("big".to_string())
        );
        assert_eq!(
            words("https://example.com/wp-content/uploads/%E7%8C%AB-1024x768.png"),
            Some("猫".to_string())
        );
        // 大きさの印ではない数字は残す
        assert_eq!(
            words("https://example.com/uploads/photo-2026.png"),
            Some("photo 2026".to_string())
        );
        assert_eq!(words("https://example.com/"), None);
        assert_eq!(words("not a url"), None);
    }

    #[test]
    fn test_percent_decode() {
        assert_eq!(percent_decode("a%20b%E7%8C%AB"), "a b猫");
        // 途中で切れた・16進数でない`%`は、そのまま
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn test_is_same_host() {
        let base = "https://example.com/blog";
        assert!(is_same_host(
            "https://example.com/wp-content/uploads/a.png",
            base
        ));
        assert!(is_same_host("http://EXAMPLE.com/a.png", base));
        assert!(!is_same_host("https://cdn.example.com/a.png", base));
        assert!(!is_same_host("/wp-content/uploads/a.png", base));
        assert!(!is_same_host("data:image/png;base64,AAAA", base));
    }

    /// 元のファイルなら`full`、大きさ違いのファイルなら、その大きさの名前。
    /// URLが同じものだけを選ぶ（#875）
    #[test]
    fn test_media_image_for_url() {
        let items = vec![
            serde_json::json!({"id": 1, "source_url": "https://example.com/u/cat-2.jpg"}),
            serde_json::json!({
                "id": 2,
                "source_url": "https://example.com/u/cat.jpg",
                "media_details": {"sizes": {
                    "medium": {"source_url": "https://example.com/u/cat-300x200.jpg"},
                    "bad name": {"source_url": "https://example.com/u/cat-10x10.jpg"}
                }}
            }),
        ];
        let image = |url: &str| media_image_for_url(&items, url);
        assert_eq!(
            image("https://example.com/u/cat.jpg"),
            Some(MediaImage {
                id: 2,
                size_slug: "full".to_string()
            })
        );
        assert_eq!(
            image("https://example.com/u/cat-300x200.jpg"),
            Some(MediaImage {
                id: 2,
                size_slug: "medium".to_string()
            })
        );
        // 大きさの名前に使えない文字があれば、結び付けない
        assert_eq!(image("https://example.com/u/cat-10x10.jpg"), None);
        assert_eq!(image("https://example.com/u/dog.jpg"), None);
    }

    /// Markdownの画像のうち、サイトのメディアライブラリのファイルにIDを
    /// 付ける。ほかのホストの画像は探さず、探せなかった画像はURLのまま
    /// （#875）
    #[tokio::test]
    async fn test_convert_content_links_media_library_images() {
        // `{base_url}`は、サーバーが自分のURLに置き換える
        let body = serde_json::json!([{
            "id": 7,
            "source_url": "{base_url}/wp-content/uploads/cat.jpg",
            "media_details": {"sizes": {"medium": {
                "source_url": "{base_url}/wp-content/uploads/cat-300x200.jpg"
            }}}
        }])
        .to_string();
        let base_url = spawn_routing_server(vec![
            ("/wp-json/wp/v2/media?search=cat&", "200 OK", body),
            ("/wp-json/wp/v2/media", "200 OK", "[]".to_string()),
        ])
        .await;
        let found = format!("{base_url}/wp-content/uploads/cat-300x200.jpg");
        let missing = format!("{base_url}/wp-content/uploads/dog.jpg");
        let handler = handler_for_local_server(base_url);
        let content = handler
            .convert_content(
                ContentFormat::Markdown,
                &format!(
                    "![猫]({found})\n\n![犬]({missing})\n\n![外](https://other.example/a.png)"
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            content,
            format!(
                "<!-- wp:image {{\"id\":7,\"sizeSlug\":\"medium\"}} -->\n<figure class=\"wp-block-image size-medium\"><img src=\"{found}\" alt=\"猫\" class=\"wp-image-7\"/></figure>\n<!-- /wp:image -->\n\n\
                 <!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"{missing}\" alt=\"犬\"/></figure>\n<!-- /wp:image -->\n\n\
                 <!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"https://other.example/a.png\" alt=\"外\"/></figure>\n<!-- /wp:image -->"
            )
        );
    }

    /// 変換できない本文は、メディアを探す前に断る（問い合わせを送らない）
    #[tokio::test]
    async fn test_convert_content_refuses_before_lookup() {
        let (base_url, count) = spawn_silent_server().await;
        let handler = handler_with_timeout(base_url.clone(), Duration::from_millis(200));
        let result = handler
            .convert_content(
                ContentFormat::Markdown,
                &format!("![猫]({base_url}/wp-content/uploads/cat.jpg)\n\n<!-- wp:x -->"),
            )
            .await;
        assert!(matches!(result, Err(McpError::InvalidParams(_))));
        assert_eq!(request_count(&count), 0);
    }

    /// 探せない（権限が無い等）ときも、変換は失敗させず、URLのまま入れる
    #[tokio::test]
    async fn test_convert_content_keeps_url_when_lookup_fails() {
        let base_url = spawn_routing_server(vec![(
            "/wp-json/wp/v2/media",
            "403 Forbidden",
            r#"{"code":"rest_forbidden","message":"no"}"#.to_string(),
        )])
        .await;
        let image = format!("{base_url}/wp-content/uploads/cat.jpg");
        let handler = handler_for_local_server(base_url);
        let content = handler
            .convert_content(ContentFormat::Markdown, &format!("![猫]({image})"))
            .await
            .unwrap();
        assert_eq!(
            content,
            format!("<!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"{image}\" alt=\"猫\"/></figure>\n<!-- /wp:image -->")
        );
    }

    /// メディアを探す問い合わせは再送しない（PR #880のレビュー）
    #[tokio::test]
    async fn test_media_lookup_is_not_resent() {
        let (base_url, count) =
            spawn_fixed_response_server("503 Service Unavailable", "{}".to_string()).await;
        let handler = handler_for_local_server(base_url.clone());
        let found = handler
            .find_media_images(&[format!("{base_url}/wp-content/uploads/cat.jpg")])
            .await;
        assert!(found.is_empty());
        assert_eq!(request_count(&count), 1);
    }

    /// 全体の時間の上限を超えたら打ち切り、URLのまま入れる（PR #880のレビュー）
    #[tokio::test]
    async fn test_media_lookup_stops_at_the_deadline() {
        let (base_url, _) = spawn_silent_server().await;
        let handler = handler_for_local_server(base_url.clone());
        let started = std::time::Instant::now();
        let found = handler
            .find_media_images_within(
                &[format!("{base_url}/wp-content/uploads/cat.jpg")],
                Duration::from_millis(200),
            )
            .await;
        assert!(found.is_empty());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// ほかの引数が誤っていれば、メディアを探す前に断る（PR #880のレビュー）
    #[tokio::test]
    async fn test_post_tools_check_arguments_before_media_lookup() {
        let (base_url, count) = spawn_silent_server().await;
        let handler = handler_with_timeout(base_url.clone(), Duration::from_millis(200));
        let content = format!("![猫]({base_url}/wp-content/uploads/cat.jpg)");
        for (tool, args) in [
            (
                "create_post",
                serde_json::json!({"title": "t", "content": content, "content_format": "markdown", "excerpt": 1}),
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 7, "content": content, "content_format": "markdown", "excerpt": 1}),
            ),
            // 日付の無い`future`と、投稿タイプの名前でないもの（PR #880の
            // 2回目のレビュー）
            (
                "create_post",
                serde_json::json!({"title": "t", "content": content, "content_format": "markdown", "status": "future"}),
            ),
            (
                "create_post",
                serde_json::json!({"title": "t", "content": content, "content_format": "markdown", "post_type": "../users"}),
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 7, "content": content, "content_format": "markdown", "post_type": "../users"}),
            ),
        ] {
            let result = call_tool_with(&handler, tool, args).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(_))),
                "{tool}: {result:?}"
            );
        }
        assert_eq!(request_count(&count), 0);
    }

    /// `upload_media`で縮小・WebPへの変換をすると、変えた画像を、拡張子と
    /// MIMEタイプを合わせて送り、結果に大きさを添える（#834）
    #[tokio::test]
    async fn test_upload_media_resizes_and_converts_to_webp() {
        use base64::{engine::general_purpose, Engine as _};
        use image::ImageEncoder;

        let image = image::RgbImage::from_pixel(400, 300, image::Rgb([200, 100, 50]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .write_image(&image, 400, 300, image::ExtendedColorType::Rgb8)
            .unwrap();
        let (base_url, captured) =
            spawn_body_capturing_server(sample_media_json(9).to_string()).await;
        let handler = handler_for_local_server(base_url);
        let result = call_upload(
            &handler,
            &[
                (
                    "file_data",
                    serde_json::json!(general_purpose::STANDARD.encode(&jpeg)),
                ),
                ("filename", serde_json::json!("photo.jpg")),
                ("mime_type", serde_json::json!("image/jpeg")),
                ("max_width", serde_json::json!(200)),
                ("convert_to", serde_json::json!("webp")),
            ],
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("resized from 400x300") && text.contains("to 200x150"),
            "{text}"
        );
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 1);
        assert!(
            bodies[0].contains("filename=\"photo.webp\""),
            "{}",
            &bodies[0][..200.min(bodies[0].len())]
        );
        assert!(bodies[0].contains("Content-Type: image/webp"));
        assert!(bodies[0].contains("WEBPVP8"));
    }

    /// 縮小・変換の引数が誤っていれば、ファイルを読む前に断る（#834）
    #[tokio::test]
    async fn test_upload_media_rejects_bad_image_options() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let msg = invalid_params_message(
            call_upload(
                &handler,
                &[
                    ("file_path", serde_json::json!("/nonexistent/photo.jpg")),
                    ("quality", serde_json::json!(150)),
                ],
            )
            .await,
        );
        assert!(msg.contains("quality"), "{msg}");
        // 画像でないファイルは、縮小・変換しない
        let msg = invalid_params_message(
            call_upload(
                &handler,
                &[
                    ("file_data", serde_json::json!("JVBERi0xLjQK")),
                    ("filename", serde_json::json!("a.pdf")),
                    ("mime_type", serde_json::json!("application/pdf")),
                    ("max_width", serde_json::json!(100)),
                ],
            )
            .await,
        );
        assert!(msg.contains("only with JPEG, PNG and WebP"), "{msg}");
    }
}
