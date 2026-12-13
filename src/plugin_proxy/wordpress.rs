//! プラグインに、本体に登録したWordPressのサイトを使わせる（#787）。
//!
//! プラグインには、サイトのURL・資格情報を渡さない（ただし、サイトの応答の
//! `link`のヘッダー・本文のリンクには、サイトのURLが出る。URLを秘密にする
//! 仕組みではない。PR #865のレビュー）。プラグインは、ツールの
//! 呼び出しの最中に、MCPの接続（標準入出力）で`mcp-rs/wordpress/request`の
//! 要求を本体に送り、本体が資格情報を付けて、そのサイトのREST API
//! （`/wp-json/...`）へ送る。プラグインの通信（`network`）を開けずに済み、
//! コンテナ・Kubernetesでも同じに使える。
//!
//! - 使えるのは、`[[plugins]]`の`wordpress_sites`に書いた、本体で使っている
//!   サイトだけ
//! - 送れるのは、そのサイトの`/wp-json/`の下だけ（ほかのホスト・パスには
//!   送らない。転送（リダイレクト）も追わない）
//! - ツールの呼び出しの最中だけ受け付ける（呼び出し元の権限・監査ログの
//!   範囲の外で、プラグインが勝手に送らないように）
//! - 1回ずつ監査ログに残し、サイトの`rate_limit`で回数を制限する

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde_json::{json, Map, Value};
use tracing::warn;

use super::relay::{InFlight, RelayTicket, SiteRelay};
use crate::config::{McpConfig, PluginConfig, WordPressConfig};
use crate::security::{AuditCategory, AuditLevel, AuditLogEntry, AuditLogger, RateLimiter};

/// プラグインが本体に送る要求の名前
pub const REQUEST_METHOD: &str = "mcp-rs/wordpress/request";

/// プラグインに、使えるサイトの名前（`,`区切り）を知らせる環境変数
pub const SITES_ENV_VAR: &str = "MCP_RS_WORDPRESS_SITES";

/// `initialize`の`capabilities.experimental`で、使えるサイトを知らせる名前
pub const CAPABILITY: &str = "mcp-rs/wordpress";

/// サイトのREST APIの入り口。これより下にだけ送る
const REST_PREFIX: &str = "/wp-json/";

/// パスの長さの上限
const MAX_PATH_LEN: usize = 2048;

/// サイトから受け取る本文の大きさの上限
const MAX_RESPONSE_BODY_BYTES: usize = 8 * 1024 * 1024;

/// サイトの`timeout_seconds`が無いときの待ち時間（本体のWordPressと同じ）
pub(super) const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// プラグインに返す、WordPressの応答のヘッダー
const RESPONSE_HEADERS: &[&str] = &["content-type", "link", "x-wp-total", "x-wp-totalpages"];

/// `query`に書けない名前（#859）。`rest_route`は、パスの代わりに送り先の
/// ルートを決める（パスの確かめと監査ログをすり抜ける。PR #865のレビュー）
const RESERVED_QUERY_NAMES: &[&str] = &["_method", "_envelope", "_jsonp", "rest_route"];

/// 送らないルートの区切り。`application-passwords`は、サイトに入れる新しい
/// パスワードを作り、応答で返す（プラグインが、中継を通らずにサイトへ入れる
/// ようになる。PR #865のレビュー）
const BLOCKED_PATH_SEGMENTS: &[&str] = &["application-passwords"];

/// JSON-RPCのエラーの番号
pub(super) const INVALID_PARAMS: i64 = -32602;
pub(super) const INTERNAL_ERROR: i64 = -32603;
pub(super) const RATE_LIMITED: i64 = -32000;
pub(super) const CANCELLED: i64 = -32800;

/// 本体で使っているWordPressのサイト（名前と、資格情報を解決した設定）。
/// プラグインの`wordpress_sites`は、この中から選ぶ
#[derive(Clone, Default)]
pub struct WordPressSites(Arc<Vec<(String, WordPressConfig)>>);

impl WordPressSites {
    /// 資格情報を解決した設定から作る。`[handlers.wordpress]`を使っていなければ空
    pub fn from_config(config: &McpConfig) -> Self {
        let sites = config
            .handlers
            .wordpress
            .as_ref()
            .filter(|wp| wp.enabled.unwrap_or(false))
            .and_then(|wp| wp.site_list().ok())
            .unwrap_or_default();
        Self(Arc::new(sites))
    }

    #[cfg(test)]
    pub(crate) fn from_list(sites: Vec<(String, WordPressConfig)>) -> Self {
        Self(Arc::new(sites))
    }

