//! プラグインに、WordPress以外のサイトのAPIを使わせる（#841。microCMS等の
//! ヘッドレスCMS）。
//!
//! WordPressの中継（#787、`wordpress.rs`）と同じ形で、プラグインには
//! APIキーもURLも渡さない。プラグインは、ツールの呼び出しの最中に、MCPの
//! 接続（標準入出力）で`mcp-rs/api/request`の要求を本体に送り、本体が
//! 資格情報ストアのヘッダーを付けて、そのサイトへ送る。
//!
//! - 使えるのは、`[[plugins]]`の`api_sites`に書いた、`[api_sites.<名前>]`の
//!   サイトだけ
//! - 送れるのは、サイトの`url`の`path_prefix`の下だけ（ほかのホスト・パスには
//!   送らない。転送（リダイレクト）も追わない）。ヘッダーは、プラグインが
//!   決められない（本体が付けるのは、資格情報ストアのヘッダーだけ）
//! - ツールの呼び出しの最中だけ受け付ける
//! - 1回ずつ監査ログに残し、サイトの`rate_limit`で回数を制限する

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde_json::{json, Map, Value};
use tracing::warn;

use super::relay::{InFlight, RelayTicket, SiteRelay};
use super::wordpress::{
    check_path_shape, error, read_body, scalar, without_url, CANCELLED, DEFAULT_TIMEOUT_SECS,
    INTERNAL_ERROR, INVALID_PARAMS, RATE_LIMITED,
};
use crate::config::{ApiSiteConfig, McpConfig, PluginConfig, RateLimitConfig};
use crate::security::keyring_store::{
    check_api_site_url, load_api_site_credentials, OsKeyring, SecretStore,
};
use crate::security::{AuditCategory, AuditLevel, AuditLogEntry, AuditLogger, RateLimiter};

/// プラグインが本体に送る要求の名前
pub const REQUEST_METHOD: &str = "mcp-rs/api/request";

/// プラグインに、使えるサイトの名前（`,`区切り）を知らせる環境変数
pub const SITES_ENV_VAR: &str = "MCP_RS_API_SITES";

/// `initialize`の`capabilities.experimental`で、使えるサイトを知らせる名前
pub const CAPABILITY: &str = "mcp-rs/api";

/// プラグインに返す、サイトの応答のヘッダー
const RESPONSE_HEADERS: &[&str] = &["content-type", "link", "retry-after", "x-total-count"];

/// 監査ログに、そのまま残すパスの区切りの数（サイトのフォルダより後ろ。
/// `path_prefix`の区切りも数に入れる）
const KEPT_SEGMENTS: usize = 3;

/// 資格情報を解決した、1つのサイト
#[derive(Clone)]
struct ResolvedSite {
    /// サイトのURL（末尾の`/`を除く）
    base: url::Url,
    /// 送ってよいパスの範囲（`/`で始まり、`/`で終わる）
    path_prefix: String,
    header: reqwest::header::HeaderName,
    value: SecretString,
    timeout: Duration,
    rate_limit: RateLimitConfig,
}

/// 設定ファイルの`[api_sites.<名前>]`（名前と、資格情報を解決したサイト。
/// 解決できなかったサイトは、その理由）。プラグインの`api_sites`は、この
/// 中から選ぶ
#[derive(Clone, Default)]
pub struct ApiSites(Arc<Vec<(String, Result<ResolvedSite, String>)>>);

impl ApiSites {
    /// 設定ファイルから作る。APIキーは、OSの資格情報ストアから読む
    pub fn from_config(config: &McpConfig) -> Self {
        Self::from_config_with(config, &OsKeyring)
    }

    /// `from_config`の本体。`store`は、APIキーを読む先
    pub fn from_config_with(config: &McpConfig, store: &dyn SecretStore) -> Self {
        let sites = config
            .api_sites
            .iter()
            .filter(|(_, site)| site.enabled.unwrap_or(true))
            .map(|(name, site)| (name.clone(), resolve(name, site, store)))
            .collect();
        Self(Arc::new(sites))
    }

