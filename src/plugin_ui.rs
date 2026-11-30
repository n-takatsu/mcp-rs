//! `mcp-rs plugin ui`: 設定ファイルのプラグインを、手元のブラウザの画面で
//! 一覧し、有効・無効・削除する（#616の2つ目の段階）
//!
//! `127.0.0.1`の空いているポートで小さな画面を出し、ブラウザで開く。
//! 設定ファイルを書き換えられる画面なので、ほかのサイトから操作されない
//! ように守る。
//!
//! - 使い捨てのトークン（起動のたびに作る、推測できない32バイト）を、画面の
//!   URL（`/ui/<トークン>/`）と、操作のAPIのヘッダー（`X-MCP-RS-Token`）で
//!   求める。ほかのサイトのページは、このトークンを知らず、読むこともできない
//!   （同じオリジンでないため）。独自のヘッダーを付けた要求は、CORSの
//!   事前確認が要り、それには答えない
//! - `Host`ヘッダーが`127.0.0.1:<ポート>`でなければ断る（DNSリバインディング）
//! - 書き換える要求は、`Origin`があれば、この画面のオリジンでなければ断る
//! - 画面は外のスクリプトを読まず、インラインのスクリプトも使わない
//!   （`Content-Security-Policy`）。ほかのページの枠に入れさせない。
//!   トークンを含むURLを、`Referer`で外に出さない
//!
//! 書き換えは`mcp-rs plugin enable`等と同じ（`plugin_command::apply_change`）。
//! 探す・入れる（`search`・`add`）は、次の段階で足す。

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;

use crate::plugin_command::{apply_change, plugin_summaries, printable, read_config, Change};

/// 操作のAPIでトークンを渡すヘッダー
const TOKEN_HEADER: &str = "x-mcp-rs-token";

/// 画面の中身（外のファイルを読まない）
const PAGE_HTML: &str = include_str!("plugin_ui/index.html");
const PAGE_JS: &str = include_str!("plugin_ui/app.js");
const PAGE_CSS: &str = include_str!("plugin_ui/app.css");

/// 画面のヘッダーに付ける`Content-Security-Policy`。この画面のスクリプト・
/// スタイル・APIだけを使い、ほかのページの枠に入れさせない
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 画面の状態
pub(crate) struct UiState {
    /// 設定ファイル
    pub(crate) path: PathBuf,
    /// 使い捨てのトークン（16進数）
    pub(crate) token: String,
    /// 受け付ける`Host`（`127.0.0.1:<ポート>`）
    pub(crate) host: String,
}

impl UiState {
    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }
}

/// 推測できないトークン（32バイトを16進数で）
pub(crate) fn new_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 長さを含め、かかる時間が中身によらない比べ方
fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 画面の要求を受けるルーター
pub(crate) fn router(state: Arc<UiState>) -> Router {
    Router::new()
        .fallback(handle)
        .with_state(state)
        .layer(axum::extract::DefaultBodyLimit::max(1024))
}

/// 断る応答。何が違ったかは言わない
fn refuse(status: StatusCode) -> Response {
    let mut response = (status, "").into_response();
    secure_headers(response.headers_mut());
    response
}