    fn names(&self) -> Vec<&str> {
        self.0.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// プラグインの`wordpress_sites`を確かめ、使うサイトを返す（名前の順）
    fn select(&self, config: &PluginConfig) -> Result<Vec<(String, WordPressConfig)>, String> {
        let mut selected = Vec::new();
        for name in &config.wordpress_sites {
            let name = name.trim();
            if selected.iter().any(|(n, _): &(String, _)| n == name) {
                return Err(format!("wordpress_sites: '{name}' is written twice"));
            }
            let Some((_, site)) = self.0.iter().find(|(n, _)| n == name) else {
                let names = self.names();
                return Err(if names.is_empty() {
                    format!(
                        "wordpress_sites: '{name}' is not a WordPress site in use ([handlers.wordpress] is not enabled)"
                    )
                } else {
                    format!(
                        "wordpress_sites: '{name}' is not a WordPress site in use. Use one of: {} (a site with enabled = false cannot be used)",
                        names.join(", ")
                    )
                });
            };
            if !site.url.trim().starts_with("https://") {
                return Err(format!(
                    "wordpress_sites: the url of '{name}' must start with https://"
                ));
            }
            selected.push((name.to_string(), site.clone()));
        }
        selected.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(selected)
    }
}

/// `wordpress_sites`が使えるか（`mcp-rs check`。起動せずに確かめる）
pub fn check(config: &PluginConfig, sites: &WordPressSites) -> Result<(), String> {
    sites.select(config).map(|_| ())
}

/// 1つのサイト
struct Site {
    /// サイトのURL（末尾の`/`を除く）
    base: url::Url,
    username: String,
    password: SecretString,
    timeout: Duration,
    rate_limiter: RateLimiter,
}

/// 1つのプラグインが使えるサイトと、送るためのHTTPクライアント
pub struct PluginWordPress {
    plugin: String,
    sites: BTreeMap<String, Site>,
    client: reqwest::Client,
    audit_logger: Arc<AuditLogger>,
    /// 送っている途中の要求の数（止めるときに、監査ログに残すまで待つ。
    /// PR #856のレビュー）
    in_flight: InFlight,
}

impl PluginWordPress {
    /// プラグインの`wordpress_sites`から作る。書いていなければ`None`
    pub fn for_plugin(
        config: &PluginConfig,
        sites: &WordPressSites,
        audit_logger: Arc<AuditLogger>,
    ) -> Result<Option<Arc<Self>>, String> {
        if config.wordpress_sites.is_empty() {
            return Ok(None);
        }
        let mut map = BTreeMap::new();
        for (name, site) in sites.select(config)? {
            let base = url::Url::parse(site.url.trim().trim_end_matches('/')).map_err(|e| {
                format!("wordpress_sites: the url of '{name}' is not a valid URL ({e})")
            })?;
            map.insert(
                name,
                Site {
                    base,
                    username: site.username.clone(),
                    password: SecretString::from(site.password.clone()),
                    timeout: Duration::from_secs(
                        site.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECS),
                    ),
                    rate_limiter: RateLimiter::new(site.rate_limit.clone().unwrap_or_default()),
                },
            );
        }
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("mcp-rs/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            // 転送先へ資格情報を送らない
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("wordpress_sites: could not build the HTTP client: {e}"))?;
        Ok(Some(Arc::new(Self {
            plugin: config.name.clone(),
            sites: map,
            client,
            audit_logger,
            in_flight: InFlight::default(),
        })))
    }

    /// 使えるサイトの名前（名前の順）
    pub fn site_names(&self) -> Vec<String> {
        self.sites.keys().cloned().collect()
    }

    /// `initialize`の`capabilities`
    pub fn capability(&self) -> Value {
        json!({ "sites": self.site_names() })
    }

    /// 送っている途中の要求が無くなるまで、`timeout`まで待つ
    pub async fn wait_until_idle(&self, timeout: Duration) {
        self.in_flight
            .wait_until_idle(timeout, &self.plugin, "WordPress")
            .await;
    }

    /// 要求を数え始める。送るタスクを動かす前に呼び、`relay`に渡す
    pub fn start_relay(&self) -> RelayTicket {
        self.in_flight.start()
    }

