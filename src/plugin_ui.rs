//! `mcp-rs plugin ui`: 設定ファイルのプラグインを、手元のブラウザの画面で
//! 一覧し、有効・無効・削除する（#616の2つ目の段階）
//!
//! `127.0.0.1`の空いているポートで小さな画面を出し、ブラウザで開く。
//! 設定ファイルを書き換えられる画面なので、ほかのサイトから操作されない
//! ように守る。
//!
//! - 端末に出し、ブラウザに渡すURL（`/ui/<入口のコード>/`）は、1回だけ使える。
//!   その画面にだけ、推測できないセッションのトークンを入れて渡す。画面の
//!   スクリプトはそれを`sessionStorage`（ポートまで含むオリジンごと）に移し、
//!   URLを`/ui/`に変える。ブラウザを開くプログラムの引数や端末の記録から
//!   URLを見た人は、もう入れない。クッキーは使わない（ポートで分かれず、同じ
//!   計算機のほかのポートのサービスに送られる。PR #847のレビュー）。入口の
//!   コードとトークンは、起動のたびに作る32バイト
//! - APIは、トークンをヘッダー（`X-MCP-RS-Token`）で求める。ほかのオリジンの
//!   ページは、トークンを読めず、このヘッダーを付けるにはCORSの事前確認が
//!   要り、それには答えない
//! - `Host`ヘッダーが`127.0.0.1:<ポート>`でなければ断る（DNSリバインディング）
//! - 書き換える要求は、`Origin`があれば、この画面のオリジンでなければ断る
//! - 画面は外のスクリプトを読まず、インラインのスクリプトも使わない
//!   （`Content-Security-Policy`）。ほかのページの枠に入れさせない。
//!   URLを`Referer`で外に出さない
//!
//! 書き換えは`mcp-rs plugin enable`等と同じ（`plugin_command::apply_change`）。
//! 探す・入れる（`search`・`add`）は、次の段階で足す。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;

use crate::plugin_command::{apply_change, plugin_summaries, printable, read_config, Change};

/// 操作のAPIでトークンを渡すヘッダー
const TOKEN_HEADER: &str = "x-mcp-rs-token";

/// 画面の中で、入口のときだけトークンを入れる場所
const SESSION_PLACEHOLDER: &str = "<!-- session -->";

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
    /// 1回だけ使える入口のコード（16進数）
    pub(crate) entry: String,
    /// 入口のコードを使ったか
    pub(crate) entry_used: AtomicBool,
    /// セッションのトークン（16進数。APIのヘッダーで受ける）
    pub(crate) token: String,
    /// 受け付ける`Host`（`127.0.0.1:<ポート>`）
    pub(crate) host: String,
}