/// すべての応答に付けるヘッダー
fn secure_headers(headers: &mut HeaderMap) {
    let set = |headers: &mut HeaderMap, name: header::HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(headers, header::CACHE_CONTROL, "no-store");
    set(headers, header::REFERRER_POLICY, "no-referrer");
    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(headers, header::X_FRAME_OPTIONS, "DENY");
    set(headers, header::CONTENT_SECURITY_POLICY, CSP);
    set(
        headers,
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
}

fn reply(status: StatusCode, content_type: &'static str, body: String) -> Response {
    let mut response = (status, body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    secure_headers(headers);
    response
}

fn json(status: StatusCode, value: serde_json::Value) -> Response {
    reply(status, "application/json", value.to_string())
}

/// 要求を1つ受ける
async fn handle(State(state): State<Arc<UiState>>, request: Request<Body>) -> Response {
    let headers = request.headers();
    // DNSリバインディング: ほかの名前で届いた要求は断る
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    if host != Some(state.host.as_str()) {
        return refuse(StatusCode::MISDIRECTED_REQUEST);
    }
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let query = request.uri().query().unwrap_or("").to_string();
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method, segments.as_slice()) {
        // 画面。トークンはURLで受ける
        (Method::GET, ["ui", token, file]) if same_secret(token, &state.token) => match *file {
            "" => reply(
                StatusCode::OK,
                "text/html; charset=utf-8",
                PAGE_HTML.to_string(),
            ),
            "app.js" => reply(
                StatusCode::OK,
                "text/javascript; charset=utf-8",
                PAGE_JS.to_string(),
            ),
            "app.css" => reply(
                StatusCode::OK,
                "text/css; charset=utf-8",
                PAGE_CSS.to_string(),
            ),
            _ => refuse(StatusCode::NOT_FOUND),
        },
        (method, ["api", "plugins", rest @ ..]) => {
            // 操作のAPIは、トークンをヘッダーで受ける
            let token = headers.get(TOKEN_HEADER).and_then(|t| t.to_str().ok());
            if !token.is_some_and(|token| same_secret(token, &state.token)) {
                return refuse(StatusCode::FORBIDDEN);
            }
            match (method, rest) {
                (Method::GET, []) => list(&state),
                // 名前はクエリで受ける。パスに入れると、ブラウザが`.`・`..`を
                // 正規化して送れない（PR #847のレビュー）
                (Method::POST, [action]) => {
                    // 書き換えは、この画面のオリジンからだけ
                    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok());
                    if origin.is_some_and(|origin| origin != state.origin()) {
                        return refuse(StatusCode::FORBIDDEN);
                    }
                    let change = match *action {
                        "enable" => Change::Enable,
                        "disable" => Change::Disable,
                        "remove" => Change::Remove,
                        _ => return refuse(StatusCode::NOT_FOUND),
                    };
                    let name = query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("name="))
                        .and_then(percent_decode);
                    let Some(name) = name else {
                        return refuse(StatusCode::BAD_REQUEST);
                    };
                    change_plugin(&state, change, &name)
                }
                _ => refuse(StatusCode::NOT_FOUND),
            }
        }
        _ => refuse(StatusCode::NOT_FOUND),
    }
}

/// URLの`%xx`を戻す。UTF-8でなければ`None`
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 一覧
fn list(state: &UiState) -> Response {
    let result = read_config(&state.path).and_then(|content| plugin_summaries(&content));
    match result {
        Ok(plugins) => json(
            StatusCode::OK,
            serde_json::json!({
                "config": printable(&state.path.display().to_string()),
                "plugins": plugins,
            }),
        ),
        Err(e) => json(
            StatusCode::OK,
            serde_json::json!({
                "config": printable(&state.path.display().to_string()),
                "error": printable(&e),
            }),
        ),
    }
}

/// 有効・無効・削除
fn change_plugin(state: &UiState, change: Change, name: &str) -> Response {
    let result = read_config(&state.path)
        .and_then(|content| apply_change(&state.path, &content, change, name));
    match result {
        Ok(message) => json(
            StatusCode::OK,
            serde_json::json!({ "message": printable(&message) }),
        ),
        Err(e) => json(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "error": printable(&e) }),
        ),
    }
}

