//! ページの表示の速さを測る（#838）
//!
//! Google PageSpeed Insights API v5に、設定したWordPressのサイトの公開された
//! ページを測らせ、要点（性能の点数・ラボの指標・実際の利用者のデータ・
//! 改善の候補）だけを返す。Googleはページをログインせずに読むので、下書きは
//! 測れない。ページのURLはGoogleへ送る。
//!
//! APIキーは任意（`[pagespeed]`の`keyring`）。`mcp-rs api-site-keyring set`で、
//! URL `https://www.googleapis.com`、ヘッダー`X-Goog-Api-Key`として入れる。
//! キーはヘッダーで送り、URL（問い合わせ）には入れない（URL・ログに出ない
//! ように）。HTTPクライアントは、ツールを初めて呼んだときに作る（Googleに
//! 届かない環境でも、呼ぶまでは何も変わらないように）

use super::*;
use crate::config::PageSpeedConfig;
use crate::security::keyring_store::{load_api_site_credentials, SecretStore};
use secrecy::{ExposeSecret, SecretString};

/// APIキーを入れる項目に記録する、使ってよいオリジン
const PAGESPEED_API_ORIGIN: &str = "https://www.googleapis.com";
/// APIキーを送るヘッダー
const PAGESPEED_KEY_HEADER: &str = "X-Goog-Api-Key";
/// PageSpeed Insights API v5の場所
const PAGESPEED_ENDPOINT: &str = "https://www.googleapis.com/pagespeedonline/v5/runPagespeed";
/// 接続を待つ時間
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 1回の測定を待つ時間（Googleがページを読み込んで測るので、長めに待つ）
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// 出す改善の候補の数
const MAX_OPPORTUNITIES: usize = 5;
/// エラーに出す、Googleの説明の長さ（文字数）
const MAX_ERROR_MESSAGE_CHARS: usize = 300;

/// ラボの指標（`lighthouseResult.audits`のキー、表示名）
const LAB_METRICS: &[(&str, &str)] = &[
    ("largest-contentful-paint", "Largest Contentful Paint (LCP)"),
    ("cumulative-layout-shift", "Cumulative Layout Shift (CLS)"),
    ("total-blocking-time", "Total Blocking Time (TBT)"),
    ("first-contentful-paint", "First Contentful Paint (FCP)"),
    ("speed-index", "Speed Index"),
];

/// 実際の利用者のデータの指標（`loadingExperience.metrics`のキー、表示名）
const FIELD_METRICS: &[(&str, &str)] = &[
    (
        "LARGEST_CONTENTFUL_PAINT_MS",
        "Largest Contentful Paint (LCP)",
    ),
    (
        "INTERACTION_TO_NEXT_PAINT",
        "Interaction to Next Paint (INP)",
    ),
    (
        "CUMULATIVE_LAYOUT_SHIFT_SCORE",
        "Cumulative Layout Shift (CLS)",
    ),
    ("FIRST_CONTENTFUL_PAINT_MS", "First Contentful Paint (FCP)"),
];

/// APIキーの状態
enum PageSpeedKey {
    /// 設定していない（APIキー無しで送る）
    None,
    Key(SecretString),
    /// 設定したが、起動のときに読めなかった（理由）。APIキー無しには
    /// 黙って切り替えない
    Unusable(String),
}

/// PageSpeed Insightsを呼ぶための設定。すべてのサイトのハンドラーで共有する
pub struct PageSpeed {
    key: PageSpeedKey,
    /// APIの場所。テストだけが、モックのサーバーに替える
    endpoint: String,
    /// HTTPSだけで送るか。テストのモックのサーバー（HTTP）のときだけ`false`
    https_only: bool,
    /// 初めて使うときに作るクライアント（作れなければ理由）
    client: std::sync::OnceLock<Result<Client, String>>,
}

// APIキーを出さない
impl std::fmt::Debug for PageSpeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = match &self.key {
            PageSpeedKey::None => "none",
            PageSpeedKey::Key(_) => "[REDACTED]",
            PageSpeedKey::Unusable(_) => "unusable",
        };
        f.debug_struct("PageSpeed")
            .field("key", &key)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

impl Default for PageSpeed {
    fn default() -> Self {
        Self::with_key(PageSpeedKey::None)
    }
}

/// 資格情報ストアの`name`の項目から、PageSpeed InsightsのAPIキーを読む。
/// 項目は、`https://www.googleapis.com`のための、ヘッダー`X-Goog-Api-Key`の
/// ものでなければならない（ほかのサイト・ヘッダーのための値を、Googleへ
/// 送らないように）。エラーにキーの値は出さない
pub fn load_page_speed_key(store: &dyn SecretStore, name: &str) -> Result<SecretString, String> {
    let credentials = load_api_site_credentials(store, name, PAGESPEED_API_ORIGIN)?;
    if !credentials
        .header
        .eq_ignore_ascii_case(PAGESPEED_KEY_HEADER)
    {
        // ヘッダー名の行にキーを貼ったかもしれないので、知らない名前は出さない
        return Err(format!(
            "the keyring entry '{}' is for {}, not the {PAGESPEED_KEY_HEADER} header. Store the PageSpeed Insights API key again with `mcp-rs api-site-keyring set {}` (URL {PAGESPEED_API_ORIGIN}, header {PAGESPEED_KEY_HEADER})",
            name.trim(),
            crate::security::api_site_keyring_tool::shown_header(&credentials.header),
            name.trim()
        ));
    }
    Ok(SecretString::from(credentials.value.to_string()))
}