    /// プラグインの要求（`params`）を、サイトへ送る。返すのは、JSON-RPCの
    /// `result`か`error`。`ticket`は、監査ログに残し終えてから落とす。
    /// `cancel`が送る前に取り消されていたら、送らない（PR #865のレビュー）。
    /// 送り始めた要求は、取り消されても終わりまで進め、監査ログに残す
    pub async fn relay(
        &self,
        params: &Value,
        ticket: RelayTicket,
        cancel: Option<crate::mcp::CallCancellation>,
    ) -> Result<Value, Value> {
        let _ticket = ticket;
        let started = std::time::Instant::now();
        let request = match Request::parse(params, &self.sites) {
            Ok(request) => request,
            Err(message) => return Err(error(INVALID_PARAMS, message)),
        };
        let site = &self.sites[&request.site];
        let target = format!(
            "wordpress:{} {} {}",
            request.site,
            request.method,
            audit_path(request.url.path(), site.base.path())
        );
        let result = match site
            .rate_limiter
            .check_rate_limit(&format!("plugin:{}", self.plugin))
            .await
        {
            Err(e) => Err(error(RATE_LIMITED, format!("rate limit exceeded: {e}"))),
            // 回数の制限で待つ間に取り消されたら、送らない
            Ok(()) if cancel.as_ref().is_some_and(|c| c.is_cancelled()) => {
                return Err(error(CANCELLED, "the tool call was cancelled"));
            }
            Ok(()) => self.send(site, request).await,
        };
        self.audit(&target, &result, started).await;
        result
    }

    async fn send(&self, site: &Site, request: Request) -> Result<Value, Value> {
        let mut builder = self
            .client
            .request(request.method.clone(), request.url)
            .timeout(site.timeout)
            .basic_auth(&site.username, Some(site.password.expose_secret()))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(|e| {
            error(
                INTERNAL_ERROR,
                format!(
                    "could not reach the WordPress site '{}': {}",
                    request.site,
                    without_url(&e)
                ),
            )
        })?;
        let status = response.status().as_u16();
        let mut headers = Map::new();
        for name in RESPONSE_HEADERS {
            if let Some(value) = response
                .headers()
                .get(*name)
                .and_then(|value| value.to_str().ok())
            {
                headers.insert(name.to_string(), Value::String(value.to_string()));
            }
        }
        let bytes = read_body(response).await.map_err(|e| {
            // 受け取った状態は、監査ログに残す（PR #856のレビュー。作った後に
            // 本文を読めなくても、作ったことが分かるように）
            let mut error = error(
                INTERNAL_ERROR,
                format!(
                    "could not read the response of the WordPress site '{}': {e}",
                    request.site
                ),
            );
            error["data"] = json!({ "status": status });
            error
        })?;
        let body = serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Ok(json!({ "status": status, "headers": headers, "body": body }))
    }

    async fn audit(
        &self,
        target: &str,
        result: &Result<Value, Value>,
        started: std::time::Instant,
    ) {
        let status = match result {
            Ok(value) => value
                .get("status")
                .and_then(Value::as_u64)
                .map(|status| status.to_string())
                .unwrap_or_default(),
            // 状態を受け取った後の失敗（本文が大きすぎる等）は、状態も残す
            Err(e) => match e.pointer("/data/status").and_then(Value::as_u64) {
                Some(status) => format!("FAILURE (status {status})"),
                None => "FAILURE".to_string(),
            },
        };
        let success = result.as_ref().is_ok_and(|value| {
            value
                .get("status")
                .and_then(Value::as_u64)
                .is_some_and(|s| s < 400)
        });
        let mut entry = AuditLogEntry::new(
            if success {
                AuditLevel::Info
            } else {
                AuditLevel::Warning
            },
            AuditCategory::DataAccess,
            format!("Plugin WordPress request: {target} - {status}"),
        )
        .with_action(format!("plugin:{}", self.plugin), target.to_string())
        .with_result(status);
        if let Err(e) = result {
            if let Some(message) = e.get("message").and_then(Value::as_str) {
                entry = entry.add_metadata("error".to_string(), message.to_string());
            }
        }
        let entry = crate::mcp::audit_tool_call_context(entry, started);
        if let Err(e) = self.audit_logger.log(entry).await {
            warn!("Failed to write audit log entry for {target}: {e}");
        }
    }
}

#[async_trait::async_trait]
impl SiteRelay for PluginWordPress {
    fn request_method(&self) -> &'static str {
        REQUEST_METHOD
    }

    fn capability(&self) -> (&'static str, Value) {
        (CAPABILITY, PluginWordPress::capability(self))
    }

    fn target_name(&self) -> &'static str {
        "WordPress"
    }

    fn start_relay(&self) -> RelayTicket {
        PluginWordPress::start_relay(self)
    }

    async fn relay(
        &self,
        params: &Value,
        ticket: RelayTicket,
        cancel: Option<crate::mcp::CallCancellation>,
    ) -> Result<Value, Value> {
        PluginWordPress::relay(self, params, ticket, cancel).await
    }

    async fn wait_until_idle(&self, timeout: Duration) {
        PluginWordPress::wait_until_idle(self, timeout).await
    }
}

