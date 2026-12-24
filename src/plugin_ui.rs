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
//! 探す・入れる（`search`・`add`）も、この画面でできる。入れるときは、
//! `mcp-rs plugin add`と同じ処理（`plugin_add::add`）を、画面の答えで
//! 動かす。答えが足りなくなったところで止め、その質問を画面に出し、答えが
//! 来たら初めからもう一度動かす（`Replay`）。答えはmcp-rsの中だけに持ち、
//! 画面には返さない（秘密の値も）。書くのは、`add`と同じく最後の確かめの後。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zeroize::Zeroizing;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;

use crate::init::Prompt;
use crate::plugin_add::Host;
use crate::plugin_command::{apply_change, plugin_summaries, printable, read_config, Change};
use crate::security::keyring_store::SecretStore;

/// 画面からの要求の本文の上限（答え1つ等）
const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// 画面の検索の件数
const SEARCH_LIMIT: u32 = 20;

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
    /// 探す・入れるのに使うレジストリ
    pub(crate) registry: String,
    /// 入れるときの資格情報ストア
    pub(crate) store: Box<dyn SecretStore + Send + Sync>,
    /// 入れるときに問い合わせる、この計算機（ダイジェスト・`npx`等）
    pub(crate) machine: Box<dyn Host + Send + Sync>,
    /// 入れている途中のもの（1つだけ）
    pub(crate) wizard: Mutex<Option<Wizard>>,
    /// 入れ始めるたびに増やす番号。入れ始めの処理が終わったとき、これが
    /// 変わっていれば（後から入れ始めた・取り消した）、その結果を残さない
    pub(crate) generation: AtomicU64,
}

/// 画面で入れている途中のサーバー
pub(crate) struct Wizard {
    /// 入れ始めたときの番号（`UiState::generation`）
    generation: u64,
    /// レジストリの答え（サーバー1つ）
    server: serde_json::Value,
    /// プラグインの名前
    plugin: String,
    /// これまでの答え（秘密の値も。画面には返さない）
    answers: Vec<Zeroizing<String>>,
    /// 調べたダイジェスト（答えるたびに動かし直すので、調べ直さない）
    digests: HashMap<String, Result<String, String>>,
}

/// 画面に出す質問
struct Question {
    id: String,
    text: String,
    hidden: bool,
    /// はい・いいえの質問なら、その既定
    yes_no: Option<bool>,
}

/// 決めた答えを順に返す`Prompt`。足りなくなったら、その質問を覚えて止める
struct Replay<'a> {
    answers: &'a [Zeroizing<String>],
    next: usize,
    /// 質問の`id`に混ぜる、入れ方を表すもの（番号・サーバー・名前）
    salt: String,
    shown: Vec<String>,
    pending: Option<Question>,
    /// 最後の答えが、画面に出したどの質問への答えか（質問の`id`）。動かし
    /// 直したときの質問がそれと違えば、答えを使わない
    expect: Option<String>,
    /// `expect`と違う質問だった
    mismatch: bool,
}

/// 質問の`id`。それまでに出したものと質問から作る（秘密の値は含まない）。
/// 同じ答えで動かし直して同じ質問になれば同じ`id`
fn question_id(salt: &str, shown: &[String], question: &str) -> String {
    // 入れ方（番号・サーバー・名前）も混ぜ、同じサーバーを別の名前で入れ
    // 始め直したときの古い答えも使わない（PR #848のレビュー）
    let mut text = format!("{salt}\n");
    text.push_str(&shown.join("\n"));
    text.push('\n');
    text.push_str(question);
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Replay<'_> {
    fn take(&mut self, question: &str, hidden: bool) -> std::io::Result<Zeroizing<String>> {
        if let Some(answer) = self.answers.get(self.next) {
            // 画面が答えた質問と、今の質問が同じかを確かめる。二重に送られた
            // 答え・古い画面からの答え・設定ファイルが変わって中身の変わった
            // 確かめに、答えを使わない（PR #848のレビュー）
            if self.next + 1 == self.answers.len() {
                if let Some(expected) = &self.expect {
                    if !same_secret(&question_id(&self.salt, &self.shown, question), expected) {
                        self.mismatch = true;
                        return Err(std::io::Error::other(
                            "the question changed after it was shown",
                        ));
                    }
                }
            }
            self.next += 1;
            // 答えた質問も、流れが分かるように出す。秘密の値は出さない
            self.shown.push(if hidden {
                format!("{question}(entered, not shown)")
            } else {
                format!("{question}{}", answer.as_str())
            });
            return Ok(answer.clone());
        }
        let trimmed = question.trim_end();
        let yes_no = if trimmed.ends_with("[Y/n]") {
            Some(true)
        } else if trimmed.ends_with("[y/N]") {
            Some(false)
        } else {
            None
        };
        self.pending = Some(Question {
            id: question_id(&self.salt, &self.shown, question),
            text: question.to_string(),
            hidden,
            yes_no,
        });
        Err(std::io::Error::other("waiting for an answer from the page"))
    }
}

