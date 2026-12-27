//! 接続の確かめ（`check_site`の`connection`）

use super::*;

/// サイトに届いた後に確かめる項目（REST API・サインイン）の印。サイトに
/// 届かなければ、試していないと示す（PR #713のレビュー）
pub(super) fn health_mark_after_reaching_site(
    health: &WordPressHealthCheck,
    ok: bool,
) -> &'static str {
    if ok {
        "✅"
    } else if !health.site_accessible {
        "⏭️ not checked (the site could not be reached)"
    } else {
        "❌"
    }
}

/// サインインの後に確かめる項目（権限・メディア）の印。サインインが
/// 通らなければ、確かめていないと示す（#710。`mcp-rs check`と同じ）。
/// サイトに届かなければ、サインインも試していない（PR #713のレビュー）
pub(super) fn health_mark_after_sign_in(health: &WordPressHealthCheck, ok: bool) -> &'static str {
    if ok {
        "✅"
    } else if !health.site_accessible {
        "⏭️ not checked (the site could not be reached)"
    } else if !health.authentication_valid {
        "⏭️ not checked (the sign-in failed)"
    } else {
        "❌"
    }
}

impl WordPressHandler {
    /// Perform comprehensive health check of WordPress environment
    pub async fn health_check(&self) -> WordPressHealthCheck {
        let mut health = WordPressHealthCheck {
            site_accessible: false,
            rest_api_available: false,
            authentication_valid: false,
            permissions_adequate: false,
            media_upload_possible: false,
            error_details: Vec::new(),
            site_info: None,
            log_destination: crate::logging::current_log_destination()
                .map(|d| d.detailed_status())
                .unwrap_or_else(|| {
                    "not available (file logging disabled or not initialized)".to_string()
                }),
        };

        info!("Starting WordPress health check for: {}", self.base_url);

        // 1. Check site accessibility
        match self.check_site_accessibility().await {
            Ok(site_info) => {
                health.site_accessible = true;
                health.site_info = Some(site_info);
                info!("✅ Site accessibility: OK");
            }
            Err(e) => {
                health
                    .error_details
                    .push(format!("Site accessibility failed: {}", e));
                warn!("❌ Site accessibility: FAILED - {}", e);
                return health; // If site is not accessible, skip other checks
            }
        }

        // 2. Check REST API availability
        // 注意: ここで早期returnしない。後続のチェックは独立しており、
        // このチェックの成否に関わらず実行すべき（互いの偽陰性の連鎖を防ぐ）。
        if let Err(e) = self.check_rest_api().await {
            health
                .error_details
                .push(format!("REST API check failed: {}", e));
            warn!("❌ REST API availability: FAILED - {}", e);
        } else {
            health.rest_api_available = true;
            info!("✅ REST API availability: OK");
        }

        // 3. Check authentication
        if let Err(e) = self.check_authentication().await {
            health
                .error_details
                .push(format!("Authentication failed: {}", e));
            warn!("❌ Authentication: FAILED - {}", e);
        } else {
            health.authentication_valid = true;
            info!("✅ Authentication: OK");
        }
        // サインインできないと、権限・メディアは確かめられない。どちらも
        // 認証の要らない読み取りでも通るので、確かめるとOKに見えてしまう
        // （PR #583で、誤ったパスワードで「権限OK」と出た）
        if !health.authentication_valid {
            return health;
        }

        // 4. Check permissions
        if let Err(e) = self.check_permissions().await {
            health
                .error_details
                .push(format!("Permissions check failed: {}", e));
            warn!("❌ Permissions: FAILED - {}", e);
        } else {
            health.permissions_adequate = true;
            info!("✅ Permissions: OK");
        }

        // 5. Check that the media library is readable (upload permission is not checked)
        if let Err(e) = self.check_media_upload_capability().await {
            health
                .error_details
                .push(format!("Media read check failed: {}", e));
            warn!("❌ Media read: FAILED - {}", e);
        } else {
            health.media_upload_possible = true;
            info!("✅ Media read: OK");
        }

        if health.error_details.is_empty() {
            info!("🎉 WordPress health check completed successfully!");
        } else {
            warn!(
                "⚠️ WordPress health check completed with {} issues",
                health.error_details.len()
            );
        }

        health
    }