/// ブラウザでURLを開く。開けなくても止めない（URLは端末に出す）
fn open_browser(url: &str) -> bool {
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// 画面を出し、Ctrl+Cで止めるまで待つ
pub(crate) async fn run(path: PathBuf, open: bool) -> Result<(), String> {
    // 設定ファイルが無い等は、画面を出す前に知らせる
    read_config(&path)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| format!("cannot open the screen on 127.0.0.1: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot open the screen on 127.0.0.1: {e}"))?
        .port();
    let state = Arc::new(UiState {
        path,
        token: new_token(),
        host: format!("127.0.0.1:{port}"),
    });
    let url = format!("{}/ui/{}/", state.origin(), state.token);
    println!(
        "Managing the plugins in {}",
        printable(&state.path.display().to_string())
    );
    println!("Open this page in your browser (only on this computer; do not share the address):\n\n  {url}\n");
    if open && !open_browser(&url) {
        println!("Could not open the browser: open the page above yourself.");
    }
    println!("Press Ctrl+C to stop.");
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .map_err(|e| format!("the screen stopped: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const CONFIG: &str = r#"# plugins
[[plugins]]
name = "fs"   # keep this comment
command = "node"
args = ["server.js"]

[[plugins]]
name = "search"
enabled = false

[plugins.container]
image = "example/search"
"#;

    fn state() -> (tempfile::TempDir, Arc<UiState>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        std::fs::write(&path, CONFIG).unwrap();
        let state = Arc::new(UiState {
            path,
            token: "a".repeat(64),
            host: "127.0.0.1:4567".to_string(),
        });
        (folder, state)
    }

    async fn send(
        state: &Arc<UiState>,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, String) {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = router(state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, String::from_utf8(body.to_vec()).unwrap())
    }

    const HOST: (&str, &str) = ("host", "127.0.0.1:4567");

    #[tokio::test]
    async fn test_page_needs_the_token_and_host() {
        let (_folder, state) = state();
        let page = format!("/ui/{}/", "a".repeat(64));
        let (status, headers, body) = send(&state, Method::GET, &page, &[HOST]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("app.js"), "{body}");
        assert!(headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        // 違うトークン・短いトークン
        let wrong = format!("/ui/{}/", "b".repeat(64));
        assert_eq!(
            send(&state, Method::GET, &wrong, &[HOST]).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            send(&state, Method::GET, "/ui/a/", &[HOST]).await.0,
            StatusCode::NOT_FOUND
        );
        // ほかの名前で届いた要求（DNSリバインディング）
        let (status, _, _) = send(
            &state,
            Method::GET,
            &page,
            &[("host", "evil.example.com:4567")],
        )
        .await;
        assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(
            send(&state, Method::GET, &page, &[]).await.0,
            StatusCode::MISDIRECTED_REQUEST
        );
        let js = format!("/ui/{}/app.js", "a".repeat(64));
        let (status, headers, _) = send(&state, Method::GET, &js, &[HOST]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/javascript"));
    }

    #[tokio::test]
    async fn test_api_lists_and_changes() {
        let (_folder, state) = state();
        let token = "a".repeat(64);
        let auth = (TOKEN_HEADER, token.as_str());
        // トークンが無ければ断る
        assert_eq!(
            send(&state, Method::GET, "/api/plugins", &[HOST]).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, _, body) = send(&state, Method::GET, "/api/plugins", &[HOST, auth]).await;
        assert_eq!(status, StatusCode::OK);
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(answer["plugins"][0]["name"], "fs");
        assert_eq!(answer["plugins"][1]["enabled"], false);
        assert_eq!(answer["plugins"][1]["runs_in"], "container");
        // 引数は数だけ（`list`と同じ）
        assert!(!body.contains("server.js"), "{body}");

        // ほかのオリジンからの書き換えは断る
        let evil = ("origin", "http://evil.example.com");
        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/plugins/disable?name=fs",
            &[HOST, auth, evil],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read_to_string(&state.path).unwrap(), CONFIG);
        // トークンが無ければ断る
        let ours = ("origin", "http://127.0.0.1:4567");
        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/plugins/disable?name=fs",
            &[HOST, ours],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // GETでは書き換えない
        let (status, _, _) = send(
            &state,
            Method::GET,
            "/api/plugins/disable?name=fs",
            &[HOST, auth],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _, body) = send(
            &state,
            Method::POST,
            "/api/plugins/disable?name=fs",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Disabled the plugin 'fs'"), "{body}");
        let written = std::fs::read_to_string(&state.path).unwrap();
        assert!(written.contains("# keep this comment"), "{written}");
        assert!(written.contains("enabled = false"), "{written}");

        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/plugins/remove?name=search",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!std::fs::read_to_string(&state.path)
            .unwrap()
            .contains("example/search"));

        // 無いプラグイン・知らない操作
        let (status, _, body) = send(
            &state,
            Method::POST,
            "/api/plugins/enable?name=none",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("there is no plugin 'none'"), "{body}");
        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/plugins/start?name=fs",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // 名前が無い要求。`.`という名前もクエリなら届く（PR #847のレビュー）
        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/plugins/enable",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, body) = send(
            &state,
            Method::POST,
            "/api/plugins/enable?name=.",
            &[HOST, auth, ours],
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("there is no plugin '.'"), "{body}");
    }

    #[test]
    fn test_helpers() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "ab"));
        let token = new_token();
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(token, new_token());
        assert_eq!(percent_decode("a%2Db").as_deref(), Some("a-b"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%ff"), None);
    }
}
