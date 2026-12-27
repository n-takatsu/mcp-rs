//! テストで共有する道具（モックのサーバー・ハンドラーの作り方等）

use super::*;
use crate::config::RateLimitConfig;

pub(super) fn rate_limited_handler(rate_limit: RateLimitConfig) -> WordPressHandler {
    let config = WordPressConfig {
        // どのツールもこのホストへは実際には到達しない
        // （バーストが0の場合、ネットワークI/Oより先にレート制限で
        // 拒否されるため、到達可能である必要がない）。
        url: "https://example.invalid".to_string(),
        username: "test".to_string(),
        password: "test".to_string(),
        enabled: Some(true),
        timeout_seconds: Some(30),
        rate_limit: Some(rate_limit),
        encrypted_credentials: None,
        keyring: None,
        upload_allowed_dirs: None,
        post_types: None,
        abilities: None,
        rest_namespaces: None,
        tool_groups: Some(vec!["all".to_string()]),
        debug_log: None,
        default_site: None,
        sites: Default::default(),
    };
    WordPressHandler::try_new(config).unwrap()
}

pub(super) const PNG_BYTES: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00];

pub(super) fn assert_invalid_params(result: Result<&'static str, McpError>, expected: &str) {
    assert!(
        matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(expected)),
        "expected InvalidParams containing '{}', got: {:?}",
        expected,
        result
    );
}

pub(super) const PNG_HEADER: &[u8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

pub(super) fn handler_with_upload_dirs(dirs: &[&Path]) -> WordPressHandler {
    let config = WordPressConfig {
        // 検証で拒否されるケースのみを試すため、到達可能である必要はない
        url: "https://example.invalid".to_string(),
        username: "test".to_string(),
        password: "test".to_string(),
        enabled: Some(true),
        timeout_seconds: Some(30),
        rate_limit: Some(RateLimitConfig::default()),
        encrypted_credentials: None,
        keyring: None,
        upload_allowed_dirs: Some(
            dirs.iter()
                .map(|d| d.to_string_lossy().into_owned())
                .collect(),
        ),
        post_types: None,
        abilities: None,
        rest_namespaces: None,
        tool_groups: Some(vec!["all".to_string()]),
        debug_log: None,
        default_site: None,
        sites: Default::default(),
    };
    WordPressHandler::try_new(config).unwrap()
}

pub(super) async fn call_upload(
    handler: &WordPressHandler,
    args: &[(&str, serde_json::Value)],
) -> Result<serde_json::Value, McpError> {
    let args: HashMap<String, serde_json::Value> = args
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    handler
        .call_tool(ToolCallParams {
            name: "upload_media".to_string(),
            arguments: Some(args),
        })
        .await
}

pub(super) fn invalid_params_message(result: Result<serde_json::Value, McpError>) -> String {
    match result {
        Err(McpError::InvalidParams(msg)) => msg,
        other => panic!("expected InvalidParams, got: {:?}", other),
    }
}

/// 決まった応答を返し、受けたリクエスト数を数えるだけのHTTPサーバー。
/// 再送の有無をネットワーク越しに確かめるために使う。
pub(super) async fn spawn_fixed_response_server(
    status_line: &'static str,
    body: String,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    spawn_fixed_bytes_response_server(status_line, body.into_bytes()).await
}

/// `spawn_fixed_response_server`と同じだが、本文をバイトのまま返す
/// （不正なUTF-8の再現用。#774）
pub(super) async fn spawn_fixed_bytes_response_server(
    status_line: &'static str,
    body: Vec<u8>,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let server_count = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            server_count.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                // ヘッダーの終わりまで読む（本文は読み捨てる）
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let mut response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    status_line,
                    body.len()
                )
                .into_bytes();
                response.extend_from_slice(&body);
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{}", addr), count)
}

/// 最初の`cut_off`回は、本文を途中で切って（`Content-Length`より短く
/// 送って）接続を閉じ、その後は全部返すHTTPサーバー。本文の受信の失敗の
/// 再現用（#750）。受けたリクエスト数を数える
pub(super) async fn spawn_cut_off_body_server(
    status_line: &'static str,
    body: String,
    cut_off: usize,
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let server_count = count.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let nth = server_count.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let length = if nth < cut_off {
                    body.len() + 100
                } else {
                    body.len()
                };
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status_line, length, body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{}", addr), count)
}