    fn names(&self) -> Vec<&str> {
        self.0.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// プラグインの`api_sites`を確かめ、使うサイトを返す（名前の順）
    fn select(&self, config: &PluginConfig) -> Result<Vec<(String, ResolvedSite)>, String> {
        let mut selected: Vec<(String, ResolvedSite)> = Vec::new();
        for name in &config.api_sites {
            let name = name.trim();
            if name.contains(',') {
                // `MCP_RS_API_SITES`はコンマで区切るので、区別できなくなる
                return Err(format!("api_sites: '{name}' must not contain a comma"));
            }
            if selected.iter().any(|(n, _)| n == name) {
                return Err(format!("api_sites: '{name}' is written twice"));
            }
            let Some((_, site)) = self.0.iter().find(|(n, _)| n == name) else {
                let names = self.names();
                return Err(if names.is_empty() {
                    format!(
                        "api_sites: '{name}' is not in [api_sites] of the config file (a site with enabled = false cannot be used)"
                    )
                } else {
                    format!(
                        "api_sites: '{name}' is not in [api_sites] of the config file. Use one of: {} (a site with enabled = false cannot be used)",
                        names.join(", ")
                    )
                });
            };
            let site = site
                .as_ref()
                .map_err(|e| format!("api_sites: '{name}': {e}"))?;
            selected.push((name.to_string(), site.clone()));
        }
        selected.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(selected)
    }
}

/// `[api_sites.<名前>]`の設定と、資格情報ストアの項目を確かめる
fn resolve(
    name: &str,
    site: &ApiSiteConfig,
    store: &dyn SecretStore,
) -> Result<ResolvedSite, String> {
    let url = site.url.trim();
    // 資格情報ストアに入れるときと同じ検査
    let base = check_api_site_url(url)?;
    let path_prefix = encoded_path_prefix(&base, &path_prefix(site.path_prefix.as_deref())?)?;
    let credentials = load_api_site_credentials(store, &site.keyring, url)?;
    let header = reqwest::header::HeaderName::from_bytes(credentials.header.as_bytes())
        .map_err(|_| format!("the header of the keyring entry for '{name}' is not valid"))?;
    Ok(ResolvedSite {
        base,
        path_prefix,
        header,
        value: SecretString::from(credentials.value.to_string()),
        timeout: Duration::from_secs(site.timeout_seconds.unwrap_or(DEFAULT_TIMEOUT_SECS)),
        rate_limit: site.rate_limit.clone().unwrap_or_default(),
    })
}

/// `path_prefix`を、`/`で始まり`/`で終わる形にする。省けば`/`
fn path_prefix(prefix: Option<&str>) -> Result<String, String> {
    let prefix = prefix.map(str::trim).unwrap_or("/");
    if prefix == "/" {
        return Ok(prefix.to_string());
    }
    let prefix = format!("{}/", prefix.trim_end_matches('/'));
    // 末尾の`/`を補った形で確かめる（長さの上限を超えないように）
    check_path_shape(&prefix).map_err(|e| format!("path_prefix: {e}"))?;
    Ok(prefix)
}

/// `path_prefix`を、URLのパーサーが作る形（`{`等をエンコードした形）にそろえる。
/// 要求のURLも同じパーサーで組み立てるので、同じ形で比べられる
fn encoded_path_prefix(base: &url::Url, prefix: &str) -> Result<String, String> {
    let base_path = base.path().trim_end_matches('/');
    let joined = url::Url::parse(&format!("{}{prefix}", base.as_str().trim_end_matches('/')))
        .map_err(|e| format!("path_prefix: {e}"))?;
    let encoded = joined
        .path()
        .strip_prefix(base_path)
        .filter(|p| p.starts_with('/') && joined.origin() == base.origin())
        .ok_or_else(|| "path_prefix: it must stay under the url".to_string())?;
    check_path_shape(encoded).map_err(|e| format!("path_prefix: {e}"))?;
    Ok(encoded.to_string())
}

/// `api_sites`が使えるか（`mcp-rs check`。起動せずに確かめる）
pub fn check(config: &PluginConfig, sites: &ApiSites) -> Result<(), String> {
    sites.select(config).map(|_| ())
}

/// 1つのサイト
struct Site {
    resolved: ResolvedSite,
    rate_limiter: RateLimiter,
}

/// 1つのプラグインが使えるサイトと、送るためのHTTPクライアント
pub struct PluginApi {
    plugin: String,
    sites: BTreeMap<String, Site>,
    client: reqwest::Client,
    audit_logger: Arc<AuditLogger>,
    in_flight: InFlight,
}

impl PluginApi {
    /// プラグインの`api_sites`から作る。書いていなければ`None`
    pub fn for_plugin(
        config: &PluginConfig,
        sites: &ApiSites,
        audit_logger: Arc<AuditLogger>,
    ) -> Result<Option<Arc<Self>>, String> {
        if config.api_sites.is_empty() {
            return Ok(None);
        }
        let sites = sites
            .select(config)?
            .into_iter()
            .map(|(name, resolved)| {
                let rate_limiter = RateLimiter::new(resolved.rate_limit.clone());
                (
                    name,
                    Site {
                        resolved,
                        rate_limiter,
                    },
                )
            })
            .collect();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .user_agent(concat!("mcp-rs/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            // 転送先へ資格情報を送らない
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("api_sites: could not build the HTTP client: {e}"))?;
        Ok(Some(Arc::new(Self {
            plugin: config.name.clone(),
            sites,
            client,
            audit_logger,
            in_flight: InFlight::default(),
        })))
    }

    /// 使えるサイトの名前（名前の順）
    pub fn site_names(&self) -> Vec<String> {
        self.sites.keys().cloned().collect()
    }

    async fn relay_inner(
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
            "api:{} {} {}",
            request.site,
            request.method,
            audit_path(request.url.path(), &site.resolved)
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
            Ok(()) => self.send(&site.resolved, request).await,
        };
        self.audit(&target, &result, started).await;
        result
    }