/// 監査ログに残すパス（PR #856のレビュー）。サイトのフォルダを除いた
/// `/wp-json/`からの、名前空間とルートの最初の区切り（`wc/v3/products`）
/// までと、その後の数字だけの区切り（投稿等のID）を残し、ほかの区切りは
/// `*`にする。パスで使い捨ての値を受け取るREST APIの値を残さないように
fn audit_path(path: &str, base_path: &str) -> String {
    const KEPT_SEGMENTS: usize = 3;
    let path = path
        .strip_prefix(base_path.trim_end_matches('/'))
        .unwrap_or(path);
    let rest = path.strip_prefix(REST_PREFIX).unwrap_or("");
    let segments: Vec<&str> = rest
        .split('/')
        .enumerate()
        .map(|(i, segment)| {
            if i < KEPT_SEGMENTS
                || segment.is_empty()
                || segment.bytes().all(|b| b.is_ascii_digit())
            {
                segment
            } else {
                "*"
            }
        })
        .collect();
    format!("{REST_PREFIX}{}", segments.join("/"))
}

/// JSON-RPCのエラー
pub(super) fn error(code: i64, message: impl Into<String>) -> Value {
    json!({ "code": code, "message": message.into() })
}

/// 送れなかった理由。URLは除く（問い合わせに、検索の言葉等が入りうる）
pub(super) fn without_url(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "could not connect".to_string()
    } else {
        let mut message = e.to_string();
        if let Some(url) = e.url() {
            message = message.replace(url.as_str(), "<url>");
        }
        message
    }
}