/// パスごとに決まった応答を返すHTTPサーバー。`routes`は（パスの先頭、
/// 状態行、本文）で、どれにも合わなければ404。本文の`{base_url}`は、
/// このサーバーのURLに置き換える（応答にサイトのURLを含めるテスト用）
pub(super) async fn spawn_routing_server(
    routes: Vec<(&'static str, &'static str, String)>,
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{}", addr);
    let routes: Vec<_> = routes
        .into_iter()
        .map(|(prefix, status, body)| (prefix, status, body.replace("{base_url}", &base_url)))
        .collect();
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&buf);
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = routes
                    .iter()
                    .find(|(prefix, _, _)| path.starts_with(prefix))
                    .map(|(_, status, body)| (*status, body.clone()))
                    .unwrap_or(("404 Not Found", "{}".to_string()));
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
    format!("http://{}", addr)
}

/// テスト用のローカルHTTPサーバーに向けたハンドラー（`try_new`は
/// HTTPSを強制するため、フィールドを直接組み立てる）
pub(super) fn handler_for_local_server(base_url: String) -> WordPressHandler {
    WordPressHandler {
        client: Client::new(),
        rest_client: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        base_url,
        secure_credentials: None,
        username: None,
        password: None,
        rate_limiter: Arc::new(RateLimiter::new(RateLimitConfig::default())),
        audit_logger: Arc::new(AuditLogger::with_defaults()),
        upload_allowed_dirs: Arc::new(Vec::new()),
        show_upload_dirs: false,
        allowed_post_types: Arc::new(vec!["product".to_string()]),
        allowed_abilities: Arc::new(vec!["demo/allowed-*".to_string(), "other/*".to_string()]),
        rest_namespaces: Arc::new(Vec::new()),
        offered_tools: all_tools(),
        debug_log: None,
        menu_lock: Default::default(),
        type_endpoints: Default::default(),
        page_speed: Default::default(),
    }
}

/// 接続を受け付けるだけで応答を返さないサーバー（タイムアウトの再現用）
pub(super) async fn spawn_silent_server() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server_count = count.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            server_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            held.push(socket);
        }
    });
    (format!("http://{}", addr), count)
}

pub(super) fn handler_with_timeout(base_url: String, timeout: Duration) -> WordPressHandler {
    WordPressHandler {
        client: Client::builder().timeout(timeout).build().unwrap(),
        ..handler_for_local_server(base_url)
    }
}

pub(super) fn request_count(count: &std::sync::atomic::AtomicUsize) -> usize {
    count.load(std::sync::atomic::Ordering::SeqCst)
}

pub(super) fn sample_media_json(id: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "status": "inherit",
        "source_url": "https://example.com/wp-content/uploads/a.png"
    })
}

pub(super) fn draft_post_params() -> PostCreateParams {
    PostCreateParams {
        title: "t".to_string(),
        content: "c".to_string(),
        post_type: "post".to_string(),
        status: "draft".to_string(),
        ..Default::default()
    }
}

pub(super) fn post_with_content(content: WordPressContent) -> WordPressPost {
    WordPressPost {
        id: Some(1),
        date: None,
        date_gmt: None,
        guid: None,
        modified: None,
        modified_gmt: None,
        slug: None,
        status: "publish".to_string(),
        post_type: Some("post".to_string()),
        link: None,
        title: WordPressContent {
            rendered: "Don&#8217;t".to_string(),
            raw: content.raw.as_ref().map(|_| "Don't".to_string()),
            protected: false,
        },
        content: Some(content),
        excerpt: None,
        author: None,
        featured_media: None,
        categories: None,
        tags: None,
        extra: Default::default(),
    }
}

/// 受けたリクエストの本文を記録し、決まった応答を返すHTTPサーバー
pub(super) async fn spawn_body_capturing_server(
    body: String,
) -> (String, Arc<tokio::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let server_captured = captured.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            let captured = server_captured.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).to_lowercase();
                let content_length = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < header_end + content_length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                captured.lock().await.push(
                    String::from_utf8_lossy(&buf[header_end..header_end + content_length])
                        .to_string(),
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{}", addr), captured)
}

/// 決まった応答を返し、届いた要求の要求行とヘッダーを記録するHTTPサーバー
/// （ヘッダーで送る値を確かめる。#838）
pub(super) async fn spawn_header_capturing_server(
    status_line: &'static str,
    body: String,
) -> (String, Arc<tokio::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let server_captured = captured.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let body = body.clone();
            let captured = server_captured.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                captured
                    .lock()
                    .await
                    .push(String::from_utf8_lossy(&buf[..header_end]).to_string());
                let response = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status_line,
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{}", addr), captured)
}