    /// Check if WordPress site is accessible
    ///
    /// 届くかは、認証の要らないAPIのインデックス（`/wp-json/`）で見る
    /// （PR #568のレビュー）。以前は`/wp-json/wp/v2/settings`を見ていたが、
    /// これは管理者（`manage_options`）だけが読めるので、文書が勧める投稿者・
    /// 寄稿者のアカウントでは403になり、届いているのに「届かない」として
    /// 残りの段を飛ばしていた。認証情報は、要るときだけ付ける
    /// （`get_api_index`）。設定（管理者のメールアドレス等）は、読めたとき
    /// だけ足す
    pub(super) async fn check_site_accessibility(&self) -> Result<WordPressSiteInfo, McpError> {
        let response = self
            .get_api_index()
            .await
            .map_err(|e| McpError::ExternalApi(format!("Failed to connect to WordPress: {}", e)))?;

        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "WordPress site not accessible. Status: {}",
                response.status()
            )));
        }

        // 大きな応答でメモリーを使い切らせないよう、上限まで読む（#759）。
        // 受け取ったバイトのまま解析する（PR #763のレビュー）
        let body = read_body_bytes_limited(response, MAX_RESPONSE_BYTES).await?;
        let index: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| McpError::ExternalApi(format!("Failed to parse site info: {}", e)))?;
        let text = |value: &serde_json::Value, key: &str| {
            value
                .get(key)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        let mut info = WordPressSiteInfo {
            name: text(&index, "name").unwrap_or_else(|| "Unknown".to_string()),
            description: text(&index, "description").unwrap_or_default(),
            url: text(&index, "url").unwrap_or_else(|| self.base_url.clone()),
            admin_email: None,
            timezone_string: text(&index, "timezone_string").filter(|s| !s.is_empty()),
            date_format: None,
            time_format: None,
            start_of_week: None,
        };

        // 管理者のアカウントなら、設定も読める。読めなくても誤りにしない
        if let Some(settings) = self.read_settings_for_health_check().await {
            if let Some(name) = text(&settings, "title") {
                info.name = name;
            }
            info.admin_email = text(&settings, "admin_email");
            info.timezone_string = text(&settings, "timezone_string")
                .filter(|s| !s.is_empty())
                .or(info.timezone_string);
            info.date_format = text(&settings, "date_format");
            info.time_format = text(&settings, "time_format");
            info.start_of_week = settings
                .get("start_of_week")
                .and_then(|v| v.as_u64())
                .map(|n| n as u8);
        }
        Ok(info)
    }

    /// APIのインデックス（`/wp-json/`）を読む。まず認証情報を付けずに読み、
    /// 401・403なら、認証情報を付けて読み直す。RESTをログインした人だけに
    /// 開くプラグインを入れたサイトでは、認証無しでは401になる（PR #568の
    /// レビュー）。最初から付けないのは、パスワードの誤りで「届かない」と
    /// ならないように（誤りは「サインイン」の段で知らせる）
    pub(super) async fn get_api_index(&self) -> Result<reqwest::Response, reqwest::Error> {
        let url = format!("{}/wp-json/", self.base_url);
        let response = self.client.get(&url).send().await?;
        let status = response.status();
        if status != reqwest::StatusCode::UNAUTHORIZED && status != reqwest::StatusCode::FORBIDDEN {
            return Ok(response);
        }
        match (&self.username, &self.password) {
            (Some(username), Some(password)) => {
                self.client
                    .get(&url)
                    .basic_auth(username, Some(password))
                    .send()
                    .await
            }
            _ => Ok(response),
        }
    }

    /// 設定（`/wp-json/wp/v2/settings`）を読む。管理者でなければ読めないので、
    /// 読めなければ`None`
    pub(super) async fn read_settings_for_health_check(&self) -> Option<serde_json::Value> {
        let url = format!("{}/wp-json/wp/v2/settings", self.base_url);
        let mut request = self.client.get(&url);
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        let response = request.send().await.ok()?;
        if !response.status().is_success() {
            debug!(
                "Site settings are not readable (status {}); this needs an administrator account and is not an error",
                response.status()
            );
            return None;
        }
        let text = read_body_limited(response, MAX_RESPONSE_BYTES).await.ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Check if WordPress REST API is available
    ///
    /// ルートのAPIディスカバリーインデックス（`/wp-json/`）を見る。
    /// `/wp-json/wp/v2`はwp/v2名前空間自身のルート一覧
    /// （`{"namespace": "wp/v2", "routes": {...}}`）を返すだけで
    /// `"namespaces"`配列を持たないため、そちらを見ると常に
    /// 偽陰性になる。
    pub(super) async fn check_rest_api(&self) -> Result<(), McpError> {
        let response = self
            .get_api_index()
            .await
            .map_err(|e| McpError::ExternalApi(format!("REST API check failed: {}", e)))?;

        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "WordPress REST API not available. Status: {}",
                response.status()
            )));
        }

        // Check if response contains expected namespace
        // 大きな応答でメモリーを使い切らせないよう、上限まで読む（#759）。
        // 受け取ったバイトのまま解析する（PR #763のレビュー）
        let body = read_body_bytes_limited(response, MAX_RESPONSE_BYTES).await?;
        let api_info: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| McpError::ExternalApi(format!("Invalid REST API response: {}", e)))?;

        if !api_info
            .get("namespaces")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().any(|ns| ns.as_str() == Some("wp/v2")))
            .unwrap_or(false)
        {
            return Err(McpError::ExternalApi(
                "WordPress REST API v2 not available".to_string(),
            ));
        }

        Ok(())
    }

    /// Check if authentication credentials are valid
    pub(super) async fn check_authentication(&self) -> Result<(), McpError> {
        let url = format!("{}/wp-json/wp/v2/users/me", self.base_url);
        let mut request = self.client.get(&url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        } else {
            return Err(McpError::ExternalApi(
                "No authentication credentials provided".to_string(),
            ));
        }

        let response = request
            .send()
            .await
            .map_err(|e| McpError::ExternalApi(format!("Authentication check failed: {}", e)))?;

        match response.status().as_u16() {
            200 => Ok(()),
            401 => Err(McpError::ExternalApi("Invalid credentials".to_string())),
            403 => Err(McpError::ExternalApi(
                "Authentication forbidden".to_string(),
            )),
            _ => Err(McpError::ExternalApi(format!(
                "Authentication failed with status: {}",
                response.status()
            ))),
        }
    }

    /// Check if user has adequate permissions
    pub(super) async fn check_permissions(&self) -> Result<(), McpError> {
        // Check if user can read posts
        let posts_url = format!("{}/wp-json/wp/v2/posts?per_page=1", self.base_url);
        let mut request = self.client.get(&posts_url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        let response = request
            .send()
            .await
            .map_err(|e| McpError::ExternalApi(format!("Posts permission check failed: {}", e)))?;

        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "No permission to read posts. Status: {}",
                response.status()
            )));
        }

        // Check if user can access media
        let media_url = format!("{}/wp-json/wp/v2/media?per_page=1", self.base_url);
        let mut request = self.client.get(&media_url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        let response = request
            .send()
            .await
            .map_err(|e| McpError::ExternalApi(format!("Media permission check failed: {}", e)))?;

        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "No permission to access media. Status: {}",
                response.status()
            )));
        }

        Ok(())
    }

    /// メディアの一覧を読めるかを確かめる。アップロードの権限
    /// （`upload_files`）は確かめない（#759。読めても、アップロードは断られる
    /// ことがある）
    pub(super) async fn check_media_upload_capability(&self) -> Result<(), McpError> {
        // Check if user can access media endpoint with GET request
        let url = format!("{}/wp-json/wp/v2/media?per_page=1", self.base_url);
        let mut request = self.client.get(&url);

        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }

        let response = request
            .send()
            .await
            .map_err(|e| McpError::ExternalApi(format!("Media read check failed: {}", e)))?;

        if !response.status().is_success() {
            return Err(McpError::ExternalApi(format!(
                "Cannot access media endpoint. Status: {}",
                response.status()
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    /// サインインが通らなければ、権限・メディアは「確かめていない」と出す
    /// （#710）
    #[test]
    fn test_health_mark_after_sign_in() {
        let health = |signed_in: bool| WordPressHealthCheck {
            site_accessible: true,
            rest_api_available: true,
            authentication_valid: signed_in,
            permissions_adequate: false,
            media_upload_possible: false,
            error_details: Vec::new(),
            site_info: None,
            log_destination: String::new(),
        };
        assert_eq!(health_mark_after_sign_in(&health(true), true), "✅");
        assert_eq!(health_mark_after_sign_in(&health(true), false), "❌");
        assert!(health_mark_after_sign_in(&health(false), false).contains("the sign-in failed"));
        // サイトに届かなければ、REST API・サインインも試していない（PR #713の
        // レビュー）
        let unreachable = WordPressHealthCheck {
            site_accessible: false,
            ..health(false)
        };
        assert!(health_mark_after_sign_in(&unreachable, false)
            .contains("the site could not be reached"));
        assert!(health_mark_after_reaching_site(&unreachable, false)
            .contains("the site could not be reached"));
        assert_eq!(health_mark_after_reaching_site(&health(false), false), "❌");
        assert_eq!(health_mark_after_reaching_site(&health(true), true), "✅");
    }

    /// HTTPで認証していない呼び出し元には、ログのファイルのパスを出さない
    /// （#543）。ローカル（STDIO）と、認証した呼び出し元には出す
    #[tokio::test]
    async fn test_health_check_hides_log_path_from_unauthenticated_http_callers() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let call = |caller: crate::mcp::Caller| {
            let handler = &handler;
            async move {
                let result = crate::mcp::with_caller(
                    caller,
                    handler.call_tool(ToolCallParams {
                        name: "check_site".to_string(),
                        arguments: Some(HashMap::from([(
                            "check".to_string(),
                            serde_json::json!("connection"),
                        )])),
                    }),
                )
                .await
                .unwrap();
                result["content"][0]["text"].as_str().unwrap().to_string()
            }
        };
        let hidden = "Log file: shown only to authenticated callers";

        let remote = call(
            crate::mcp::Caller::unrestricted().with_ip_address(Some("203.0.113.1".to_string())),
        )
        .await;
        assert!(remote.contains(hidden), "{remote}");

        let local = call(crate::mcp::Caller::unrestricted()).await;
        assert!(local.contains("Log file: "), "{local}");
        assert!(!local.contains(hidden), "{local}");

        let authenticated = call(
            crate::mcp::Caller::new("api_key:a", crate::mcp::ToolAccess::All)
                .with_ip_address(Some("203.0.113.1".to_string())),
        )
        .await;
        assert!(!authenticated.contains(hidden), "{authenticated}");
    }

    #[tokio::test]
    async fn test_health_check_without_settings_access() {
        // 投稿者・寄稿者のアカウント: 設定は403でも、届いていて、残りの段も
        // 確かめる（PR #568のレビュー）
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/settings",
                "403 Forbidden",
                r#"{"code":"rest_forbidden"}"#.to_string(),
            ),
            (
                "/wp-json/wp/v2/users/me",
                "200 OK",
                r#"{"id":2,"name":"author"}"#.to_string(),
            ),
            ("/wp-json/wp/v2/posts", "200 OK", "[]".to_string()),
            ("/wp-json/wp/v2/media", "200 OK", "[]".to_string()),
            (
                "/wp-json/",
                "200 OK",
                r#"{"name":"Example Site","description":"d","url":"https://example.com","namespaces":["wp/v2"]}"#
                    .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let health = handler.health_check().await;
        assert!(health.site_accessible, "{:?}", health.error_details);
        assert!(health.rest_api_available, "{:?}", health.error_details);
        let info = health.site_info.unwrap();
        assert_eq!(info.name, "Example Site");
        assert_eq!(info.admin_email, None);
        // 設定の403は、誤りとして数えない
        assert!(
            !health
                .error_details
                .iter()
                .any(|e| e.contains("Site accessibility")),
            "{:?}",
            health.error_details
        );
    }

    #[tokio::test]
    async fn test_health_check_rest_closed_to_anonymous_users() {
        // RESTをログインした人だけに開くサイト: 認証無しの`/wp-json/`は401。
        // 認証情報を付けて読み直し、届いているとする（PR #568のレビュー）
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&buf).to_ascii_lowercase();
                    let (status, body) = if !request.contains("\r\nauthorization: basic ") {
                        ("401 Unauthorized", r#"{"code":"rest_not_logged_in"}"#)
                    } else if request.starts_with("get /wp-json/ ") {
                        (
                            "200 OK",
                            r#"{"name":"Members Only","url":"https://example.com","namespaces":["wp/v2"]}"#,
                        )
                    } else {
                        ("200 OK", "[]")
                    };
                    let response = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status,
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        let mut handler = handler_for_local_server(format!("http://{}", addr));
        handler.username = Some("author".to_string());
        handler.password = Some("app password".to_string());
        let health = handler.health_check().await;
        assert!(health.site_accessible, "{:?}", health.error_details);
        assert!(health.rest_api_available, "{:?}", health.error_details);
        assert_eq!(health.site_info.unwrap().name, "Members Only");
    }

    #[tokio::test]
    async fn test_health_check_site_not_reachable() {
        let base = spawn_routing_server(vec![(
            "/wp-json/",
            "503 Service Unavailable",
            "{}".to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let health = handler.health_check().await;
        assert!(!health.site_accessible);
        assert!(health.error_details[0].contains("Site accessibility failed"));
    }

    /// ヘルスチェックも、応答の大きさの上限（`MAX_RESPONSE_BYTES`）まで
    /// しか読まない（#759）
    #[tokio::test]
    async fn test_health_check_limits_the_response_size() {
        let base = spawn_routing_server(vec![(
            "/wp-json/",
            "200 OK",
            "x".repeat(MAX_RESPONSE_BYTES + 1),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let health = handler.health_check().await;
        assert!(!health.site_accessible);
        assert!(
            health.error_details[0].contains("larger than"),
            "{:?}",
            health.error_details
        );
    }

    /// ヘルスチェックは、メディアの読み取りだけを確かめるので、アップロード
    /// できるとは出さない（#759）
    #[tokio::test]
    async fn test_health_check_reports_media_as_readable() {
        let base = spawn_routing_server(vec![(
            "/wp-json/",
            "200 OK",
            r#"{"name":"Example Site","namespaces":["wp/v2"]}"#.to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "check_site",
            serde_json::json!({"check": "connection"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("Media Readable:"), "{text}");
        assert!(!text.contains("Media Upload Possible"), "{text}");
    }
}