impl PageSpeed {
    fn with_key(key: PageSpeedKey) -> Self {
        Self {
            key,
            endpoint: PAGESPEED_ENDPOINT.to_string(),
            https_only: true,
            client: std::sync::OnceLock::new(),
        }
    }

    /// `[pagespeed]`から作る。`keyring`があれば、`store`からAPIキーを読む。
    /// 読めなければ、理由を持ち（`problem`）、ツールはエラーを返す
    pub fn from_config(config: Option<&PageSpeedConfig>, store: &dyn SecretStore) -> Self {
        let Some(name) = config.and_then(|c| c.keyring.as_deref()) else {
            return Self::default();
        };
        Self::with_key(match load_page_speed_key(store, name) {
            Ok(key) => PageSpeedKey::Key(key),
            Err(e) => PageSpeedKey::Unusable(e),
        })
    }

    /// 起動のときにAPIキーを読めなかった理由
    pub fn problem(&self) -> Option<&str> {
        match &self.key {
            PageSpeedKey::Unusable(reason) => Some(reason),
            _ => None,
        }
    }

    /// テスト用。`endpoint`（モックのサーバー）へHTTPで送る
    #[cfg(test)]
    fn for_test_server(endpoint: String, key: Option<&str>) -> Self {
        Self {
            endpoint,
            https_only: false,
            ..Self::with_key(match key {
                Some(key) => PageSpeedKey::Key(SecretString::from(key.to_string())),
                None => PageSpeedKey::None,
            })
        }
    }