impl Prompt for Replay<'_> {
    fn ask(&mut self, question: &str) -> std::io::Result<String> {
        self.take(question, false).map(|answer| answer.to_string())
    }
    fn ask_hidden(&mut self, question: &str) -> std::io::Result<Zeroizing<String>> {
        self.take(question, true)
    }
    fn say(&mut self, text: &str) {
        self.shown.push(text.to_string());
    }
}

/// 調べたダイジェストを覚える`Host`
struct CachedHost<'a> {
    inner: &'a dyn Host,
    digests: RefCell<HashMap<String, Result<String, String>>>,
}

impl Host for CachedHost<'_> {
    fn digest(&self, image: &str) -> Result<String, String> {
        if let Some(known) = self.digests.borrow().get(image) {
            return known.clone();
        }
        let digest = self.inner.digest(image);
        self.digests
            .borrow_mut()
            .insert(image.to_string(), digest.clone());
        digest
    }
    fn find_program(&self, program: &str) -> Option<std::path::PathBuf> {
        self.inner.find_program(program)
    }
}

/// 改行は残し、ほかの制御文字を除く
fn printable_lines(text: &str) -> String {
    text.split('\n')
        .map(printable)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 入れる処理を、これまでの答えで初めから動かす。答えが足りなければ
/// 次の質問を、終われば結果を返す。終わったら（成功・失敗とも）`true`
fn step(
    state: &UiState,
    wizard: &mut Wizard,
    expect: Option<String>,
) -> (serde_json::Value, bool, bool) {
    let mut io = Replay {
        answers: &wizard.answers,
        next: 0,
        salt: format!(
            "{}\n{}\n{}",
            wizard.generation,
            wizard
                .server
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(""),
            wizard.plugin
        ),
        shown: Vec::new(),
        pending: None,
        expect,
        mismatch: false,
    };
    let host = CachedHost {
        inner: &*state.machine,
        digests: RefCell::new(std::mem::take(&mut wizard.digests)),
    };
    let result = crate::plugin_add::add(
        &mut io,
        &*state.store,
        &host,
        &wizard.server,
        &wizard.plugin,
        &state.path,
    );
    wizard.digests = host.digests.into_inner();
    let messages: Vec<String> = io.shown.iter().map(|m| printable_lines(m)).collect();
    if io.mismatch {
        return (serde_json::Value::Null, false, true);
    }
    match (result, io.pending) {
        (Err(_), Some(question)) => (
            serde_json::json!({
                "state": "question",
                "plugin": printable(&wizard.plugin),
                "messages": messages,
                "question": {
                    "id": question.id,
                    "text": printable_lines(question.text.trim_end()),
                    "hidden": question.hidden,
                    "yes_no": question.yes_no,
                },
            }),
            false,
            false,
        ),
        (Ok(()), _) => (
            serde_json::json!({ "state": "done", "messages": messages }),
            true,
            false,
        ),
        (Err(e), None) => (
            serde_json::json!({
                "state": "failed",
                "messages": messages,
                "error": printable_lines(&e.to_string()),
            }),
            true,
            false,
        ),
    }
}

/// 入れ始める（レジストリの答えは、もう引いてある）
/// 入れ始める番号を出す。レジストリに問い合わせる前に出すので、問い合わせを
/// 待つ間に、後から入れ始めた・取り消したことも分かる（PR #848のレビュー）。
/// 途中のものは、ここで捨てる
pub(crate) fn begin_wizard(state: &UiState) -> u64 {
    let mut slot = state.wizard.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
    state.generation.fetch_add(1, Ordering::SeqCst) + 1
}

/// 入れ始める（`generation`は`begin_wizard`の番号。レジストリの答えは、
/// もう引いてある）
pub(crate) fn start_wizard(
    state: &UiState,
    generation: u64,
    server: serde_json::Value,
    plugin: String,
) -> serde_json::Value {
    let cancelled = || {
        serde_json::json!({
            "state": "cancelled",
            "messages": [],
            "error": "Another server was chosen, or adding was cancelled.",
        })
    };
    if state.generation.load(Ordering::SeqCst) != generation {
        return cancelled();
    }
    let mut wizard = Wizard {
        generation,
        server,
        plugin,
        answers: Vec::new(),
        digests: HashMap::new(),
    };
    let (answer, finished, _) = step(state, &mut wizard, None);
    let mut slot = state.wizard.lock().unwrap_or_else(|e| e.into_inner());
    // 待つ間に別のものを入れ始めた・取り消したなら、残さない（PR #848のレビュー）
    if state.generation.load(Ordering::SeqCst) != generation {
        return cancelled();
    }
    *slot = if finished { None } else { Some(wizard) };
    answer
}

/// 今の質問に答える。`question`は、画面に出した質問の`id`。今の質問と
/// 違えば答えを使わず、今の質問を、そのことを添えて返す
fn answer_wizard(
    state: &UiState,
    answer: Zeroizing<String>,
    question: String,
) -> Option<serde_json::Value> {
    let mut slot = state.wizard.lock().unwrap_or_else(|e| e.into_inner());
    let wizard = slot.as_mut()?;
    wizard.answers.push(answer);
    let (mut reply, mut finished, mismatch) = step(state, wizard, Some(question));
    if mismatch {
        wizard.answers.pop();
        (reply, finished, _) = step(state, wizard, None);
        if let Some(object) = reply.as_object_mut() {
            object.insert(
                "notice".to_string(),
                serde_json::Value::String(
                    "The question changed after it was shown (or the answer was sent twice), so the answer was not used. Check the question again.".to_string(),
                ),
            );
        }
    }
    if finished {
        *slot = None;
    }
    Some(reply)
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
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    // DNSリバインディング: ほかの名前で届いた要求は断る
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    if host != Some(state.host.as_str()) {
        return refuse(StatusCode::MISDIRECTED_REQUEST);
    }
    let method = parts.method.clone();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or("").to_string();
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
        (method, ["api", area @ ("registry" | "add"), rest @ ..]) => {
            if !state.has_session(headers) {
                return refuse(StatusCode::FORBIDDEN);
            }
            if method == Method::POST {
                let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok());
                if origin.is_some_and(|origin| origin != state.origin()) {
                    return refuse(StatusCode::FORBIDDEN);
                }
            }
            let body = match axum::body::to_bytes(body, MAX_REQUEST_BYTES).await {
                Ok(body) => body,
                Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE),
            };
            registry_or_add(state.clone(), method, area, rest, &query, &body).await
        }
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