    async fn send(&self, site: &ResolvedSite, request: Request) -> Result<Value, Value> {
        let mut value = reqwest::header::HeaderValue::from_str(site.value.expose_secret())
            .map_err(|_| {
                error(
                    INTERNAL_ERROR,
                    format!(
                        "the API key of '{}' is not a valid header value",
                        request.site
                    ),
                )
            })?;
        value.set_sensitive(true);
        let mut builder = self
            .client
            .request(request.method.clone(), request.url)
            .timeout(site.timeout)
            .header(site.header.clone(), value)
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let response = builder.send().await.map_err(|e| {
            error(
                INTERNAL_ERROR,
                format!(
                    "could not reach the API site '{}': {}",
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
            // 受け取った状態は、監査ログに残す（作った後に本文を読めなくても、
            // 作ったことが分かるように）
            let mut error = error(
                INTERNAL_ERROR,
                format!(
                    "could not read the response of the API site '{}': {e}",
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
            format!("Plugin API request: {target} - {status}"),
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
impl SiteRelay for PluginApi {
    fn request_method(&self) -> &'static str {
        REQUEST_METHOD
    }

    fn capability(&self) -> (&'static str, Value) {
        (CAPABILITY, json!({ "sites": self.site_names() }))
    }

    fn target_name(&self) -> &'static str {
        "the API site"
    }

    fn start_relay(&self) -> RelayTicket {
        self.in_flight.start()
    }

    /// 送る前に取り消されていたら、送らない。送り始めた要求は、取り消されても
    /// 終わりまで進め、監査ログに残す
    async fn relay(
        &self,
        params: &Value,
        ticket: RelayTicket,
        cancel: Option<crate::mcp::CallCancellation>,
    ) -> Result<Value, Value> {
        self.relay_inner(params, ticket, cancel).await
    }

    async fn wait_until_idle(&self, timeout: Duration) {
        self.in_flight
            .wait_until_idle(timeout, &self.plugin, "an API site")
            .await;
    }
}

/// 監査ログに残すパス。サイトのフォルダを除いた後ろの、最初の`KEPT_SEGMENTS`個の
/// 区切り（`api/v1/blogs`等。`path_prefix`の区切りも数に入れるので、`path_prefix`
/// を長くしても、残す区切りは増えない）と、数字だけの区切り（ID）を残し、ほかの
/// 区切りは`*`にする。`@`を含む区切り（メールアドレス等）は、最初の区切りでも
/// 残さない（パスで受け取る値を残さないように。WordPressの中継と同じ考え）。
/// `path_prefix`は設定の値なので、そのまま残す
fn audit_path(path: &str, site: &ResolvedSite) -> String {
    let base = site.base.path().trim_end_matches('/');
    let path = path.strip_prefix(base).unwrap_or(path);
    let rest = path.strip_prefix(&site.path_prefix).unwrap_or("");
    // `path_prefix`の区切りの数（`/`は0個、`/api/v1/`は2個）
    let prefix_segments = site
        .path_prefix
        .split('/')
        .filter(|s| !s.is_empty())
        .count();
    let segments: Vec<&str> = rest
        .split('/')
        .enumerate()
        .map(|(i, segment)| {
            if segment.is_empty()
                || segment.bytes().all(|b| b.is_ascii_digit())
                || (prefix_segments + i < KEPT_SEGMENTS && !has_at_sign(segment))
            {
                segment
            } else {
                "*"
            }
        })
        .collect();
    format!("{}{}", site.path_prefix, segments.join("/"))
}

/// パスの区切りに`@`があるか。パスはエンコードした形なので、`%40`も見る
/// （PR #911のレビュー）
fn has_at_sign(segment: &str) -> bool {
    segment.contains('@') || segment.to_ascii_lowercase().contains("%40")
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
                "this plugin cannot use the API site '{}'. Use one of: {}",
                site.chars().take(64).collect::<String>(),
                sites.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        };
        let entry = &entry.resolved;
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
            .ok_or_else(|| format!("path is required (under {})", entry.path_prefix))?;
        check_path_shape(path)?;
        let mut url = url::Url::parse(&format!(
            "{}{}",
            entry.base.as_str().trim_end_matches('/'),
            path
        ))
        .map_err(|e| format!("path: {e}"))?;
        // 組み立てたURLが、サイトの`path_prefix`の下のままか。`path_prefix`は
        // URLのパーサーが作る形にそろえてあるので、組み立てた後のパスと比べる
        if url.origin() != entry.base.origin() {
            return Err(format!(
                "path must stay under {} of the site",
                entry.path_prefix
            ));
        }
        let prefix = format!(
            "{}{}",
            entry.base.path().trim_end_matches('/'),
            entry.path_prefix
        );
        if !url.path().starts_with(&prefix) {
            return Err(format!("path must start with {}", entry.path_prefix));
        }
        match params.get("query") {
            None | Some(Value::Null) => {}
            Some(Value::Object(query)) => {
                let mut pairs = url.query_pairs_mut();
                for (key, value) in query {
                    if key.is_empty() {
                        return Err("query: a name is empty".to_string());
                    }
                    if key.chars().any(char::is_control) {
                        return Err(format!(
                            "query: the name {key:?} must not contain control characters"
                        ));
                    }
                    match value {
                        // 配列は、同じ名前で値を並べる（`name=a&name=b`）
                        Value::Array(items) => {
                            for item in items {
                                pairs.append_pair(key, &scalar(key, item)?);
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

#[cfg(test)]
impl ApiSites {
    /// テスト用。資格情報ストアの代わりに、`store`から読む
    pub(crate) fn from_sites(sites: &[(&str, ApiSiteConfig)], store: &dyn SecretStore) -> Self {
        let mut config = McpConfig::default();
        for (name, site) in sites {
            config.api_sites.insert(name.to_string(), site.clone());
        }
        Self::from_config_with(&config, store)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::security::keyring_store::{
        store_api_site_credentials, ApiSiteKeyringCredentials, MemoryStore,
    };
    use zeroize::Zeroizing;

    pub(crate) fn site_config(url: &str, keyring: &str) -> ApiSiteConfig {
        toml::from_str(&format!("url = \"{url}\"\nkeyring = \"{keyring}\"\n")).unwrap()
    }

    pub(crate) fn store_with_key(name: &str, url: &str) -> MemoryStore {
        let store = MemoryStore::default();
        store_api_site_credentials(
            &store,
            name,
            &ApiSiteKeyringCredentials {
                site_url: url.to_string(),
                header: "X-MICROCMS-API-KEY".to_string(),
                value: Zeroizing::new("secret-key".to_string()),
            },
        )
        .unwrap();
        store
    }

    fn plugin(sites: &[&str]) -> PluginConfig {
        let mut config = crate::plugin_proxy::tests::test_plugin_config("cms");
        config.api_sites = sites.iter().map(|s| s.to_string()).collect();
        config
    }

    fn microcms(prefix: Option<&str>) -> Arc<PluginApi> {
        let store = store_with_key("blog", "https://example.microcms.io");
        let mut config = site_config("https://example.microcms.io", "blog");
        config.path_prefix = prefix.map(str::to_string);
        let sites = ApiSites::from_sites(&[("blog", config)], &store);
        PluginApi::for_plugin(
            &plugin(&["blog"]),
            &sites,
            Arc::new(AuditLogger::with_defaults()),
        )
        .unwrap()
        .unwrap()
    }

    fn parse(api: &PluginApi, params: Value) -> Result<Request, String> {
        Request::parse(&params, &api.sites)
    }

    #[test]
    fn test_no_sites_means_no_relay() {
        let none = PluginApi::for_plugin(
            &plugin(&[]),
            &ApiSites::default(),
            Arc::new(AuditLogger::with_defaults()),
        )
        .unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn test_only_configured_sites_with_keys() {
        let store = store_with_key("blog", "https://example.microcms.io");
        let mut disabled = site_config("https://example.microcms.io", "blog");
        disabled.enabled = Some(false);
        let sites = ApiSites::from_sites(
            &[
                ("blog", site_config("https://example.microcms.io", "blog")),
                // 資格情報ストアの項目と、オリジンが違う
                ("other", site_config("https://other.microcms.io", "blog")),
                ("plain", site_config("http://example.microcms.io", "blog")),
                (
                    "missing",
                    site_config("https://example.microcms.io", "none"),
                ),
                ("off", disabled),
            ],
            &store,
        );
        assert!(check(&plugin(&["blog"]), &sites).is_ok());
        let e = check(&plugin(&["shop"]), &sites).unwrap_err();
        assert!(e.contains("Use one of: blog, missing, other, plain"), "{e}");
        let e = check(&plugin(&["off"]), &sites).unwrap_err();
        assert!(e.contains("enabled = false"), "{e}");
        let e = check(&plugin(&["other"]), &sites).unwrap_err();
        assert!(e.contains("not sent to another site"), "{e}");
        let e = check(&plugin(&["plain"]), &sites).unwrap_err();
        assert!(e.contains("https://"), "{e}");
        let e = check(&plugin(&["missing"]), &sites).unwrap_err();
        assert!(e.contains("api-site-keyring set none"), "{e}");
        let e = check(&plugin(&["blog", "blog"]), &sites).unwrap_err();
        assert!(e.contains("written twice"), "{e}");
        // `MCP_RS_API_SITES`の区切りと区別できない名前
        let e = check(&plugin(&["blog,shop"]), &sites).unwrap_err();
        assert!(e.contains("comma"), "{e}");
        // どの文にも、APIキーを出さない
        for name in ["other", "plain", "missing"] {
            let e = check(&plugin(&[name]), &sites).unwrap_err();
            assert!(!e.contains("secret-key"), "{e}");
        }
    }

    #[test]
    fn test_builds_url_under_path_prefix() {
        let api = microcms(Some("/api/v1"));
        let request = parse(
            &api,
            json!({
                "requestId": 3,
                "method": "GET",
                "path": "/api/v1/blogs",
                "query": { "limit": 10, "filters": "title[contains]a b", "ids": ["a", "b"] }
            }),
        )
        .unwrap();
        assert_eq!(request.site, "blog");
        assert_eq!(
            request.url.as_str(),
            "https://example.microcms.io/api/v1/blogs?limit=10&filters=title%5Bcontains%5Da+b&ids=a&ids=b"
        );
        assert!(request.body.is_none());
        let request = parse(
            &api,
            json!({ "method": "POST", "path": "/api/v1/blogs", "query": { "status": "draft" }, "body": { "title": "t" } }),
        )
        .unwrap();
        assert_eq!(request.body, Some(json!({ "title": "t" })));
    }

    #[test]
    fn test_rejects_paths_outside_prefix() {
        let api = microcms(Some("/api/v1/"));
        for path in [
            "/api/v2/blogs",
            "/api/v1",
            "/api/v1/../v2/blogs",
            "/api/v1/%2e%2e/v2",
            "/api/v1/blogs?x=1",
            "/api/v1//blogs",
            "api/v1/blogs",
            "/api/v1/blogs#a",
        ] {
            assert!(
                parse(&api, json!({ "method": "GET", "path": path })).is_err(),
                "{path}"
            );
        }
        // `path_prefix`を省けば、URLの下のすべて
        let api = microcms(None);
        assert!(parse(&api, json!({ "method": "GET", "path": "/api/v2/blogs" })).is_ok());
        assert!(parse(&api, json!({ "method": "GET", "path": "/../x" })).is_err());
    }

    #[test]
    fn test_rejects_bad_params() {
        let api = microcms(None);
        for params in [
            json!("x"),
            json!({ "method": "GET", "path": "/a", "headers": { "Host": "x" } }),
            json!({ "site": "shop", "method": "GET", "path": "/a" }),
            json!({ "method": "TRACE", "path": "/a" }),
            json!({ "method": "GET" }),
            json!({ "method": "GET", "path": "/a", "body": {} }),
            json!({ "method": "GET", "path": "/a", "query": "x=1" }),
            json!({ "method": "GET", "path": "/a", "query": { "": 1 } }),
            json!({ "method": "GET", "path": "/a", "query": { "a\u{0}": 1 } }),
            json!({ "method": "GET", "path": "/a", "query": { "a": {} } }),
        ] {
            assert!(parse(&api, params.clone()).is_err(), "{params}");
        }
    }

    #[test]
    fn test_path_prefix() {
        assert_eq!(path_prefix(None).unwrap(), "/");
        assert_eq!(path_prefix(Some("/api/v1")).unwrap(), "/api/v1/");
        assert_eq!(path_prefix(Some(" /api/v1/ ")).unwrap(), "/api/v1/");
        assert!(path_prefix(Some("api")).is_err());
        assert!(path_prefix(Some("/a/../b")).is_err());
        // 末尾の`/`を補うと、長さの上限を超える
        assert!(path_prefix(Some(&format!("/{}", "a".repeat(2047)))).is_err());
        // 補っても上限の内なら使える
        assert!(path_prefix(Some(&format!("/{}", "a".repeat(2046)))).is_ok());
    }

    #[test]
    fn test_rejects_url_with_password() {
        let store = store_with_key("blog", "https://example.microcms.io");
        let sites = ApiSites::from_sites(
            &[(
                "blog",
                site_config("https://:pw@example.microcms.io", "blog"),
            )],
            &store,
        );
        let e = check(&plugin(&["blog"]), &sites).unwrap_err();
        assert!(e.contains("password"), "{e}");
        assert!(!e.contains("pw@"), "{e}");
    }

    #[test]
    fn test_compares_encoded_path_prefix() {
        let api = microcms(Some("/api/{draft}/"));
        assert_eq!(api.sites["blog"].resolved.path_prefix, "/api/%7Bdraft%7D/");
        for path in ["/api/{draft}/blogs", "/api/%7Bdraft%7D/blogs"] {
            let request = parse(&api, json!({ "method": "GET", "path": path })).unwrap();
            assert_eq!(
                request.url.as_str(),
                "https://example.microcms.io/api/%7Bdraft%7D/blogs"
            );
        }
        assert!(parse(&api, json!({ "method": "GET", "path": "/api/draft/blogs" })).is_err());
    }

    #[test]
    fn test_audit_path_hides_free_segments() {
        let api = microcms(None);
        let site = &api.sites["blog"].resolved;
        assert_eq!(
            audit_path("/api/v1/blogs/abc123/x/42", site),
            "/api/v1/blogs/*/*/42"
        );
        assert_eq!(audit_path("/users/alice@example.com/7", site), "/users/*/7");
        assert_eq!(audit_path("/a@b/c", site), "/*/c");
        assert_eq!(
            audit_path("/users/alice%40example.com/7", site),
            "/users/*/7"
        );
        // `path_prefix`の区切りも数に入れるので、`path_prefix`を長くしても、
        // 残す区切りは増えない
        let api = microcms(Some("/api/v1/"));
        let site = &api.sites["blog"].resolved;
        assert_eq!(audit_path("/api/v1/blogs/abc123", site), "/api/v1/blogs/*");
        assert_eq!(
            audit_path("/api/v1/users/alice@example.com", site),
            "/api/v1/users/*"
        );
        assert_eq!(audit_path("/api/v1/a/b/c/d", site), "/api/v1/a/*/*/*");
        let api = microcms(Some("/a/b/c/d/"));
        let site = &api.sites["blog"].resolved;
        assert_eq!(audit_path("/a/b/c/d/x/42", site), "/a/b/c/d/*/42");
    }

    #[test]
    fn test_capability_lists_sites() {
        let api = microcms(None);
        let (name, value) = SiteRelay::capability(&*api);
        assert_eq!(name, CAPABILITY);
        assert_eq!(value, json!({ "sites": ["blog"] }));
    }

    #[tokio::test]
    async fn test_relay_does_not_send_after_the_call_is_cancelled() {
        // 送る前に取り消された要求は、送らず、監査ログにも残さない
        // （example.microcms.ioには送らない）
        let api = microcms(None);
        let e = SiteRelay::relay(
            &*api,
            &json!({ "method": "POST", "path": "/api/v1/blogs" }),
            SiteRelay::start_relay(&*api),
            Some(crate::mcp::CallCancellation::already_cancelled()),
        )
        .await
        .unwrap_err();
        assert_eq!(e["code"], json!(CANCELLED));
        assert!(api.audit_logger.get_all_entries().await.is_empty());
    }

    #[tokio::test]
    async fn test_relay_rejects_before_sending() {
        let api = microcms(Some("/api/v1/"));
        let e = SiteRelay::relay(
            &*api,
            &json!({ "method": "GET", "path": "/admin/" }),
            SiteRelay::start_relay(&*api),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e["code"], json!(INVALID_PARAMS));
        assert!(api.audit_logger.get_all_entries().await.is_empty());
    }
}