    /// クライアント。初めて使うときに作る。リダイレクトは追わない
    fn client(&self) -> Result<&Client, String> {
        self.client
            .get_or_init(|| {
                Client::builder()
                    .timeout(TOTAL_TIMEOUT)
                    .connect_timeout(CONNECT_TIMEOUT)
                    .user_agent("mcp-rs/1.0")
                    .https_only(self.https_only)
                    .min_tls_version(reqwest::tls::Version::TLS_1_2)
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| format!("HTTP client build failed: {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// `page`を`strategy`（`mobile`・`desktop`）で測らせ、Googleの答え（JSON）を返す
    async fn run(&self, page: &url::Url, strategy: &str) -> Result<serde_json::Value, McpError> {
        let key = match &self.key {
            PageSpeedKey::None => None,
            PageSpeedKey::Key(key) => Some(key),
            PageSpeedKey::Unusable(reason) => {
                return Err(McpError::Other(format!(
                    "The PageSpeed Insights API key in [pagespeed] could not be loaded when mcp-rs started: {reason}. Fix it and restart mcp-rs, or remove keyring from [pagespeed] to measure without a key. Nothing was sent to Google."
                )));
            }
        };
        let client = self.client().map_err(McpError::Other)?;
        let mut request = client.get(&self.endpoint).query(&[
            ("url", page.as_str()),
            ("strategy", strategy),
            ("category", "performance"),
        ]);
        if let Some(key) = key {
            let mut value =
                reqwest::header::HeaderValue::from_str(key.expose_secret()).map_err(|_| {
                    McpError::Other(
                        "The PageSpeed Insights API key is not a valid header value".to_string(),
                    )
                })?;
            value.set_sensitive(true);
            request = request.header(PAGESPEED_KEY_HEADER, value);
        }
        let response = request.send().await.map_err(|e| {
            let reason = if e.is_timeout() {
                format!("no answer within {} seconds", TOTAL_TIMEOUT.as_secs())
            } else {
                // URL（測るページ）は、エラーの文に重ねない
                e.without_url().to_string()
            };
            McpError::ExternalApi(format!(
                "Google PageSpeed Insights could not be reached ({reason}). The WordPress tools are not affected; try again later."
            ))
        })?;
        let status = response.status();
        // 429は、本文を読む前に返す（#910。本文の受信に失敗しても、上限の
        // 案内を返せるように）
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let advice = if key.is_some() {
                "The quota of the API key is used up; wait and try again, or check the quota in the Google Cloud console."
            } else {
                "Without an API key, all users share one small quota. Create an API key for the PageSpeed Insights API in the Google Cloud console, store it with `mcp-rs api-site-keyring set pagespeed` (URL https://www.googleapis.com, header X-Goog-Api-Key), add keyring = \"pagespeed\" under [pagespeed] in the config file, and restart mcp-rs."
            };
            return Err(McpError::ExternalApi(format!(
                "Google PageSpeed Insights refused the request: too many requests (429). {advice}"
            )));
        }
        // 大きさの上限を、受け取りながら確かめる（#910）
        let body = read_body_counted(response, MAX_RESPONSE_BYTES, &mut 0, || {
            McpError::ExternalApi(format!(
                "The answer from Google PageSpeed Insights is larger than {} MB, the most mcp-rs reads for one request",
                MAX_RESPONSE_BYTES / (1024 * 1024)
            ))
        })
        .await
        .map_err(|e| match e {
            McpError::Http(e) => McpError::ExternalApi(format!(
                "Failed to read the answer from Google PageSpeed Insights: {}",
                e.without_url()
            )),
            other => other,
        })?;
        if !status.is_success() {
            let message = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .map(|m| truncate_chars_with_ellipsis(m.trim(), MAX_ERROR_MESSAGE_CHARS))
                .unwrap_or_else(|| "no details".to_string());
            return Err(McpError::ExternalApi(format!(
                "Google PageSpeed Insights could not measure the page (HTTP {}): {message}",
                status.as_u16()
            )));
        }
        serde_json::from_slice(&body).map_err(|e| {
            McpError::ExternalApi(format!(
                "Google PageSpeed Insights returned an answer that is not JSON: {e}"
            ))
        })
    }
}

/// 測るページのURL。`requested`は、完全なURLか、`/`で始まるパス（サイトの
/// URLからの相対。`/blog`のサイトの`/about/`は`/blog/about/`）。省けば
/// サイトのトップページ。サイトのURLと同じスキーム・ホスト・ポートで、
/// パスがサイトのパスの下でなければ断る（ほかのサイトのページを、この
/// サーバーからGoogleに測らせないように）
fn page_url(site: &str, requested: Option<&str>) -> Result<url::Url, String> {
    let site = url::Url::parse(site.trim())
        .map_err(|e| format!("the WordPress site URL is not valid ({e})"))?;
    let site_path = site.path().trim_end_matches('/').to_string();
    let home = || {
        let mut home = site.clone();
        home.set_path(&format!("{site_path}/"));
        home.set_query(None);
        home.set_fragment(None);
        home
    };
    let requested = requested.map(str::trim).filter(|u| !u.is_empty());
    let mut page = match requested {
        None => return Ok(home()),
        // `//host/...`は、ほかのホストを指す
        Some(path) if path.starts_with('/') && !path.starts_with("//") => {
            url::Url::parse(&format!("{}{path}", home().as_str().trim_end_matches('/')))
                .map_err(|e| format!("url is not a valid path ({e})"))?
        }
        Some(url) => url::Url::parse(url).map_err(|e| {
            format!("url must be a full URL of a page on the site, or a path starting with / ({e})")
        })?,
    };
    if !matches!(page.scheme(), "http" | "https") {
        return Err("url must start with http:// or https://".to_string());
    }
    if !page.username().is_empty() || page.password().is_some() {
        return Err("url must not contain a user name or password".to_string());
    }
    let same_origin = page.scheme() == site.scheme()
        && page.host_str() == site.host_str()
        && page.port_or_known_default() == site.port_or_known_default();
    // パスは、URLのパーサーが`..`等を解いた後の形で比べる
    let under_site = site_path.is_empty()
        || page.path() == site_path
        || page.path().starts_with(&format!("{site_path}/"));
    if !same_origin || !under_site {
        return Err(format!(
            "url must be a page of this WordPress site ({}): only the configured sites' pages can be measured",
            home()
        ));
    }
    // フラグメントは、ページの読み込みに関わらない
    page.set_fragment(None);
    Ok(page)
}

/// ミリ秒を読みやすく（1秒からは秒で）
fn format_ms(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.1} s", ms / 1000.0)
    } else {
        format!("{} ms", ms.round() as u64)
    }
}

/// 実際の利用者のデータの、1つの指標（75パーセンタイルと、その評価）
fn field_metric(key: &str, metric: &serde_json::Value) -> Option<String> {
    let percentile = metric["percentile"].as_f64()?;
    let value = if key == "CUMULATIVE_LAYOUT_SHIFT_SCORE" {
        // CLSは100倍した値で返る
        format!("{:.2}", percentile / 100.0)
    } else {
        format_ms(percentile)
    };
    Some(match metric["category"].as_str() {
        Some(category) => format!("{value} ({category})"),
        None => value,
    })
}

/// Googleの答えから、要点だけを書き出す
fn summarize(page: &url::Url, strategy: &str, result: &serde_json::Value) -> String {
    let lighthouse = &result["lighthouseResult"];
    let mut lines = vec![format!("PageSpeed Insights for {page} ({strategy})")];
    // 転送された先を測ったとき
    if let Some(final_url) = lighthouse["finalDisplayedUrl"]
        .as_str()
        .or_else(|| lighthouse["finalUrl"].as_str())
        .filter(|u| *u != page.as_str())
    {
        lines.push(format!("Measured URL (after redirects): {final_url}"));
    }
    if let Some(message) = lighthouse["runtimeError"]["message"].as_str() {
        lines.push(format!(
            "Lighthouse error: {}",
            truncate_chars_with_ellipsis(message.trim(), MAX_ERROR_MESSAGE_CHARS)
        ));
    }
    match lighthouse["categories"]["performance"]["score"].as_f64() {
        Some(score) => lines.push(format!(
            "Performance score: {}/100",
            (score * 100.0).round() as i64
        )),
        None => lines.push("Performance score: not available".to_string()),
    }

    // ラボのデータ（Googleが1回読み込んで測った値）
    let audits = &lighthouse["audits"];
    let lab: Vec<String> = LAB_METRICS
        .iter()
        .filter_map(|(key, label)| {
            let value = audits[*key]["displayValue"].as_str()?;
            Some(format!("- {label}: {}", squeeze(value)))
        })
        .collect();
    lines.push(String::new());
    if lab.is_empty() {
        lines.push("Lab data: not available".to_string());
    } else {
        lines.push("Lab data (one page load measured by Google):".to_string());
        lines.extend(lab);
    }

    // 実際の利用者のデータ（Chrome UX Report、28日間）
    lines.push(String::new());
    let experience = &result["loadingExperience"];
    let field: Vec<String> = FIELD_METRICS
        .iter()
        .filter_map(|(key, label)| {
            let value = field_metric(key, &experience["metrics"][*key])?;
            Some(format!("- {label}: {value}"))
        })
        .collect();
    if field.is_empty() {
        lines.push(
            "Field data: none (the page does not have enough visits from real Chrome users). INP is measured only from real users, so it is not available.".to_string(),
        );
    } else {
        let scope = if experience["origin_fallback"].as_bool() == Some(true) {
            "for the whole site, as this page has too few visits"
        } else {
            "for this page"
        };
        let overall = experience["overall_category"]
            .as_str()
            .map(|c| format!(", overall {c}"))
            .unwrap_or_default();
        lines.push(format!(
            "Field data (real Chrome users over the last 28 days, 75th percentile, {scope}{overall}):"
        ));
        lines.extend(field);
    }

    // 改善の候補（見込みの短縮の大きい順）
    let mut opportunities: Vec<(f64, String)> = audits
        .as_object()
        .map(|audits| audits.values().filter_map(opportunity).collect())
        .unwrap_or_default();
    opportunities.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    if !opportunities.is_empty() {
        lines.push(String::new());
        lines.push("Opportunities (estimated savings):".to_string());
        for (_, line) in opportunities.into_iter().take(MAX_OPPORTUNITIES) {
            lines.push(format!("- {line}"));
        }
    }
    lines.join("\n")
}

/// 1つの監査が改善の候補なら、（並べる順に使う短縮のミリ秒, 表示の行）。
/// Lighthouse 12までの`opportunity`は`details.overallSavingsMs`で、
/// Lighthouse 13の`*-insight`は、指標ごとの`metricSavings`で短縮の見込みを
/// 示す（PR #905のレビュー）。満点（`score`が1）の監査は候補にしない
fn opportunity(audit: &serde_json::Value) -> Option<(f64, String)> {
    if audit["score"].as_f64().is_some_and(|score| score >= 1.0) {
        return None;
    }
    let title = squeeze(audit["title"].as_str()?);
    if audit["details"]["type"].as_str() == Some("opportunity") {
        if let Some(savings) = audit["details"]["overallSavingsMs"]
            .as_f64()
            .filter(|s| *s > 0.0)
        {
            return Some((savings, format!("{title}: {}", format_ms(savings))));
        }
    }
    // 時間の指標（ミリ秒）だけを読む。CLSは単位が違うので、並べる順には使わない
    let metrics = audit["metricSavings"].as_object()?;
    let savings: Vec<(&str, f64)> = ["LCP", "FCP", "TBT", "INP"]
        .into_iter()
        .filter_map(|key| Some((key, metrics.get(key)?.as_f64().filter(|s| *s > 0.0)?)))
        .collect();
    let largest = savings.iter().map(|(_, s)| *s).fold(0.0, f64::max);
    if largest <= 0.0 {
        return None;
    }
    let shown = savings
        .iter()
        .map(|(key, s)| format!("{key} {}", format_ms(*s)))
        .collect::<Vec<_>>()
        .join(", ");
    Some((largest, format!("{title}: {shown}")))
}

/// 続く空白（改行・ノーブレークスペースを含む）を1つにまとめる
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl WordPressHandler {
    /// `measure_page_speed`（#838）
    pub(super) async fn measure_page_speed(
        &self,
        url: Option<&str>,
        strategy: &str,
    ) -> Result<String, McpError> {
        let page = page_url(&self.base_url, url).map_err(McpError::InvalidParams)?;
        let result = self.page_speed.run(&page, strategy).await?;
        Ok(summarize(&page, strategy, &result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::keyring_store::{
        store_api_site_credentials, ApiSiteKeyringCredentials, MemoryStore,
    };
    use zeroize::Zeroizing;

    fn sample_result(with_field_data: bool) -> serde_json::Value {
        let mut result = serde_json::json!({
            "lighthouseResult": {
                "finalDisplayedUrl": "https://example.com/hello/",
                "categories": {"performance": {"score": 0.876}},
                "audits": {
                    "largest-contentful-paint": {"displayValue": "2.1\u{a0}s"},
                    "cumulative-layout-shift": {"displayValue": "0.05"},
                    "total-blocking-time": {"displayValue": "120\u{a0}ms"},
                    "first-contentful-paint": {"displayValue": "1.2\u{a0}s"},
                    "speed-index": {"displayValue": "3.0\u{a0}s"},
                    "unused-javascript": {
                        "title": "Reduce unused JavaScript",
                        "details": {"type": "opportunity", "overallSavingsMs": 1200}
                    },
                    "render-blocking-resources": {
                        "title": "Eliminate render-blocking resources",
                        "details": {"type": "opportunity", "overallSavingsMs": 450.5}
                    },
                    "modern-image-formats": {
                        "title": "Serve images in next-gen formats",
                        "details": {"type": "opportunity", "overallSavingsMs": 0}
                    },
                    "uses-text-compression": {
                        "title": "Enable text compression",
                        "details": {"type": "opportunity", "overallSavingsMs": 300}
                    },
                    "offscreen-images": {
                        "title": "Defer offscreen images",
                        "details": {"type": "opportunity", "overallSavingsMs": 200}
                    },
                    "unminified-css": {
                        "title": "Minify CSS",
                        "details": {"type": "opportunity", "overallSavingsMs": 100}
                    },
                    "unminified-javascript": {
                        "title": "Minify JavaScript",
                        "details": {"type": "opportunity", "overallSavingsMs": 50}
                    },
                    "dom-size": {
                        "title": "Avoid an excessive DOM size",
                        "details": {"type": "table", "overallSavingsMs": 5000}
                    }
                }
            }
        });
        if with_field_data {
            result["loadingExperience"] = serde_json::json!({
                "overall_category": "AVERAGE",
                "metrics": {
                    "LARGEST_CONTENTFUL_PAINT_MS": {"percentile": 2400, "category": "FAST"},
                    "CUMULATIVE_LAYOUT_SHIFT_SCORE": {"percentile": 5, "category": "FAST"},
                    "INTERACTION_TO_NEXT_PAINT": {"percentile": 180, "category": "FAST"},
                    "FIRST_CONTENTFUL_PAINT_MS": {"percentile": 1900, "category": "AVERAGE"}
                }
            });
        } else {
            // 実際の利用者のデータが無いとき、Googleは`id`等だけを返す
            result["loadingExperience"] = serde_json::json!({"id": "https://example.com/hello/"});
        }
        result
    }

    fn page() -> url::Url {
        url::Url::parse("https://example.com/hello/").unwrap()
    }

    #[test]
    fn test_summarize_with_field_data() {
        let text = summarize(&page(), "mobile", &sample_result(true));
        assert!(
            text.starts_with("PageSpeed Insights for https://example.com/hello/ (mobile)\nPerformance score: 88/100\n"),
            "{text}"
        );
        assert!(!text.contains("Measured URL"), "{text}");
        assert!(
            text.contains("- Largest Contentful Paint (LCP): 2.1 s\n"),
            "{text}"
        );
        assert!(
            text.contains("- Total Blocking Time (TBT): 120 ms\n"),
            "{text}"
        );
        assert!(text.contains("- Speed Index: 3.0 s\n"), "{text}");
        assert!(text.contains("overall AVERAGE):"), "{text}");
        assert!(text.contains("for this page"), "{text}");
        assert!(
            text.contains("- Largest Contentful Paint (LCP): 2.4 s (FAST)"),
            "{text}"
        );
        assert!(
            text.contains("- Cumulative Layout Shift (CLS): 0.05 (FAST)"),
            "{text}"
        );
        assert!(
            text.contains("- Interaction to Next Paint (INP): 180 ms (FAST)"),
            "{text}"
        );
        assert!(
            text.contains("- First Contentful Paint (FCP): 1.9 s (AVERAGE)"),
            "{text}"
        );
        // 改善の候補は、短縮の大きい順に5つまで。0の候補・opportunityでない監査は出さない
        let opportunities = text
            .split("Opportunities (estimated savings):\n")
            .nth(1)
            .unwrap();
        assert_eq!(
            opportunities,
            "- Reduce unused JavaScript: 1.2 s\n\
             - Eliminate render-blocking resources: 451 ms\n\
             - Enable text compression: 300 ms\n\
             - Defer offscreen images: 200 ms\n\
             - Minify CSS: 100 ms"
        );
    }

    /// Lighthouse 13の`*-insight`は、`metricSavings`で短縮の見込みを示す
    /// （PR #905のレビュー）
    #[test]
    fn test_summarize_reads_lighthouse_13_insights() {
        let result = serde_json::json!({
            "lighthouseResult": {
                "categories": {"performance": {"score": 0.5}},
                "audits": {
                    "image-delivery-insight": {
                        "title": "Improve image delivery",
                        "score": 0,
                        "metricSavings": {"LCP": 1500, "FCP": 0},
                        "details": {"type": "table"}
                    },
                    "cache-insight": {
                        "title": "Use efficient cache lifetimes",
                        "score": 0.5,
                        "metricSavings": {"LCP": 300, "FCP": 250},
                        "details": {"type": "table"}
                    },
                    // CLSだけの候補は、並べる時間が無いので出さない
                    "cls-culprits-insight": {
                        "title": "Layout shift culprits",
                        "score": 0,
                        "metricSavings": {"CLS": 0.2}
                    },
                    // 満点の監査は候補にしない
                    "document-latency-insight": {
                        "title": "Document request latency",
                        "score": 1,
                        "metricSavings": {"LCP": 50}
                    },
                    // Lighthouse 12までの形も読む
                    "unused-javascript": {
                        "title": "Reduce unused JavaScript",
                        "details": {"type": "opportunity", "overallSavingsMs": 600}
                    }
                }
            }
        });
        let text = summarize(&page(), "mobile", &result);
        let opportunities = text
            .split("Opportunities (estimated savings):\n")
            .nth(1)
            .unwrap();
        assert_eq!(
            opportunities,
            "- Improve image delivery: LCP 1.5 s\n\
             - Reduce unused JavaScript: 600 ms\n\
             - Use efficient cache lifetimes: LCP 300 ms, FCP 250 ms"
        );
    }

    #[test]
    fn test_summarize_without_field_data() {
        let text = summarize(&page(), "desktop", &sample_result(false));
        assert!(text.contains("(desktop)"), "{text}");
        assert!(
            text.contains("Field data: none (the page does not have enough visits from real Chrome users). INP is measured only from real users"),
            "{text}"
        );
        assert!(!text.contains("(FAST)"), "{text}");
    }

    /// 欠けた答えでも落ちない。転送先・サイト全体のデータは、そう書く
    #[test]
    fn test_summarize_is_robust_to_missing_fields() {
        let text = summarize(&page(), "mobile", &serde_json::json!({}));
        assert!(text.contains("Performance score: not available"), "{text}");
        assert!(text.contains("Lab data: not available"), "{text}");
        assert!(text.contains("Field data: none"), "{text}");
        assert!(!text.contains("Opportunities"), "{text}");

        let result = serde_json::json!({
            "lighthouseResult": {
                "finalDisplayedUrl": "https://example.com/hello-2/",
                "runtimeError": {"code": "ERRORED_DOCUMENT_REQUEST", "message": "Lighthouse was unable to reliably load the page (Status code: 404)"},
                "categories": {"performance": {"score": null}},
                "audits": {"speed-index": {"title": "no displayValue"}}
            },
            "loadingExperience": {
                "origin_fallback": true,
                "metrics": {"LARGEST_CONTENTFUL_PAINT_MS": {"percentile": 900}}
            }
        });
        let text = summarize(&page(), "mobile", &result);
        assert!(
            text.contains("Measured URL (after redirects): https://example.com/hello-2/"),
            "{text}"
        );
        assert!(
            text.contains("Lighthouse error: Lighthouse was unable"),
            "{text}"
        );
        assert!(text.contains("Performance score: not available"), "{text}");
        assert!(text.contains("for the whole site"), "{text}");
        // 評価の無い指標は、値だけ。改善の候補が無ければ、これが最後の行
        assert!(
            text.ends_with("- Largest Contentful Paint (LCP): 900 ms"),
            "{text}"
        );
    }

    #[test]
    fn test_page_url_accepts_pages_of_the_site() {
        let ok =
            |site: &str, requested: Option<&str>| page_url(site, requested).unwrap().to_string();
        assert_eq!(ok("https://example.com", None), "https://example.com/");
        assert_eq!(ok("https://example.com/", Some("")), "https://example.com/");
        assert_eq!(
            ok("https://example.com/blog", None),
            "https://example.com/blog/"
        );
        assert_eq!(
            ok("https://example.com/blog/", None),
            "https://example.com/blog/"
        );
        assert_eq!(
            ok("https://example.com", Some("/about/")),
            "https://example.com/about/"
        );
        // パスは、サイトのURLからの相対
        assert_eq!(
            ok("https://example.com/blog", Some("/about/")),
            "https://example.com/blog/about/"
        );
        assert_eq!(
            ok(
                "https://example.com/blog",
                Some("https://EXAMPLE.com:443/blog/hello/?p=1#top")
            ),
            "https://example.com/blog/hello/?p=1"
        );
        assert_eq!(
            ok("https://example.com/blog", Some("https://example.com/blog")),
            "https://example.com/blog"
        );
    }

    #[test]
    fn test_page_url_refuses_pages_outside_the_site() {
        let refused =
            |site: &str, requested: &str| page_url(site, Some(requested)).expect_err(requested);
        for (site, requested) in [
            ("https://example.com", "https://other.example/"),
            ("https://example.com", "https://www.example.com/"),
            ("https://example.com", "http://example.com/"),
            ("https://example.com", "https://example.com:8443/"),
            ("https://example.com/blog", "https://example.com/"),
            ("https://example.com/blog", "https://example.com/blogger/"),
            (
                "https://example.com/blog",
                "https://example.com/blog/../admin/",
            ),
            ("https://example.com/blog", "/../admin/"),
        ] {
            let error = refused(site, requested);
            assert!(
                error.contains("must be a page of this WordPress site"),
                "{requested}: {error}"
            );
        }
        assert!(
            refused("https://example.com", "ftp://example.com/").contains("http:// or https://")
        );
        assert!(
            refused("https://example.com", "file:///etc/passwd").contains("http:// or https://")
        );
        assert!(
            refused("https://example.com", "javascript:alert(1)").contains("http:// or https://")
        );
        assert!(
            refused("https://example.com", "https://user:pass@example.com/").contains("user name")
        );
        assert!(refused("https://example.com", "about").contains("full URL"));
        // `//`で始まるものは、ほかのホストを指すので、パスとして扱わない
        assert!(refused("https://example.com", "//other.example/").contains("full URL"));
    }

    fn store_with(name: &str, url: &str, header: &str) -> MemoryStore {
        let store = MemoryStore::default();
        store_api_site_credentials(
            &store,
            name,
            &ApiSiteKeyringCredentials {
                site_url: url.to_string(),
                header: header.to_string(),
                value: Zeroizing::new("test-psi-key".to_string()),
            },
        )
        .unwrap();
        store
    }

    #[test]
    fn test_load_page_speed_key() {
        let store = store_with("pagespeed", "https://www.googleapis.com", "x-goog-api-key");
        let key = load_page_speed_key(&store, "pagespeed").unwrap();
        assert_eq!(key.expose_secret(), "test-psi-key");

        // ほかのオリジンのための項目
        let store = store_with("pagespeed", "https://example.microcms.io", "X-Goog-Api-Key");
        let error = load_page_speed_key(&store, "pagespeed").unwrap_err();
        assert!(
            error.contains("not for https://www.googleapis.com"),
            "{error}"
        );
        assert!(!error.contains("test-psi-key"), "{error}");

        // ほかのヘッダーのための項目
        let store = store_with("pagespeed", "https://www.googleapis.com", "Authorization");
        let error = load_page_speed_key(&store, "pagespeed").unwrap_err();
        assert!(
            error.contains("the Authorization header, not the X-Goog-Api-Key header"),
            "{error}"
        );
        assert!(!error.contains("test-psi-key"), "{error}");

        // ヘッダー名の行にキーを貼った項目。その名前は出さない
        let pasted = "AIzaSyExampleKeyPastedAsHeader";
        let store = store_with("pagespeed", "https://www.googleapis.com", pasted);
        let error = load_page_speed_key(&store, "pagespeed").unwrap_err();
        assert!(!error.contains(pasted), "{error}");
        assert!(error.contains("custom header"), "{error}");

        // 項目が無い
        let error = load_page_speed_key(&MemoryStore::default(), "pagespeed").unwrap_err();
        assert!(error.contains("api-site-keyring set pagespeed"), "{error}");
    }

    #[test]
    fn test_from_config() {
        let store = store_with("pagespeed", "https://www.googleapis.com", "X-Goog-Api-Key");
        assert!(PageSpeed::from_config(None, &store).problem().is_none());
        let config = PageSpeedConfig { keyring: None };
        assert!(matches!(
            PageSpeed::from_config(Some(&config), &store).key,
            PageSpeedKey::None
        ));
        let config = PageSpeedConfig {
            keyring: Some("pagespeed".to_string()),
        };
        let page_speed = PageSpeed::from_config(Some(&config), &store);
        assert!(matches!(page_speed.key, PageSpeedKey::Key(_)));
        assert!(!format!("{page_speed:?}").contains("test-psi-key"));
        // 読めなければ、APIキー無しに切り替えず、理由を持つ
        let page_speed = PageSpeed::from_config(Some(&config), &MemoryStore::default());
        assert!(page_speed.problem().unwrap().contains("no API key named"));
    }

    fn handler_with(page_speed: PageSpeed) -> WordPressHandler {
        WordPressHandler {
            page_speed: Arc::new(page_speed),
            ..handler_for_local_server("https://example.com/blog".to_string())
        }
    }

    async fn measure(
        handler: &WordPressHandler,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        handler
            .call_tool(ToolCallParams {
                name: "measure_page_speed".to_string(),
                arguments: Some(serde_json::from_value(args).unwrap()),
            })
            .await
    }

    /// APIキーはヘッダーで送り、問い合わせには入れない
    #[tokio::test]
    async fn test_key_is_sent_in_the_header() {
        let (endpoint, requests) =
            spawn_header_capturing_server("200 OK", sample_result(true).to_string()).await;
        let handler = handler_with(PageSpeed::for_test_server(endpoint, Some("test-psi-key")));
        let result = measure(
            &handler,
            serde_json::json!({"url": "/hello/", "strategy": "desktop"}),
        )
        .await
        .unwrap();
        assert!(tool_text(&result).contains("Performance score: 88/100"));
        let requests = requests.lock().await;
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        let request_line = request.lines().next().unwrap();
        assert!(
            request_line.starts_with("GET /?url=https%3A%2F%2Fexample.com%2Fblog%2Fhello%2F&strategy=desktop&category=performance "),
            "{request_line}"
        );
        assert!(!request_line.contains("test-psi-key"), "{request_line}");
        assert!(
            request
                .lines()
                .any(|line| line.eq_ignore_ascii_case("x-goog-api-key: test-psi-key")),
            "{request}"
        );
    }

    /// APIキーが無ければ、ヘッダーを送らない。既定は`mobile`・サイトのトップ
    #[tokio::test]
    async fn test_keyless_sends_no_key_header() {
        let (endpoint, requests) =
            spawn_header_capturing_server("200 OK", sample_result(false).to_string()).await;
        let handler = handler_with(PageSpeed::for_test_server(endpoint, None));
        let result = measure(&handler, serde_json::json!({})).await.unwrap();
        assert!(tool_text(&result).contains("(mobile)"));
        let requests = requests.lock().await;
        let request = &requests[0];
        assert!(
            request.starts_with("GET /?url=https%3A%2F%2Fexample.com%2Fblog%2F&strategy=mobile&category=performance "),
            "{request}"
        );
        assert!(
            !request.to_ascii_lowercase().contains("x-goog-api-key"),
            "{request}"
        );
    }

    /// サイトの外のURL・誤った引数は、送る前に断る
    #[tokio::test]
    async fn test_refused_before_sending() {
        let (endpoint, count) =
            spawn_fixed_response_server("200 OK", sample_result(true).to_string()).await;
        let handler = handler_with(PageSpeed::for_test_server(endpoint, None));
        for args in [
            serde_json::json!({"url": "https://other.example/"}),
            serde_json::json!({"url": "http://example.com/blog/"}),
            serde_json::json!({"url": "https://example.com/"}),
            serde_json::json!({"url": "ftp://example.com/blog/"}),
            serde_json::json!({"url": 1}),
            serde_json::json!({"strategy": "tablet"}),
        ] {
            let result = measure(&handler, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(_))),
                "{args}: {result:?}"
            );
        }
        assert_eq!(request_count(&count), 0);
    }

    /// 起動のときにAPIキーを読めなければ、送らずにエラー
    #[tokio::test]
    async fn test_unusable_key_is_an_error() {
        let (endpoint, count) =
            spawn_fixed_response_server("200 OK", sample_result(true).to_string()).await;
        let page_speed = PageSpeed {
            key: PageSpeedKey::Unusable("no API key named 'pagespeed'".to_string()),
            ..PageSpeed::for_test_server(endpoint, None)
        };
        let error = measure(&handler_with(page_speed), serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("could not be loaded when mcp-rs started"),
            "{error}"
        );
        assert!(error.contains("no API key named 'pagespeed'"), "{error}");
        assert_eq!(request_count(&count), 0);
    }

    #[tokio::test]
    async fn test_too_many_requests() {
        let body =
            serde_json::json!({"error": {"code": 429, "message": "Quota exceeded"}}).to_string();
        let (endpoint, _) =
            spawn_fixed_response_server("429 Too Many Requests", body.clone()).await;
        let error = measure(
            &handler_with(PageSpeed::for_test_server(endpoint, None)),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("too many requests (429)"), "{error}");
        assert!(error.contains("all users share one small quota"), "{error}");
        assert!(
            error.contains("mcp-rs api-site-keyring set pagespeed"),
            "{error}"
        );

        // APIキーがあれば、そのキーの枠
        let (endpoint, _) = spawn_fixed_response_server("429 Too Many Requests", body).await;
        let error = measure(
            &handler_with(PageSpeed::for_test_server(endpoint, Some("test-psi-key"))),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("quota of the API key"), "{error}");
        assert!(!error.contains("test-psi-key"), "{error}");
    }

    #[tokio::test]
    async fn test_error_response_includes_googles_message() {
        let long = "x".repeat(1000);
        let body = serde_json::json!({"error": {"code": 400, "message": format!("Lighthouse returned error: FAILED_DOCUMENT_REQUEST {long}")}}).to_string();
        let (endpoint, _) = spawn_fixed_response_server("400 Bad Request", body).await;
        let error = measure(
            &handler_with(PageSpeed::for_test_server(endpoint, None)),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("(HTTP 400): Lighthouse returned error: FAILED_DOCUMENT_REQUEST"),
            "{error}"
        );
        assert!(error.len() < 600, "{error}");

        let (endpoint, _) =
            spawn_fixed_response_server("500 Internal Server Error", "oops".to_string()).await;
        let error = measure(
            &handler_with(PageSpeed::for_test_server(endpoint, None)),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("(HTTP 500): no details"), "{error}");
    }

    /// Googleに届かなければ、そう知らせる
    #[tokio::test]
    async fn test_unreachable() {
        // 開いてすぐ閉じたポート（だれも待ち受けていない）
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let error = measure(
            &handler_with(PageSpeed::for_test_server(endpoint, None)),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("could not be reached"), "{error}");
        assert!(
            error.contains("WordPress tools are not affected"),
            "{error}"
        );
    }
}
