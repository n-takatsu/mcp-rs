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
}