/// パスの先頭で応答を選び（どれも200 OK）、届いた要求の
/// `メソッド パス`と本文を記録するサーバー（#684）
pub(super) async fn spawn_routing_capturing_server(
    routes: Vec<(&'static str, String)>,
) -> (String, Arc<tokio::sync::Mutex<Vec<(String, String)>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(routes);
    let captured = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let server_captured = captured.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let routes = routes.clone();
            let captured = server_captured.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let content_length = headers
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while buf.len() < header_end + content_length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let mut words = headers.split_whitespace();
                let method = words.next().unwrap_or("").to_string();
                let path = words.next().unwrap_or("").to_string();
                captured.lock().await.push((
                    format!("{method} {path}"),
                    String::from_utf8_lossy(&buf[header_end..header_end + content_length])
                        .to_string(),
                ));
                let (status, body) = routes
                    .iter()
                    .find(|(prefix, _)| path.starts_with(prefix))
                    .map(|(_, body)| ("200 OK", body.clone()))
                    .unwrap_or(("404 Not Found", "{}".to_string()));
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
    (format!("http://{}", addr), captured)
}

pub(super) fn post_response_json(slug: &str) -> String {
    serde_json::json!({
        "id": 7,
        "slug": slug,
        "status": "draft",
        "type": "post",
        "title": {"rendered": "テスト"},
        "content": {"rendered": "<p>本文</p>"}
    })
    .to_string()
}

pub(super) fn tool_text(result: &serde_json::Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

pub(super) fn post_json_with(status: &str, date: &str) -> String {
    serde_json::json!({
        "id": 7,
        "slug": "post",
        "status": status,
        "date": date,
        "type": "post",
        "title": {"rendered": "テスト"},
        "content": {"rendered": "<p>本文</p>"}
    })
    .to_string()
}

pub(super) async fn call_update_post(
    handler: &WordPressHandler,
    args: serde_json::Value,
) -> Result<serde_json::Value, McpError> {
    let args: HashMap<String, serde_json::Value> =
        serde_json::from_value(args).expect("arguments must be an object");
    handler
        .call_tool(ToolCallParams {
            name: "update_post".to_string(),
            arguments: Some(args),
        })
        .await
}

pub(super) fn response_with(body: &str) -> reqwest::Response {
    reqwest::Response::from(http::Response::new(body.to_string()))
}

pub(super) fn list_args(value: serde_json::Value) -> HashMap<String, serde_json::Value> {
    serde_json::from_value(value).unwrap()
}

pub(super) fn comment_json(id: u64, status: &str, parent: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "post": 7,
        "parent": parent,
        "status": status,
        "date": "2026-11-19T10:00:00",
        "author_name": "読者",
        "author_email": "reader@example.com",
        "author_ip": "203.0.113.9",
        "link": "https://example.com/post/#comment-1",
        "content": {"rendered": "<p>ありがとうございます</p>"}
    })
}

pub(super) async fn call_tool_with(
    handler: &WordPressHandler,
    name: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, McpError> {
    let args: HashMap<String, serde_json::Value> =
        serde_json::from_value(args).expect("arguments must be an object");
    handler
        .call_tool(ToolCallParams {
            name: name.to_string(),
            arguments: Some(args),
        })
        .await
}

/// リビジョンの応答（`context=edit`）。書き戻しの応答（投稿）としても読める
/// ように、投稿の項目（`status`・`slug`・`type`）も持たせる
pub(super) fn revision_json(id: u64, parent: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "parent": parent,
        "author": 2,
        "date": "2026-11-18T09:00:00",
        "title": {"raw": "前の題", "rendered": "前の題"},
        "content": {"raw": "<!-- wp:paragraph --><p>前の本文</p><!-- /wp:paragraph -->", "rendered": "<p>前の本文</p>"},
        "excerpt": {"raw": "前の抜粋", "rendered": "<p>前の抜粋</p>"},
        "status": "publish",
        "slug": "post",
        "type": "post"
    })
}

pub(super) fn product_type_json() -> String {
    r#"{"slug":"product","name":"Products","rest_base":"products","rest_namespace":"wp/v2","taxonomies":["product_cat"]}"#.to_string()
}

pub(super) fn product_json() -> serde_json::Value {
    serde_json::json!({
        "id": 21,
        "slug": "mug",
        "status": "publish",
        "type": "product",
        "title": {"rendered": "マグカップ"},
        "content": {"rendered": "<p>説明</p>"},
        "product_cat": [12, 15],
        // 投稿タイプの応答としても読めるように
        "rest_base": "products",
        "rest_namespace": "wp/v2"
    })
}