/// 探す・入れるのAPI
async fn registry_or_add(
    state: Arc<UiState>,
    method: Method,
    area: &str,
    rest: &[&str],
    query: &str,
    body: &[u8],
) -> Response {
    let field = |key: &str| {
        let prefix = format!("{key}=");
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(prefix.as_str()))
            .and_then(percent_decode)
    };
    let request: serde_json::Value = if body.is_empty() {
        serde_json::Value::Null
    } else {
        match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return refuse(StatusCode::BAD_REQUEST),
        }
    };
    let text = |key: &str| {
        request
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    match (method, area, rest) {
        (Method::GET, "registry", []) => {
            let Some(words) = field("q").filter(|q| !q.trim().is_empty()) else {
                return refuse(StatusCode::BAD_REQUEST);
            };
            match crate::plugin_command::search(&state.registry, words.trim(), SEARCH_LIMIT).await {
                Ok(answer) => json(StatusCode::OK, crate::plugin_command::search_items(&answer)),
                Err(e) => json(
                    StatusCode::BAD_GATEWAY,
                    serde_json::json!({ "error": printable(&e) }),
                ),
            }
        }
        (Method::POST, "add", ["start"]) => {
            let Some(server) = text("server") else {
                return refuse(StatusCode::BAD_REQUEST);
            };
            let generation = begin_wizard(&state);
            let found = match crate::plugin_command::fetch_server(&state.registry, &server).await {
                Ok(found) => found,
                Err(e) => {
                    return json(
                        StatusCode::OK,
                        serde_json::json!({ "state": "failed", "messages": [], "error": printable(&e) }),
                    )
                }
            };
            let plugin = text("name")
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| crate::plugin_add::default_plugin_name(&server));
            // `add`は待つこと（ダイジェストを調べる・ロック）があるので、別の
            // スレッドで動かす
            let answer = tokio::task::spawn_blocking(move || {
                start_wizard(&state, generation, found, plugin)
            })
            .await;
            match answer {
                Ok(answer) => json(StatusCode::OK, answer),
                Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR),
            }
        }
        (Method::POST, "add", ["answer"]) => {
            let (Some(answer), Some(question)) = (text("answer"), text("question")) else {
                return refuse(StatusCode::BAD_REQUEST);
            };
            let answer = Zeroizing::new(answer.trim().to_string());
            let result =
                tokio::task::spawn_blocking(move || answer_wizard(&state, answer, question)).await;
            match result {
                Ok(Some(answer)) => json(StatusCode::OK, answer),
                Ok(None) => json(
                    StatusCode::CONFLICT,
                    serde_json::json!({ "error": "Nothing is being added. Choose a server again." }),
                ),
                Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR),
            }
        }
        (Method::POST, "add", ["cancel"]) => {
            let mut slot = state.wizard.lock().unwrap_or_else(|e| e.into_inner());
            // 入れ始めの処理が途中でも、その結果を残さない
            state.generation.fetch_add(1, Ordering::SeqCst);
            *slot = None;
            json(StatusCode::OK, serde_json::json!({ "state": "cancelled" }))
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
        .and_then(|content| Ok((revision(&content), plugin_summaries(&content, &state.path)?)));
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
pub(crate) async fn run(path: PathBuf, open: bool, registry: String) -> Result<(), String> {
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
        registry,
        store: Box::new(crate::security::keyring_store::OsKeyring),
        machine: Box::new(crate::plugin_add::RealHost),
        wizard: Mutex::new(None),
        generation: AtomicU64::new(0),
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
            registry: "http://127.0.0.1:1".to_string(),
            store: Box::new(crate::security::keyring_store::MemoryStore::default()),
            machine: Box::new(TestHost),
            wizard: Mutex::new(None),
            generation: AtomicU64::new(0),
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
        // 信頼度（#844）。今はすべて未検証
        assert_eq!(answer["plugins"][1]["trust"], "unverified");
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
            std::path::Path::new("config.toml"),
        )
        .unwrap();
        let value = serde_json::to_value(&plugins).unwrap();
        assert_eq!(value[0]["name"], "(no name)");
        assert_eq!(value[0]["named"], false);
    }

    /// `npx`・`node`は決めた場所にあるとする
    struct TestHost;

    impl Host for TestHost {
        fn digest(&self, _image: &str) -> Result<String, String> {
            Err("docker was not found".to_string())
        }
        fn find_program(&self, program: &str) -> Option<std::path::PathBuf> {
            Some(std::env::temp_dir().join("mcp-rs-ui-test").join(program))
        }
    }

    fn npm_server() -> serde_json::Value {
        serde_json::json!({
            "name": "io.github.example/files",
            "version": "1.0.0",
            "packages": [{
                "registryType": "npm",
                "identifier": "@example/files",
                "version": "1.0.0",
                "environmentVariables": [
                    {"name": "API_KEY", "isSecret": true, "isRequired": true}
                ]
            }]
        })
    }

    async fn answer(
        state: &Arc<UiState>,
        value: &str,
        question: &serde_json::Value,
    ) -> serde_json::Value {
        answer_to(state, value, question["question"]["id"].as_str().unwrap()).await
    }

    async fn answer_to(state: &Arc<UiState>, value: &str, id: &str) -> serde_json::Value {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/add/answer")
            .header("host", "127.0.0.1:4567")
            .header(TOKEN_HEADER, TOKEN)
            .header("origin", "http://127.0.0.1:4567")
            .body(Body::from(
                serde_json::json!({ "answer": value, "question": id }).to_string(),
            ))
            .unwrap();
        let response = router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    /// 画面から入れる。`add`と同じ質問を順に出し、秘密の値は返さない
    #[tokio::test]
    async fn test_add_from_the_page() {
        let (_folder, state) = state();
        let first = start_wizard(
            &state,
            begin_wizard(&state),
            npm_server(),
            "files".to_string(),
        );
        assert_eq!(first["state"], "question", "{first}");
        assert_eq!(first["question"]["yes_no"], false);
        assert!(first["question"]["text"]
            .as_str()
            .unwrap()
            .contains("not isolated"));
        // 二重に送った答え（同じ質問への2回目）は使わない（PR #848のレビュー）
        let second = answer(&state, "y", &first).await;
        let again = answer(&state, "y", &first).await;
        assert!(
            again["notice"].as_str().unwrap().contains("not used"),
            "{again}"
        );
        assert_eq!(again["question"]["id"], second["question"]["id"]);
        assert_eq!(second["question"]["hidden"], true, "{second}");
        assert!(second["question"]["text"]
            .as_str()
            .unwrap()
            .contains("API_KEY"));
        let third = answer(&state, "s3cret-value", &second).await;
        assert!(!third.to_string().contains("s3cret-value"), "{third}");
        // 未検証のプラグインは、既定が「いいえ」（#844）
        assert_eq!(third["question"]["yes_no"], false, "{third}");
        assert!(third["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.as_str().unwrap().contains("Trust level: unverified.")));
        assert!(third["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m.as_str().unwrap().contains("[[plugins]]\n")));
        let done = answer(&state, "y", &third).await;
        assert_eq!(done["state"], "done", "{done}");
        assert!(!done.to_string().contains("s3cret-value"));
        let written = std::fs::read_to_string(&state.path).unwrap();
        assert!(written.contains("name = \"files\""), "{written}");
        assert!(written.contains("keyring = \"files\""), "{written}");
        assert!(state.wizard.lock().unwrap().is_none());
        // 終わった後の答えは受けない
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/add/answer")
            .header("host", "127.0.0.1:4567")
            .header(TOKEN_HEADER, TOKEN)
            .body(Body::from(r#"{"answer":"y","question":"x"}"#))
            .unwrap();
        let response = router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    /// 入れ始めの処理が終わる前に、別のものを入れ始めた・取り消したなら、
    /// その結果を残さない（PR #848のレビュー）
    #[tokio::test]
    async fn test_stale_start_is_dropped() {
        let (_folder, state) = state();
        let first = start_wizard(
            &state,
            begin_wizard(&state),
            npm_server(),
            "files".to_string(),
        );
        let id = first["question"]["id"].as_str().unwrap().to_string();
        // 同じサーバーを別の名前で入れ始め直すと、前の質問の`id`は違う
        let again = start_wizard(
            &state,
            begin_wizard(&state),
            npm_server(),
            "other".to_string(),
        );
        assert_ne!(again["question"]["id"].as_str().unwrap(), id);
        // 入れ始めた後、レジストリを待つ間に取り消されたら、残さない
        let generation = begin_wizard(&state);
        let (status, _, _) = send(&state, Method::POST, "/api/add/cancel", &[HOST, SESSION]).await;
        assert_eq!(status, StatusCode::OK);
        let stale = start_wizard(&state, generation, npm_server(), "files".to_string());
        assert_eq!(stale["state"], "cancelled", "{stale}");
        assert!(state.wizard.lock().unwrap().is_none());
        // 後から別のものを入れ始めたときも、前の結果は残さない
        let older = begin_wizard(&state);
        let newer = begin_wizard(&state);
        let current = start_wizard(&state, newer, npm_server(), "b".to_string());
        assert_eq!(current["state"], "question");
        let stale = start_wizard(&state, older, npm_server(), "a".to_string());
        assert_eq!(stale["state"], "cancelled");
        assert_eq!(state.wizard.lock().unwrap().as_ref().unwrap().plugin, "b");
    }

    /// 断れば書かずに終わる。入れるAPIもトークン・オリジンを求める
    #[tokio::test]
    async fn test_add_declined_and_guarded() {
        let (_folder, state) = state();
        let first = start_wizard(
            &state,
            begin_wizard(&state),
            npm_server(),
            "files".to_string(),
        );
        assert_eq!(first["state"], "question");
        // 違う質問への答えは使わない
        let other = answer_to(&state, "n", "0000").await;
        assert_eq!(other["state"], "question", "{other}");
        assert!(other["notice"].is_string(), "{other}");
        let declined = answer(&state, "n", &first).await;
        assert_eq!(declined["state"], "failed", "{declined}");
        assert_eq!(std::fs::read_to_string(&state.path).unwrap(), CONFIG);
        let (status, _, _) = send(&state, Method::POST, "/api/add/cancel", &[HOST]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let evil = ("origin", "http://evil.example.com");
        let (status, _, _) = send(
            &state,
            Method::POST,
            "/api/add/cancel",
            &[HOST, SESSION, evil],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = send(&state, Method::GET, "/api/registry?q=x", &[HOST]).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // 届かないレジストリは、エラーを返す
        let (status, _, body) =
            send(&state, Method::GET, "/api/registry?q=x", &[HOST, SESSION]).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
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