impl UiState {
    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }

    /// 要求のヘッダーに、セッションのトークンがあるか
    fn has_session(&self, headers: &HeaderMap) -> bool {
        headers
            .get(TOKEN_HEADER)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|token| same_secret(token, &self.token))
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
        // 入口。1回だけ、トークンを入れた画面を渡す
        (Method::GET, ["ui", entry, ""]) if same_secret(entry, &state.entry) => {
            if state.entry_used.swap(true, Ordering::SeqCst) {
                return reply(
                    StatusCode::GONE,
                    "text/plain; charset=utf-8",
                    "This address was already used. Run mcp-rs plugin ui again for a new one.\n"
                        .to_string(),
                );
            }
            let meta = format!(r#"<meta name="mcp-rs-session" content="{}">"#, state.token);
            reply(
                StatusCode::OK,
                "text/html; charset=utf-8",
                PAGE_HTML.replace(SESSION_PLACEHOLDER, &meta),
            )
        }
        // 画面そのものには秘密が無いので、トークンを求めない（読み込み直し
        // たときは、`sessionStorage`のトークンを使う）
        (Method::GET, ["ui", file]) => match *file {
            "" => reply(
                StatusCode::OK,
                "text/html; charset=utf-8",
                PAGE_HTML.replace(SESSION_PLACEHOLDER, ""),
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
            if !state.has_session(headers) {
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
                    let field = |key: &str| {
                        let prefix = format!("{key}=");
                        query
                            .split('&')
                            .find_map(|pair| pair.strip_prefix(prefix.as_str()))
                            .and_then(percent_decode)
                    };
                    let (Some(name), Some(revision)) = (field("name"), field("revision")) else {
                        return refuse(StatusCode::BAD_REQUEST);
                    };
                    change_plugin(&state, change, &name, &revision)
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

/// 設定ファイルの中身の版（SHA-256の16進数）。画面に一覧を出したときの版と
/// 違えば、書き換えない（PR #847のレビュー）
fn revision(content: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, content.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 一覧
fn list(state: &UiState) -> Response {
    let result = read_config(&state.path)
        .and_then(|content| Ok((revision(&content), plugin_summaries(&content)?)));
    match result {
        Ok((revision, plugins)) => json(
            StatusCode::OK,
            serde_json::json!({
                "config": printable(&state.path.display().to_string()),
                "revision": revision,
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

/// 有効・無効・削除。`shown`は、画面に出した一覧の版。設定ファイルが
/// その後に変わっていれば書き換えない（同じ名前の別の項目を、確かめずに
/// 書き換えないように）
fn change_plugin(state: &UiState, change: Change, name: &str, shown: &str) -> Response {
    let content = match read_config(&state.path) {
        Ok(content) => content,
        Err(e) => {
            return json(
                StatusCode::BAD_REQUEST,
                serde_json::json!({ "error": printable(&e) }),
            )
        }
    };
    if !same_secret(&revision(&content), shown) {
        return json(
            StatusCode::CONFLICT,
            serde_json::json!({
                "error": "The config file changed after the list was shown, so nothing was changed. Check the list again.",
            }),
        );
    }
    let result = apply_change(&state.path, &content, change, name);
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
        entry: new_token(),
        entry_used: AtomicBool::new(false),
        token: new_token(),
        host: format!("127.0.0.1:{port}"),
    });
    let url = format!("{}/ui/{}/", state.origin(), state.entry);
    println!(
        "Managing the plugins in {}",
        printable(&state.path.display().to_string())
    );
    println!("Open this page in your browser (only on this computer). The address works once:\n\n  {url}\n");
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

    const ENTRY: &str = "e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0";
    const TOKEN: &str = "a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5";
    const HOST: (&str, &str) = ("host", "127.0.0.1:4567");
    const SESSION: (&str, &str) = (TOKEN_HEADER, TOKEN);
    const OURS: (&str, &str) = ("origin", "http://127.0.0.1:4567");

    fn state() -> (tempfile::TempDir, Arc<UiState>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        std::fs::write(&path, CONFIG).unwrap();
        let state = Arc::new(UiState {
            path,
            entry: ENTRY.to_string(),
            entry_used: AtomicBool::new(false),
            token: TOKEN.to_string(),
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

    /// 入口のURLは1回だけ使え、そのときだけ画面にトークンを入れる。
    /// クッキーは使わない（PR #847のレビュー）
    #[tokio::test]
    async fn test_entry_works_once() {
        let (_folder, state) = state();
        let entry = format!("/ui/{ENTRY}/");
        let (status, headers, body) = send(&state, Method::GET, &entry, &[HOST]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.contains(&format!(
                r#"<meta name="mcp-rs-session" content="{TOKEN}">"#
            )),
            "{body}"
        );
        assert!(!headers.contains_key(header::SET_COOKIE));
        assert!(headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .contains("frame-ancestors 'none'"));
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        // 2回目は入れない
        let (status, _, body) = send(&state, Method::GET, &entry, &[HOST]).await;
        assert_eq!(status, StatusCode::GONE);
        assert!(!body.contains(TOKEN));
        // 違うコード
        let (status, _, _) = send(&state, Method::GET, &format!("/ui/{TOKEN}/"), &[HOST]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // 入口でない画面には、トークンを入れない
        let (status, _, body) = send(&state, Method::GET, "/ui/", &[HOST]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            !body.contains(TOKEN) && !body.contains("mcp-rs-session"),
            "{body}"
        );
        // ほかの名前で届いた要求（DNSリバインディング）
        let evil = ("host", "evil.example.com:4567");
        assert_eq!(
            send(&state, Method::GET, "/ui/", &[evil]).await.0,
            StatusCode::MISDIRECTED_REQUEST
        );
        assert_eq!(
            send(&state, Method::GET, "/ui/", &[]).await.0,
            StatusCode::MISDIRECTED_REQUEST
        );
        let (status, headers, _) = send(&state, Method::GET, "/ui/app.js", &[HOST]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/javascript"));
    }

    #[tokio::test]
    async fn test_api_lists_and_changes() {
        let (_folder, state) = state();
        // トークンが無い・違う・クッキーで渡すときは断る
        let wrong = (TOKEN_HEADER, ENTRY);
        let cookie = (
            "cookie",
            "mcp_rs_ui_4567=a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5",
        );
        for headers in [&[HOST][..], &[HOST, wrong][..], &[HOST, cookie][..]] {
            assert_eq!(
                send(&state, Method::GET, "/api/plugins", headers).await.0,
                StatusCode::FORBIDDEN
            );
        }
        let (status, _, body) = send(&state, Method::GET, "/api/plugins", &[HOST, SESSION]).await;
        assert_eq!(status, StatusCode::OK);
        let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
        let shown = answer["revision"].as_str().unwrap().to_string();
        assert_eq!(shown, revision(CONFIG));
        assert_eq!(answer["plugins"][0]["name"], "fs");
        assert_eq!(answer["plugins"][0]["named"], true);
        assert_eq!(answer["plugins"][1]["enabled"], false);
        assert_eq!(answer["plugins"][1]["runs_in"], "container");
        // 引数は数だけ（`list`と同じ）
        assert!(!body.contains("server.js"), "{body}");

        let disable = format!("/api/plugins/disable?name=fs&revision={shown}");
        let disable = disable.as_str();
        // ほかのオリジンからの書き換えは断る
        let evil = ("origin", "http://evil.example.com");
        let (status, _, _) = send(&state, Method::POST, disable, &[HOST, SESSION, evil]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read_to_string(&state.path).unwrap(), CONFIG);
        // トークンが無ければ断る
        let (status, _, _) = send(&state, Method::POST, disable, &[HOST, OURS]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // GETでは書き換えない
        let (status, _, _) = send(&state, Method::GET, disable, &[HOST, SESSION]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let all = [HOST, SESSION, OURS];
        let (status, _, body) = send(&state, Method::POST, disable, &all).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("Disabled the plugin 'fs'"), "{body}");
        let written = std::fs::read_to_string(&state.path).unwrap();
        assert!(written.contains("# keep this comment"), "{written}");
        assert!(written.contains("enabled = false"), "{written}");

        // 一覧を出した後に設定ファイルが変われば、書き換えない（PR #847のレビュー）
        let remove = format!("/api/plugins/remove?name=search&revision={shown}");
        let (status, _, body) = send(&state, Method::POST, &remove, &all).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(body.contains("Check the list again"), "{body}");
        assert!(std::fs::read_to_string(&state.path)
            .unwrap()
            .contains("example/search"));
        let shown = revision(&std::fs::read_to_string(&state.path).unwrap());
        let (status, _, _) = send(
            &state,
            Method::POST,
            &format!("/api/plugins/remove?name=search&revision={shown}"),
            &all,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!std::fs::read_to_string(&state.path)
            .unwrap()
            .contains("example/search"));

        // 無いプラグイン・知らない操作・名前や版の無い要求
        let shown = revision(&std::fs::read_to_string(&state.path).unwrap());
        let (status, _, body) = send(
            &state,
            Method::POST,
            &format!("/api/plugins/enable?name=none&revision={shown}"),
            &all,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("there is no plugin 'none'"), "{body}");
        let (status, _, _) = send(&state, Method::POST, "/api/plugins/start?name=fs", &all).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _, _) = send(&state, Method::POST, "/api/plugins/enable", &all).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _, _) = send(&state, Method::POST, "/api/plugins/enable?name=fs", &all).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // `.`という名前もクエリなら届く（PR #847のレビュー）
        let (status, _, body) = send(
            &state,
            Method::POST,
            &format!("/api/plugins/enable?name=.&revision={shown}"),
            &all,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("there is no plugin '.'"), "{body}");
    }

    /// 名前の無い項目は`named: false`で、画面から操作させない（PR #847のレビュー）
    #[test]
    fn test_unnamed_entry() {
        let plugins = plugin_summaries(
            "[[plugins]]
command = \"x\"
",
        )
        .unwrap();
        let value = serde_json::to_value(&plugins).unwrap();
        assert_eq!(value[0]["name"], "(no name)");
        assert_eq!(value[0]["named"], false);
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