/// `product`の型・タクソノミー・投稿の応答（#684）
pub(super) fn product_routes() -> Vec<(&'static str, String)> {
    vec![
        ("/wp-json/wp/v2/types/product", product_type_json()),
        (
            "/wp-json/wp/v2/taxonomies?type=product",
            r#"{"product_cat":{"rest_base":"product_cat"},"product_tag":{"rest_base":"product_tag"}}"#
                .to_string(),
        ),
        (
            "/wp-json/wp/v2/product_cat?include=",
            r#"[{"id":12},{"id":15}]"#.to_string(),
        ),
        ("/wp-json/wp/v2/products", product_json().to_string()),
    ]
}

/// 投稿（`post`）のタクソノミーの一覧（`/wp/v2/taxonomies?type=post`）
pub(super) const POST_TAXONOMIES_JSON: &str = r#"{"category":{"rest_base":"categories","rest_namespace":"wp/v2"},"post_tag":{"rest_base":"tags","rest_namespace":"wp/v2"}}"#;

/// 断られた呼び出しの文。エラーか、`isError`の結果のどちらでもよい
pub(super) fn refused_text(result: Result<serde_json::Value, McpError>) -> String {
    match result {
        Ok(result) => {
            assert_eq!(result["isError"], true, "{}", tool_text(&result));
            tool_text(&result).to_string()
        }
        Err(e) => e.to_string(),
    }
}

/// `/wp/v2`の外のタクソノミーで`categories`を渡したときのルート。
/// `shop/v1`の一覧を、`ids`があれば返す
pub(super) fn outside_wp_v2_routes(ids: Option<&str>) -> Vec<(&'static str, String)> {
    let mut routes = product_routes();
    routes[1].1 = r#"{"genre":{"rest_base":"categories","rest_namespace":"shop/v1"}}"#.to_string();
    if let Some(ids) = ids {
        routes.insert(0, ("/wp-json/shop/v1/categories?include=", ids.to_string()));
    }
    routes
}

/// 受けた順に`responses`の応答（状態行、本文）を返すHTTPサーバー。
/// 使い切ったら最後の応答を返す。受けたリクエスト数を数える
pub(super) async fn spawn_sequence_server(
    responses: Vec<(&'static str, String)>,
) -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let server_count = count.clone();
    // 受けた要求の1行目（`GET /…?page=1 HTTP/1.1`）。接続の順に並ぶ
    let request_lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    let server_request_lines = request_lines.clone();
    let responses = Arc::new(responses);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let nth = server_count.fetch_add(1, Ordering::SeqCst);
            let (status, body) = responses[nth.min(responses.len() - 1)].clone();
            let request_lines = server_request_lines.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let first_line = String::from_utf8_lossy(&buf)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                {
                    let mut lines = request_lines.lock().unwrap();
                    let len = lines.len().max(nth + 1);
                    lines.resize(len, String::new());
                    lines[nth] = first_line;
                }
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
    (format!("http://{}", addr), count, request_lines)
}

/// 受けた要求の、`page`の値の並び
pub(super) fn requested_pages(request_lines: &std::sync::Mutex<Vec<String>>) -> Vec<String> {
    request_lines
        .lock()
        .unwrap()
        .iter()
        .map(|line| {
            line.split(['?', '&', ' '])
                .find_map(|part| part.strip_prefix("page="))
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// IDの投稿の一覧（全ページの取得の確かめ用）
pub(super) fn posts_page(ids: &[u64]) -> String {
    serde_json::Value::Array(
        ids.iter()
            .map(|id| serde_json::json!({"id": id, "status": "publish"}))
            .collect(),
    )
    .to_string()
}

pub(super) const TWO_PAGES: &str = "200 OK\r\nX-WP-TotalPages: 2\r\nX-WP-Total: 4";

/// すべてのツールを一覧に出す設定（#949）
pub(super) const ALL_TOOLS: &str = "url = \"https://example.invalid\"
enabled = true
username = \"u\"
password = \"p\"
tool_groups = [\"all\"]
abilities = [\"demo/*\"]
rest_namespaces = [{ namespace = \"demo/v1\", methods = [\"GET\", \"POST\"] }]
";

pub(super) fn all_tools() -> OfferedTools {
    OfferedTools::from_config(&toml::from_str(ALL_TOOLS).unwrap()).unwrap()
}

/// すべてのツールを一覧に出すハンドラー。どこにもつながない
pub(super) fn handler_with_all_tools() -> WordPressHandler {
    WordPressHandler::try_new(toml::from_str(ALL_TOOLS).unwrap()).unwrap()
}