/// 本文を、上限まで読む
pub(super) async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| without_url(&e))? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BODY_BYTES {
            return Err(format!(
                "the response is larger than {} bytes",
                MAX_RESPONSE_BODY_BYTES
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// 確かめたプラグインの要求
#[derive(Debug)]
struct Request {
    site: String,
    method: reqwest::Method,
    url: url::Url,
    body: Option<Value>,
}

impl Request {
    fn parse(params: &Value, sites: &BTreeMap<String, Site>) -> Result<Self, String> {
        let params = params
            .as_object()
            .ok_or("params must be an object with site, method and path")?;
        for key in params.keys() {
            if !matches!(
                key.as_str(),
                "requestId" | "site" | "method" | "path" | "query" | "body"
            ) {
                return Err(format!(
                    "unknown parameter '{key}' (use requestId, site, method, path, query and body)"
                ));
            }
        }
        let site = match params.get("site") {
            Some(Value::String(site)) => site.clone(),
            Some(_) => return Err("site must be a string".to_string()),
            None if sites.len() == 1 => sites.keys().next().cloned().unwrap_or_default(),
            None => {
                return Err(format!(
                    "site is required: one of {}",
                    sites.keys().cloned().collect::<Vec<_>>().join(", ")
                ))
            }
        };
        let Some(entry) = sites.get(&site) else {
            return Err(format!(
                "this plugin cannot use the WordPress site '{}'. Use one of: {}",
                site.chars().take(64).collect::<String>(),
                sites.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        };
        let method = match params.get("method").and_then(Value::as_str) {
            Some("GET") => reqwest::Method::GET,
            Some("POST") => reqwest::Method::POST,
            Some("PUT") => reqwest::Method::PUT,
            Some("PATCH") => reqwest::Method::PATCH,
            Some("DELETE") => reqwest::Method::DELETE,
            _ => return Err("method must be GET, POST, PUT, PATCH or DELETE".to_string()),
        };
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .ok_or("path is required (such as /wp-json/wp/v2/posts)")?;
        check_path(path)?;
        check_route(path, &method)?;
        let mut url = url::Url::parse(&format!(
            "{}{}",
            entry.base.as_str().trim_end_matches('/'),
            path
        ))
        .map_err(|e| format!("path: {e}"))?;
        // 組み立てたURLが、サイトの`/wp-json/`の下のままか
        let prefix = format!("{}{}", entry.base.path().trim_end_matches('/'), REST_PREFIX);
        if url.origin() != entry.base.origin() || !url.path().starts_with(&prefix) {
            return Err(format!("path must stay under {REST_PREFIX} of the site"));
        }
        match params.get("query") {
            None | Some(Value::Null) => {}
            Some(Value::Object(query)) => {
                let mut pairs = url.query_pairs_mut();
                for (key, value) in query {
                    if key.is_empty() {
                        return Err("query: a name is empty".to_string());
                    }
                    // NUL等の制御文字は、PHPがそこで名前を切る（`_method\0x`が
                    // `_method`になる）ので、名前に使わせない（PR #862のレビュー）
                    if key.chars().any(char::is_control) {
                        return Err(format!(
                            "query: the name {key:?} must not contain control characters"
                        ));
                    }
                    // WordPressが、要求の扱いを変える名前（#859）。`_method`は
                    // メソッドを上書きする（`GET`で書き込める）。`_envelope`・
                    // `_jsonp`は、答えの形を変える
                    if RESERVED_QUERY_NAMES
                        .iter()
                        .any(|reserved| php_variable_name(key).eq_ignore_ascii_case(reserved))
                    {
                        return Err(format!(
                            "query: '{key}' cannot be sent, because WordPress uses it to change how the request is handled"
                        ));
                    }
                    match value {
                        Value::Array(items) => {
                            // PHPは、同じ名前が続くと最後の値だけを残す。`include[]`の
                            // 形で送り、すべての値を渡す（PR #865のレビュー）。`meta[key]`の
                            // ように添字だけの名前も、`meta[key][]`にする（同じ添字への
                            // 代入になり、最後の値だけが残るため）
                            let name = if key.ends_with("[]") {
                                key.clone()
                            } else {
                                format!("{key}[]")
                            };
                            for item in items {
                                pairs.append_pair(&name, &scalar(key, item)?);
                            }
                        }
                        value => {
                            pairs.append_pair(key, &scalar(key, value)?);
                        }
                    }
                }
            }
            Some(_) => return Err("query must be an object".to_string()),
        }
        if url.query() == Some("") {
            url.set_query(None);
        }
        let body = match params.get("body") {
            None | Some(Value::Null) => None,
            Some(_) if method == reqwest::Method::GET => {
                return Err("body cannot be sent with GET".to_string())
            }
            Some(body) => Some(body.clone()),
        };
        Ok(Self {
            site,
            method,
            url,
            body,
        })
    }
}

/// PHPが、問い合わせの名前を変数の名前にするときの形（`php_register_variable_ex`。
/// PR #862のレビュー）。先頭の空白を除き、最初の`[`より後ろを捨て、空白と`.`を
/// `_`にする。` _method`・`.method`・`_method[]`も、WordPressには`_method`に見える
fn php_variable_name(key: &str) -> String {
    key.trim_start_matches(' ')
        .split('[')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c == ' ' || c == '.' { '_' } else { c })
        .collect()
}

/// 問い合わせの値（文字列・数・真偽値）
pub(super) fn scalar(key: &str, value: &Value) -> Result<String, String> {
    match value {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(format!(
            "query: the value of '{key}' must be a string, a number, a boolean or an array of them"
        )),
    }
}

/// パスを確かめる。`/wp-json/`で始まり、`check_path_shape`の形
fn check_path(path: &str) -> Result<(), String> {
    if !path.starts_with(REST_PREFIX) {
        return Err(format!("path must start with {REST_PREFIX}"));
    }
    check_path_shape(path)
}

/// パスの形を確かめる。`/`で始まり、`.`・`..`・空の区切り・`?`・`#`・`\`・
/// 空白・制御文字・`/`や`.`や`\`を`%`で書いたものを含まない
pub(super) fn check_path_shape(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err("path must start with /".to_string());
    }
    if path.len() > MAX_PATH_LEN {
        return Err(format!("path is longer than {MAX_PATH_LEN} bytes"));
    }
    if let Some(c) = path
        .chars()
        .find(|c| !c.is_ascii_graphic() || matches!(c, '?' | '#' | '\\'))
    {
        return Err(format!(
            "path must not contain {c:?} (write the query in query)"
        ));
    }
    let lower = path.to_ascii_lowercase();
    if ["%2e", "%2f", "%5c", "%00"]
        .iter()
        .any(|encoded| lower.contains(encoded))
    {
        return Err("path must not contain %2e, %2f, %5c or %00".to_string());
    }
    let segments: Vec<&str> = path[1..].split('/').collect();
    let last = segments.len() - 1;
    for (i, segment) in segments.iter().enumerate() {
        if (segment.is_empty() && i != last) || *segment == "." || *segment == ".." {
            return Err("path must not contain empty, . or .. segments".to_string());
        }
    }
    Ok(())
}

/// サイトに入るための資格情報を、プラグインが作り・変えられるルートを断る
/// （PR #865のレビュー）。WordPressは、`%`で書いた文字を戻し、大文字・小文字を
/// 区別せずにルートを選ぶので、同じ形にしてから比べる
/// - `application-passwords`の区切りのあるパス（新しいパスワードを作る）
/// - `batch`（中で、ほかのルートへの要求をまとめて送れる。ここの確かめを
///   すり抜ける）
/// - `wp/v2/users`への`GET`以外（ユーザーのパスワード・メールアドレスを変えられる）
/// - WooCommerceの`wc/<版>/customers`への`GET`以外（顧客のパスワードを変えられる。
///   `customers/batch`も含む。PR #868のレビュー）
fn check_route(path: &str, method: &reqwest::Method) -> Result<(), String> {
    let decoded = urlencoding::decode(path)
        .map_err(|_| "path: the %-encoded characters are not UTF-8".to_string())?
        .to_lowercase();
    let segments: Vec<&str> = decoded[REST_PREFIX.len()..]
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if let Some(segment) = segments
        .iter()
        .find(|segment| BLOCKED_PATH_SEGMENTS.contains(segment))
    {
        return Err(format!(
            "path must not contain {segment}: mcp-rs does not let plugins create or read the site's credentials"
        ));
    }
    if segments.first() == Some(&"batch") {
        return Err(
            "path: the batch API cannot be used through mcp-rs (send each request on its own)"
                .to_string(),
        );
    }
    if segments.starts_with(&["wp", "v2", "users"]) && *method != reqwest::Method::GET {
        return Err(
            "path: only GET can be sent to /wp-json/wp/v2/users (a plugin must not change the users' passwords or e-mail addresses)"
                .to_string(),
        );
    }
    if segments.first() == Some(&"wc")
        && segments.get(2) == Some(&"customers")
        && *method != reqwest::Method::GET
    {
        return Err(
            "path: only GET can be sent to /wp-json/wc/*/customers (a plugin must not change the customers' passwords)"
                .to_string(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(url: &str) -> WordPressConfig {
        let mut config: WordPressConfig = toml::from_str(&format!(
            "url = \"{url}\"\nusername = \"user\"\npassword = \"secret\"\nenabled = true\n"
        ))
        .unwrap();
        config.enabled = Some(true);
        config
    }

    fn plugin(sites: &[&str]) -> PluginConfig {
        let mut config = crate::plugin_proxy::tests::test_plugin_config("shop");
        config.wordpress_sites = sites.iter().map(|s| s.to_string()).collect();
        config
    }

    fn wordpress(base: &str, sites: &[&str]) -> Arc<PluginWordPress> {
        let all = WordPressSites::from_list(vec![
            ("blog".to_string(), site(base)),
            ("shop".to_string(), site(&format!("{base}/shop"))),
        ]);
        PluginWordPress::for_plugin(&plugin(sites), &all, Arc::new(AuditLogger::with_defaults()))
            .unwrap()
            .unwrap()
    }

    fn parse(params: Value) -> Result<Request, String> {
        let wp = wordpress("https://example.com", &["blog", "shop"]);
        Request::parse(&params, &wp.sites)
    }

    #[test]
    fn test_no_sites_means_no_relay() {
        let none = PluginWordPress::for_plugin(
            &plugin(&[]),
            &WordPressSites::default(),
            Arc::new(AuditLogger::with_defaults()),
        )
        .unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn test_only_sites_in_use() {
        let all =
            WordPressSites::from_list(vec![("blog".to_string(), site("https://example.com"))]);
        let e = check(&plugin(&["other"]), &all).unwrap_err();
        assert!(e.contains("'other' is not a WordPress site in use"), "{e}");
        assert!(e.contains("blog"), "{e}");
        let e = check(&plugin(&["blog"]), &WordPressSites::default()).unwrap_err();
        assert!(e.contains("[handlers.wordpress] is not enabled"), "{e}");
        let e = check(&plugin(&["blog", "blog"]), &all).unwrap_err();
        assert!(e.contains("twice"), "{e}");
        assert!(check(&plugin(&["blog"]), &all).is_ok());
        let http =
            WordPressSites::from_list(vec![("blog".to_string(), site("http://example.com"))]);
        assert!(check(&plugin(&["blog"]), &http)
            .unwrap_err()
            .contains("https://"));
    }

    #[test]
    fn test_only_selected_sites_are_given() {
        let wp = wordpress("https://example.com", &["shop"]);
        assert_eq!(wp.site_names(), vec!["shop".to_string()]);
        assert_eq!(wp.capability(), json!({ "sites": ["shop"] }));
        let e = Request::parse(
            &json!({ "site": "blog", "method": "GET", "path": "/wp-json/" }),
            &wp.sites,
        )
        .unwrap_err();
        assert!(e.contains("cannot use the WordPress site 'blog'"), "{e}");
        // サイトが1つなら、`site`を省ける
        let request = Request::parse(
            &json!({ "method": "GET", "path": "/wp-json/wc/v3/products" }),
            &wp.sites,
        )
        .unwrap();
        assert_eq!(request.site, "shop");
        assert_eq!(
            request.url.as_str(),
            "https://example.com/shop/wp-json/wc/v3/products"
        );
    }

    #[test]
    fn test_builds_url_under_rest_api() {
        let request = parse(json!({
            "site": "shop",
            "method": "GET",
            "path": "/wp-json/wc/v3/products",
            "query": { "per_page": 10, "status": "publish", "include": [1, 2], "x": true }
        }))
        .unwrap();
        assert_eq!(request.method, reqwest::Method::GET);
        assert_eq!(
            request.url.as_str(),
            "https://example.com/shop/wp-json/wc/v3/products?per_page=10&status=publish&include%5B%5D=1&include%5B%5D=2&x=true"
        );
        // PHPには、配列として2つとも届く（同じ名前を2回送ると、最後だけが残る）
        let include: Vec<String> = request
            .url
            .query_pairs()
            .filter(|(k, _)| k == "include[]")
            .map(|(_, v)| v.into_owned())
            .collect();
        assert_eq!(include, ["1", "2"]);
        // 名前が`[]`で終われば、そのまま使う
        let request = parse(json!({
            "site": "shop",
            "method": "GET",
            "path": "/wp-json/wc/v3/products",
            "query": { "include[]": ["1", "2"] }
        }))
        .unwrap();
        assert_eq!(request.url.query(), Some("include%5B%5D=1&include%5B%5D=2"));
        // 添字だけの名前は`[]`を足す（同じ添字への代入では、最後だけが残る）
        let request = parse(json!({
            "site": "shop",
            "method": "GET",
            "path": "/wp-json/wc/v3/products",
            "query": { "meta[key]": ["a", "b"] }
        }))
        .unwrap();
        assert_eq!(
            request.url.query(),
            Some("meta%5Bkey%5D%5B%5D=a&meta%5Bkey%5D%5B%5D=b")
        );
        assert!(request.body.is_none());
        let request = parse(json!({
            "site": "blog",
            "method": "POST",
            "path": "/wp-json/redirection/v1/redirect",
            "body": { "url": "/old" }
        }))
        .unwrap();
        assert_eq!(
            request.url.as_str(),
            "https://example.com/wp-json/redirection/v1/redirect"
        );
        assert_eq!(request.body, Some(json!({ "url": "/old" })));
        // サイトが2つなら、`site`が要る
        let e = parse(json!({ "method": "GET", "path": "/wp-json/" })).unwrap_err();
        assert!(e.contains("site is required"), "{e}");
    }

    #[test]
    fn test_rejects_paths_outside_rest_api() {
        for path in [
            "/wp-admin/",
            "wp-json/wp/v2/posts",
            "/wp-json/../wp-login.php",
            "/wp-json/%2e%2e/wp-login.php",
            "/wp-json/%2E%2E/x",
            "/wp-json/a%2fb",
            "/wp-json//evil.example.com/",
            "/wp-json/./x",
            "/wp-json/a?b=c",
            "/wp-json/a#b",
            "/wp-json/a b",
            "/wp-json/a\\b",
            "/wp-json/\u{3042}",
            "/wp-json/wp/v2/users/me/application-passwords",
            "/wp-json/wp/v2/users/1/Application-Passwords/introspect",
            "/wp-json/wp/v2/users/me/%61pplication-passwords",
            "/wp-json/batch/v1",
            "/wp-json/Batch/v1",
        ] {
            let e = parse(json!({ "site": "blog", "method": "GET", "path": path })).unwrap_err();
            assert!(e.starts_with("path"), "{path}: {e}");
        }
        // ユーザーは読めるが、変えられない（パスワードを変えて、中継を通らずに
        // 入れないように。PR #865のレビュー）
        for path in [
            "/wp-json/wp/v2/users/me",
            "/wp-json/wp/v2/users/1",
            "/wp-json/WP/V2/Users/1",
            "/wp-json/wp/v2/%75sers/1",
        ] {
            for method in ["POST", "PUT", "PATCH", "DELETE"] {
                let e =
                    parse(json!({ "site": "blog", "method": method, "path": path })).unwrap_err();
                assert!(e.contains("only GET"), "{method} {path}: {e}");
            }
        }
        assert!(parse(
            json!({ "site": "blog", "method": "GET", "path": "/wp-json/wp/v2/users/me" })
        )
        .is_ok());
        // WooCommerceの顧客も、読めるが変えられない（PR #868のレビュー）
        for path in [
            "/wp-json/wc/v3/customers",
            "/wp-json/wc/v3/customers/5",
            "/wp-json/wc/v3/customers/batch",
            "/wp-json/WC/v2/Customers/5",
        ] {
            for method in ["POST", "PUT", "PATCH", "DELETE"] {
                let e =
                    parse(json!({ "site": "blog", "method": method, "path": path })).unwrap_err();
                assert!(e.contains("only GET"), "{method} {path}: {e}");
            }
        }
        assert!(parse(
            json!({ "site": "blog", "method": "GET", "path": "/wp-json/wc/v3/customers/5" })
        )
        .is_ok());
        assert!(parse(
            json!({ "site": "blog", "method": "PUT", "path": "/wp-json/wc/v3/products/5" })
        )
        .is_ok());
        let long = format!("/wp-json/{}", "a".repeat(MAX_PATH_LEN));
        assert!(parse(json!({ "site": "blog", "method": "GET", "path": long })).is_err());
    }

    #[test]
    fn test_rejects_bad_params() {
        for (params, expected) in [
            (json!("x"), "params must be an object"),
            (
                json!({ "site": "blog", "method": "HEAD", "path": "/wp-json/" }),
                "method must be",
            ),
            (
                json!({ "site": "blog", "method": "GET" }),
                "path is required",
            ),
            (
                json!({ "site": 1, "method": "GET", "path": "/wp-json/" }),
                "site must be a string",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "headers": {} }),
                "unknown parameter 'headers'",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "body": {} }),
                "body cannot be sent with GET",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": "a=b" }),
                "query must be an object",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "a": {} } }),
                "query: the value of 'a'",
            ),
            // WordPressがメソッドを上書きする`_method`等（#859）
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "_method": "DELETE" } }),
                "query: '_method' cannot be sent",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "_METHOD": "DELETE" } }),
                "query: '_METHOD' cannot be sent",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "_jsonp": "f" } }),
                "query: '_jsonp' cannot be sent",
            ),
            // 送り先のルートを変える`rest_route`（PR #865のレビュー）
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "rest.route": "/wp/v2/users" } }),
                "query: 'rest.route' cannot be sent",
            ),
            // PHPが`_method`に変える名前（PR #862のレビュー）
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { ".method": "DELETE" } }),
                "query: '.method' cannot be sent",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { " _method": "DELETE" } }),
                "query: ' _method' cannot be sent",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "_method[x]": "DELETE" } }),
                "query: '_method[x]' cannot be sent",
            ),
            // PHPはNULで名前を切る（PR #862のレビュー）
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/", "query": { "_method\u{0}x": "DELETE" } }),
                "must not contain control characters",
            ),
        ] {
            let e = parse(params).unwrap_err();
            assert!(e.contains(expected), "{e}");
        }
    }

    /// 監査ログには、名前空間とルートの最初の区切りと、数字の区切りだけを
    /// 残す（PR #856のレビュー）
    #[test]
    fn test_audit_path_hides_free_segments() {
        assert_eq!(audit_path("/wp-json/", "/"), "/wp-json/");
        assert_eq!(
            audit_path("/wp-json/wc/v3/products/123", "/"),
            "/wp-json/wc/v3/products/123"
        );
        assert_eq!(
            audit_path("/shop/wp-json/x/v1/reset/s3cret-token/", "/shop"),
            "/wp-json/x/v1/reset/*/"
        );
        assert_eq!(
            audit_path("/wp-json/wp/v2/posts/5/revisions/7", "/"),
            "/wp-json/wp/v2/posts/5/*/7"
        );
    }

    /// 止めるときは、数え始めた（送るタスクがまだ動いていない）要求も、
    /// 終わるまで待つ（PR #856のレビュー）
    #[tokio::test]
    async fn test_wait_until_idle_waits_for_started_relays() {
        let wp = wordpress("https://example.com", &["blog"]);
        // 何も無ければ、すぐ戻る
        let started = std::time::Instant::now();
        wp.wait_until_idle(Duration::from_secs(5)).await;
        assert!(started.elapsed() < Duration::from_secs(1));
        // 数え始めた要求があれば、落とすまで待つ
        let ticket = wp.start_relay();
        let started = std::time::Instant::now();
        tokio::join!(wp.wait_until_idle(Duration::from_secs(5)), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(ticket);
        });
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(300) && waited < Duration::from_secs(4),
            "{waited:?}"
        );
    }

    #[tokio::test]
    async fn test_relay_does_not_send_after_the_call_is_cancelled() {
        // 送る前に取り消された要求は、送らず、監査ログにも残さない（PR #865の
        // レビュー）。example.comには送らない（送れば、つながらない誤りになる）
        let wp = wordpress("https://example.com", &["blog"]);
        let e = wp
            .relay(
                &json!({ "site": "blog", "method": "POST", "path": "/wp-json/wp/v2/posts" }),
                wp.start_relay(),
                Some(crate::mcp::CallCancellation::already_cancelled()),
            )
            .await
            .unwrap_err();
        assert_eq!(e["code"], json!(CANCELLED));
        assert!(wp.audit_logger.get_all_entries().await.is_empty());
    }

    #[tokio::test]
    async fn test_relay_rejects_before_sending_and_audits() {
        let wp = wordpress("https://example.com", &["blog"]);
        let e = wp
            .relay(
                &json!({ "method": "GET", "path": "/wp-admin/" }),
                wp.start_relay(),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(e["code"], json!(INVALID_PARAMS));
        // 確かめで断った要求は、送らず、監査ログにも残さない（送っていない）
        assert!(wp.audit_logger.get_all_entries().await.is_empty());
    }
}
