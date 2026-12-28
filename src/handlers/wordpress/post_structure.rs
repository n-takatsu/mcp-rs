//! 記事の見出し・リンク・画像の構造を確かめる（#783）
//!
//! 表示されるHTML（`content.rendered`）から、見出し（`h1`〜`h6`）・リンク・
//! 画像を取り出す。サイトの中へのリンクは、ページを`HEAD`で読み、切れて
//! いないか、どの投稿か（WordPressが応答に付ける`Link`ヘッダー）を確かめる。
//! サイトの外へのリンクは読まない（ほかのサイトに要求を送らない）

use super::*;
use futures::StreamExt;
use std::sync::LazyLock;

/// 確かめる、サイトの中へのリンクの数の上限
const MAX_CHECKED_LINKS: usize = 50;
/// 同時に確かめるリンクの数
const LINK_CHECK_CONCURRENCY: usize = 4;
/// 1つのリンクを確かめるのを待つ時間
const LINK_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// リンクを確かめるのを、全体で待つ時間
const LINK_CHECK_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// 結果に並べる、種類ごとの項目の数の上限
const MAX_LISTED_ITEMS: usize = 100;

/// 開始タグの属性の部分。引用符の中の`>`では終わらない（PR #884のレビュー）
const TAG_ATTRS: &str = r#"((?:[^>"']|"[^"]*"|'[^']*')*)"#;
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?is)<h([1-6])\b{TAG_ATTRS}>(.*?)</h[1-6]\s*>"))
        .expect("static regex is valid")
});
static LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?is)<a\b{TAG_ATTRS}>(.*?)</a\s*>")).expect("static regex is valid")
});
static IMG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"(?is)<img\b{TAG_ATTRS}>")).expect("static regex is valid")
});
static ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)([a-z_:][-a-z0-9_:.]*)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?"#)
        .expect("static regex is valid")
});
static TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("static regex is valid"));
static COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("static regex is valid"));
static SCRIPT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<(script|style)\b[^>]*>.*?</(script|style)\s*>")
        .expect("static regex is valid")
});
static ENTITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"&(#[0-9]{1,7}|#[xX][0-9a-fA-F]{1,6}|[a-zA-Z][a-zA-Z0-9]{1,31});")
        .expect("static regex is valid")
});
/// `Link`ヘッダーの1つの値（`<URL>; rel=...`）
static LINK_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<([^>]*)>([^,<]*)").expect("static regex is valid"));
/// REST APIの、1つの項目のURL（`/wp/v2/posts/123`）
static REST_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/wp/v2/([a-z0-9_-]+)/([0-9]+)/?$").expect("static regex is valid")
});

/// 見出し
#[derive(Debug, PartialEq)]
struct Heading {
    level: u8,
    text: String,
}

/// 本文のリンク
#[derive(Debug, PartialEq)]
pub(super) struct ContentLink {
    /// 絶対URL（`#`の後を除く）
    pub(super) url: String,
    text: String,
    /// 元のURLに利用者名・パスワードがあったか（`url`からは除いてある。
    /// `check_external_links`は、これを送らない。#895）
    pub(super) had_credentials: bool,
}

/// 本文の画像
#[derive(Debug, PartialEq)]
struct ContentImage {
    src: String,
    /// `alt`属性。属性が無ければ`None`
    alt: Option<String>,
}

/// 本文から取り出したもの
#[derive(Debug, Default, PartialEq)]
pub(super) struct PostStructure {
    headings: Vec<Heading>,
    pub(super) links: Vec<ContentLink>,
    images: Vec<ContentImage>,
    /// ページの中への`#`だけのリンクの数
    fragment_links: usize,
}

/// サイトの中へのリンクを確かめた結果
#[derive(Debug, Clone, PartialEq)]
pub(super) enum LinkStatus {
    /// 読めた。`post`は、WordPressが応答に付けた投稿（`post 12`等）。
    /// `redirected_to`は、転送された先
    Ok {
        status: u16,
        post: Option<String>,
        redirected_to: Option<String>,
    },
    /// サイトの外へ転送される（追わない）
    LeavesSite { status: u16, to: String },
    /// 切れている（404・410）
    Broken { status: u16 },
    /// そのほかの状態
    Other { status: u16 },
    /// 確かめられなかった
    Failed(String),
    /// 確かめていない（理由）
    NotChecked(&'static str),
}

/// HTMLの文字参照を文字に戻す（`&amp;`・`&#038;`・`&#x2019;`・`&copy;`等）。
/// 名前付きのものは、HTMLの仕様の表（html5ever）で戻す（#945）。`;`の無い
/// ものと、表に無い名前は、そのまま残す
pub(super) fn decode_entities(text: &str) -> String {
    ENTITY_RE
        .replace_all(text, |caps: &regex::Captures| {
            let entity = &caps[1];
            let decoded: Option<String> = if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .map(String::from)
            } else if let Some(decimal) = entity.strip_prefix('#') {
                decimal
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(String::from)
            } else {
                named_entity(entity)
            };
            decoded.unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

/// 名前付きの文字参照（`&`と`;`を除いた名前）が表す文字。2文字のものもある。
/// 表は`;`付きの名前を引く。名前の途中までの項目は、文字が0になっている
fn named_entity(name: &str) -> Option<String> {
    let &(first, second) = html5ever::data::NAMED_ENTITIES.get(format!("{name};").as_str())?;
    if first == 0 {
        return None;
    }
    [first, second]
        .into_iter()
        .filter(|&code| code != 0)
        .map(char::from_u32)
        .collect()
}

/// タグを除いた文字（続く空白は1つに）
fn element_text(html: &str) -> String {
    decode_entities(&TAG_RE.replace_all(html, " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// タグの属性（名前は小文字）。値は文字参照を戻す
fn attributes(attrs: &str) -> HashMap<String, String> {
    ATTR_RE
        .captures_iter(attrs)
        .map(|caps| {
            let value = caps
                .get(2)
                .or_else(|| caps.get(3))
                .or_else(|| caps.get(4))
                .map(|m| decode_entities(m.as_str()))
                .unwrap_or_default();
            (caps[1].to_ascii_lowercase(), value)
        })
        .collect()
}

/// 本文のHTMLから、見出し・リンク・画像を取り出す。相対URLは`page_url`
/// （記事のURL）を基に絶対URLにする
pub(super) fn extract_structure(html: &str, page_url: Option<&url::Url>) -> PostStructure {
    let html = COMMENT_RE.replace_all(html, "");
    let html = SCRIPT_RE.replace_all(&html, "");
    let mut structure = PostStructure::default();
    for caps in HEADING_RE.captures_iter(&html) {
        structure.headings.push(Heading {
            level: caps[1].parse().unwrap_or(1),
            text: element_text(&caps[3]),
        });
    }
    for caps in LINK_RE.captures_iter(&html) {
        let attrs = attributes(&caps[1]);
        let Some(href) = attrs
            .get("href")
            .map(|h| h.trim())
            .filter(|h| !h.is_empty())
        else {
            continue;
        };
        if href.starts_with('#') {
            structure.fragment_links += 1;
            continue;
        }
        let parsed = match page_url {
            Some(base) => base.join(href),
            None => url::Url::parse(href),
        };
        let Ok(mut url) = parsed else {
            continue;
        };
        // mailto:・tel:・javascript:等は、ページへのリンクではない
        if url.scheme() != "http" && url.scheme() != "https" {
            continue;
        }
        url.set_fragment(None);
        // URLの中の利用者名・パスワードは使わない（確かめるときに、Basic認証
        // として送らない。PR #884のレビュー）
        let had_credentials = !url.username().is_empty() || url.password().is_some();
        let _ = url.set_username("");
        let _ = url.set_password(None);
        let mut text = element_text(&caps[2]);
        if text.is_empty() {
            // 画像だけのリンクは、画像のaltを文字にする
            text = IMG_RE
                .captures(&caps[2])
                .and_then(|img| attributes(&img[1]).get("alt").cloned())
                .map(|alt| alt.trim().to_string())
                .filter(|alt| !alt.is_empty())
                .map(|alt| format!("[image: {alt}]"))
                .unwrap_or_default();
        }
        structure.links.push(ContentLink {
            url: url.to_string(),
            text,
            had_credentials,
        });
    }
    for caps in IMG_RE.captures_iter(&html) {
        let attrs = attributes(&caps[1]);
        // 遅れて読み込む画像は、`src`に仮の画像を入れ、`data-src`に本当の画像を入れる
        let src = ["data-src", "src"]
            .iter()
            .find_map(|key| attrs.get(*key).map(|v| v.trim()).filter(|v| !v.is_empty()))
            .map(|src| match page_url.and_then(|base| base.join(src).ok()) {
                Some(url) => url.to_string(),
                None => src.to_string(),
            })
            .unwrap_or_default();
        structure.images.push(ContentImage {
            src,
            alt: attrs.get("alt").map(|alt| alt.trim().to_string()),
        });
    }
    structure
}

/// 見出しの警告
fn heading_warnings(headings: &[Heading]) -> Vec<String> {
    let mut warnings = Vec::new();
    if headings.iter().any(|h| h.level == 1) {
        warnings.push(
            "The content has an h1: the theme usually shows the title as the page's h1, so use h2 for the sections of the content.".to_string(),
        );
    }
    if let Some(first) = headings.first().filter(|h| h.level > 2) {
        warnings.push(format!(
            "The first heading is h{}: start the sections at h2.",
            first.level
        ));
    }
    for pair in headings.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        if next.level > previous.level + 1 {
            warnings.push(format!(
                "h{} \"{}\" is followed by h{} \"{}\", skipping a level: use h{} instead, so that the outline has no gaps.",
                previous.level,
                previous.text,
                next.level,
                next.text,
                previous.level + 1
            ));
        }
    }
    let empty = headings.iter().filter(|h| h.text.is_empty()).count();
    if empty > 0 {
        warnings.push(format!(
            "{empty} heading(s) have no text: remove them, or write the heading."
        ));
    }
    warnings
}

/// 同じサイトか。`www.`の有無は同じと見る
pub(super) fn same_site(url: &url::Url, site: &url::Url) -> bool {
    let strip = |host: &str| {
        let host = host.to_ascii_lowercase();
        host.strip_prefix("www.")
            .map(str::to_string)
            .unwrap_or(host)
    };
    // `port()`は、スキームの既定のポートなら`None`（http://とhttps://は同じと見る）
    match (url.host_str(), site.host_str()) {
        (Some(a), Some(b)) => strip(a) == strip(b) && url.port() == site.port(),
        _ => false,
    }
}

/// WordPressが応答に付ける`Link`ヘッダーから、そのページの投稿を読む。
/// `<.../wp-json/wp/v2/posts/12>; rel="alternate"; type="application/json"`
/// なら`posts 12`、無ければ短縮URL（`<...?p=12>; rel=shortlink`）から`ID 12`
fn post_from_link_headers<'a>(values: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut shortlink = None;
    for value in values {
        for caps in LINK_HEADER_RE.captures_iter(value) {
            let (target, params) = (&caps[1], caps[2].to_ascii_lowercase());
            if params.contains("alternate") && params.contains("application/json") {
                // パーマリンクが基本の設定のサイトは、`?rest_route=/wp/v2/posts/12`
                if let Some(item) = url::Url::parse(target).ok().and_then(|url| {
                    let route = url
                        .query_pairs()
                        .find(|(key, _)| key == "rest_route")
                        .map(|(_, route)| route.into_owned())
                        .unwrap_or_else(|| url.path().to_string());
                    REST_ITEM_RE
                        .captures(&route)
                        .map(|c| (c[1].to_string(), c[2].to_string()))
                }) {
                    return Some(format!("{} {}", item.0, item.1));
                }
            }
            if params.contains("shortlink") {
                shortlink = url::Url::parse(target).ok().and_then(|url| {
                    url.query_pairs()
                        .find(|(key, _)| key == "p" || key == "page_id")
                        .map(|(_, id)| format!("ID {id}"))
                });
            }
        }
    }
    shortlink
}

/// 状態を表す文
fn link_status_text(status: &LinkStatus) -> String {
    match status {
        LinkStatus::Ok {
            status,
            post,
            redirected_to,
        } => {
            let mut text = match post {
                Some(post) => format!("OK ({status}), {post}"),
                None => format!("OK ({status})"),
            };
            if let Some(to) = redirected_to {
                text.push_str(&format!("; redirected to {to} (link to it directly)"));
            }
            text
        }
        LinkStatus::LeavesSite { status, to } => {
            format!("redirected ({status}) to another site: {to}")
        }
        LinkStatus::Broken { status } => format!("BROKEN ({status})"),
        LinkStatus::Other { status } => format!("status {status}"),
        LinkStatus::Failed(reason) => format!("could not be checked: {reason}"),
        LinkStatus::NotChecked(reason) => format!("not checked ({reason})"),
    }
}

/// 項目を`- `で並べる。項目の頭の空白（見出しの段）は`- `の前に置く。
/// 多ければ、残りの数を添える
fn bullet_list(items: &[String]) -> String {
    let mut lines: Vec<String> = items
        .iter()
        .take(MAX_LISTED_ITEMS)
        .map(|item| {
            let text = item.trim_start_matches(' ');
            let indent = &item[..item.len() - text.len()];
            format!("{indent}- {text}")
        })
        .collect();
    if items.len() > MAX_LISTED_ITEMS {
        lines.push(format!("- ... and {} more", items.len() - MAX_LISTED_ITEMS));
    }
    lines.join("\n")
}

/// リンクの文字（`"..."`）。無ければ、そのこと
fn quoted_link_text(text: &str) -> String {
    if text.is_empty() {
        "(no link text)".to_string()
    } else {
        format!("\"{}\"", truncate_chars_with_ellipsis(text, 80))
    }
}

/// 結果の文
fn post_structure_text(
    post: &WordPressPost,
    post_type: &str,
    structure: &PostStructure,
    site: Option<&url::Url>,
    statuses: &HashMap<String, LinkStatus>,
) -> String {
    let mut sections = vec![format!(
        "Structure of {post_type} {} (Status: {}): {}",
        display_opt_id(post.id),
        post.status,
        element_text(&post.title.rendered)
    )];
    if let Some(label) = post_view_label(post) {
        sections.push(label);
    }
    let mut warnings = heading_warnings(&structure.headings);

    // 見出し
    if structure.headings.is_empty() {
        sections.push("Headings: none".to_string());
    } else {
        let items: Vec<String> = structure
            .headings
            .iter()
            .map(|h| {
                let indent = "  ".repeat(usize::from(h.level.saturating_sub(2)));
                let text = if h.text.is_empty() {
                    "(empty)"
                } else {
                    &h.text
                };
                format!("{indent}h{} {text}", h.level)
            })
            .collect();
        sections.push(format!(
            "Headings ({}):\n{}",
            items.len(),
            bullet_list(&items)
        ));
    }

    // リンク
    let (internal, external): (Vec<&ContentLink>, Vec<&ContentLink>) =
        structure.links.iter().partition(|link| {
            site.zip(url::Url::parse(&link.url).ok())
                .is_some_and(|(site, url)| same_site(&url, site))
        });
    let internal_items: Vec<String> = internal
        .iter()
        .map(|link| {
            let status = statuses
                .get(&link.url)
                .map(link_status_text)
                .unwrap_or_else(|| "not checked".to_string());
            format!("{} {}: {status}", link.url, quoted_link_text(&link.text))
        })
        .collect();
    sections.push(if internal_items.is_empty() {
        "Internal links: none".to_string()
    } else {
        format!(
            "Internal links ({}):\n{}",
            internal_items.len(),
            bullet_list(&internal_items)
        )
    });
    let external_items: Vec<String> = external
        .iter()
        .map(|link| format!("{} {}", link.url, quoted_link_text(&link.text)))
        .collect();
    sections.push(if external_items.is_empty() {
        "External links: none".to_string()
    } else {
        format!(
            "External links ({}, not checked):\n{}",
            external_items.len(),
            bullet_list(&external_items)
        )
    });
    if structure.fragment_links > 0 {
        sections.push(format!(
            "Links within the page (#...): {}",
            structure.fragment_links
        ));
    }
    let broken = internal
        .iter()
        .filter(|link| matches!(statuses.get(&link.url), Some(LinkStatus::Broken { .. })))
        .count();
    if broken > 0 {
        warnings.push(format!(
            "{broken} internal link(s) are broken: fix or remove them (update_post, or replace_in_posts for links in many posts)."
        ));
    }
    let redirected = internal
        .iter()
        .filter(|link| {
            matches!(
                statuses.get(&link.url),
                Some(
                    LinkStatus::Ok {
                        redirected_to: Some(_),
                        ..
                    } | LinkStatus::LeavesSite { .. }
                )
            )
        })
        .count();
    if redirected > 0 {
        warnings.push(format!(
            "{redirected} internal link(s) are redirected: link to the final URL instead."
        ));
    }
    let insecure = internal
        .iter()
        .filter(|link| {
            site.is_some_and(|site| site.scheme() == "https") && link.url.starts_with("http://")
        })
        .count();
    if insecure > 0 {
        warnings.push(format!(
            "{insecure} internal link(s) use http:// while the site uses https://: change them to https://."
        ));
    }
    let no_text = structure
        .links
        .iter()
        .filter(|link| link.text.is_empty())
        .count();
    if no_text > 0 {
        warnings.push(format!(
            "{no_text} link(s) have no text: give them text (or an image with alt text) that says where they go."
        ));
    }

    // 画像
    let image_items: Vec<String> = structure
        .images
        .iter()
        .filter_map(|image| match image.alt.as_deref() {
            None => Some(format!("{}: no alt attribute", image.src)),
            Some("") => Some(format!("{}: empty alt", image.src)),
            Some(_) => None,
        })
        .collect();
    sections.push(if structure.images.is_empty() {
        "Images: none".to_string()
    } else if image_items.is_empty() {
        format!("Images ({}): all have alt text", structure.images.len())
    } else {
        format!(
            "Images ({}, {} without alt text):\n{}",
            structure.images.len(),
            image_items.len(),
            bullet_list(&image_items)
        )
    });
    if !image_items.is_empty() {
        warnings.push(format!(
            "{} image(s) have no alt text: describe what each shows, in the post's image block (update_post) or for the file in the media library (update_media, alt_text; it is used when the image is inserted again). Leave alt empty only for decorative images.",
            image_items.len()
        ));
    }

    sections.push(if warnings.is_empty() {
        "Warnings: none".to_string()
    } else {
        format!(
            "Warnings:\n{}",
            warnings
                .iter()
                .map(|w| format!("- {w}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    });
    sections.join("\n")
}

/// リンクを確かめるHTTPクライアント。サイトの外への転送は追わない
/// （サイトの外に要求を送らない）。サインインはしない（読者に見える
/// 状態を確かめる）
fn link_check_client(site: &url::Url) -> Result<Client, McpError> {
    let policy_site = site.clone();
    Client::builder()
        .timeout(LINK_CHECK_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent("mcp-rs/1.0")
        .https_only(site.scheme() == "https")
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many redirects")
            } else if same_site(attempt.url(), &policy_site) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(McpError::Http)
}

/// 転送先（`Location`）を、利用者名・パスワードを除いて書く。それが無ければ、
/// 相対URLも含めて、そのまま書く。URLとして読めなければ、中身は書かない
/// （利用者名・パスワードを除けないため。PR #919のレビュー）
fn location_without_credentials(location: &str, base: &str) -> String {
    let resolved = url::Url::parse(location)
        .or_else(|_| url::Url::parse(base).and_then(|base| base.join(location)));
    match resolved {
        Ok(mut url) if !url.username().is_empty() || url.password().is_some() => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.to_string()
        }
        Ok(_) => location.to_string(),
        Err(_) => "(a Location that is not a valid URL)".to_string(),
    }
}

/// 1つのページを`HEAD`で読み、状態を返す。`HEAD`を受け付けない
/// サーバーには`GET`で送り直す（本文は読まない）。`GET`の前に
/// `fallback_delay`だけ待つ（同じホストへの間隔。#895）
pub(super) async fn check_link(client: &Client, url: &str, fallback_delay: Duration) -> LinkStatus {
    let send = |method: reqwest::Method| client.request(method, url).send();
    // `HEAD`から`GET`に切り替えても、合わせて`LINK_CHECK_TIMEOUT`まで
    // （PR #884のレビュー）
    let response = tokio::time::timeout(LINK_CHECK_TIMEOUT, async {
        match send(reqwest::Method::HEAD).await {
            Ok(response) if matches!(response.status().as_u16(), 405 | 501) => {
                tokio::time::sleep(fallback_delay).await;
                send(reqwest::Method::GET).await
            }
            other => other,
        }
    })
    .await;
    let response = match response {
        Ok(Ok(response)) => response,
        Err(_) => return LinkStatus::Failed("timed out".to_string()),
        Ok(Err(e)) if e.is_timeout() => return LinkStatus::Failed("timed out".to_string()),
        Ok(Err(e)) => return LinkStatus::Failed(e.without_url().to_string()),
    };
    let status = response.status().as_u16();
    match status {
        200..=299 => {
            let final_url = response.url().as_str();
            let redirected_to = (final_url != url).then(|| final_url.to_string());
            let post = post_from_link_headers(
                response
                    .headers()
                    .get_all(reqwest::header::LINK)
                    .iter()
                    .filter_map(|v| v.to_str().ok()),
            );
            LinkStatus::Ok {
                status,
                post,
                redirected_to,
            }
        }
        // サイトの外への転送（追わない）。相対の`Location`は、応答した
        // URL（サイトの中の転送の後）に対して読む
        300..=399 => LinkStatus::LeavesSite {
            status,
            to: response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map_or_else(
                    || "(no Location)".to_string(),
                    |location| location_without_credentials(location, response.url().as_str()),
                ),
        },
        404 | 410 => LinkStatus::Broken { status },
        _ => LinkStatus::Other { status },
    }
}

impl WordPressHandler {
    /// サイトの中へのリンクを確かめる。同じURLは1回だけ。数・時間に上限がある
    async fn check_internal_links(
        &self,
        site: &url::Url,
        urls: Vec<String>,
    ) -> HashMap<String, LinkStatus> {
        let mut unique = urls;
        unique.sort();
        unique.dedup();
        let mut statuses = HashMap::new();
        let skipped = if unique.len() > MAX_CHECKED_LINKS {
            unique.split_off(MAX_CHECKED_LINKS)
        } else {
            Vec::new()
        };
        for url in skipped {
            statuses.insert(url, LinkStatus::NotChecked("too many links"));
        }
        let client = match link_check_client(site) {
            Ok(client) => client,
            Err(e) => {
                warn!("Failed to build the client for check_post_structure: {}", e);
                for url in unique {
                    statuses.insert(url, LinkStatus::Failed(e.to_string()));
                }
                return statuses;
            }
        };
        let client = &client;
        let deadline = tokio::time::Instant::now() + LINK_CHECK_TOTAL_TIMEOUT;
        let checked: Vec<(String, Option<LinkStatus>)> = futures::stream::iter(unique)
            .map(|url| async move {
                let status =
                    tokio::time::timeout_at(deadline, check_link(client, &url, Duration::ZERO))
                        .await
                        .ok();
                (url, status)
            })
            .buffer_unordered(LINK_CHECK_CONCURRENCY)
            .collect()
            .await;
        for (url, status) in checked {
            statuses.insert(
                url,
                status.unwrap_or(LinkStatus::NotChecked("time limit reached")),
            );
        }
        statuses
    }

    /// `check_post_structure`（#783）。投稿の見出し・リンク・画像を取り出し、
    /// サイトの中へのリンクを確かめる（`check_links`が偽なら確かめない）
    pub(super) async fn check_post_structure(
        &self,
        post_id: u64,
        post_type: &str,
        check_links: bool,
    ) -> Result<String, McpError> {
        let post = self.get_post(post_id, post_type, false).await?;
        // 本文が返らなければ、空の本文として確かめない（PR #884のレビュー）
        let unreadable = match &post.content {
            None => {
                Some("WordPress did not return its content (the post type may have no content)")
            }
            Some(content) if content.protected && content.rendered.trim().is_empty() => Some(
                "it is password protected, and WordPress hid its content from these credentials",
            ),
            Some(_) => None,
        };
        if let Some(reason) = unreadable {
            return Err(McpError::ExternalApi(format!(
                "Cannot check the structure of {post_type} {post_id}: {reason}."
            )));
        }
        let html = post
            .content
            .as_ref()
            .map(|c| c.rendered.as_str())
            .unwrap_or_default();
        let site = url::Url::parse(&self.base_url).ok();
        let page_url = post
            .link
            .as_deref()
            .and_then(|link| url::Url::parse(link).ok())
            .or_else(|| site.clone());
        let structure = extract_structure(html, page_url.as_ref());
        let internal: Vec<String> = structure
            .links
            .iter()
            .filter_map(|link| {
                let url = url::Url::parse(&link.url).ok()?;
                site.as_ref()
                    .is_some_and(|site| same_site(&url, site))
                    .then(|| link.url.clone())
            })
            .collect();
        let statuses = if !check_links {
            internal
                .into_iter()
                .map(|url| (url, LinkStatus::NotChecked("check_links is false")))
                .collect()
        } else {
            // httpsのサイトで、http://のリンクは読めない（HTTPSだけを使う）
            let (insecure, checkable): (Vec<String>, Vec<String>) =
                internal.into_iter().partition(|url| {
                    site.as_ref().is_some_and(|site| site.scheme() == "https")
                        && url.starts_with("http://")
                });
            let mut statuses = match &site {
                Some(site) => self.check_internal_links(site, checkable).await,
                None => HashMap::new(),
            };
            for url in insecure {
                statuses.insert(url, LinkStatus::NotChecked("http:// link"));
            }
            statuses
        };
        Ok(post_structure_text(
            &post,
            post_type,
            &structure,
            site.as_ref(),
            &statuses,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_location_without_credentials() {
        let base = "https://a.example/x";
        for (location, expected) in [
            ("https://b.example/y", "https://b.example/y"),
            ("/moved", "/moved"),
            ("https://user:pw@b.example/y", "https://b.example/y"),
            ("//user@b.example/y", "https://b.example/y"),
            (
                "https://user:pw@b.example:bad/y",
                "(a Location that is not a valid URL)",
            ),
        ] {
            assert_eq!(
                location_without_credentials(location, base),
                expected,
                "{location}"
            );
        }
    }

    fn site() -> url::Url {
        url::Url::parse("https://example.com/").unwrap()
    }

    #[test]
    fn test_extract_structure() {
        let html = r##"
<!-- wp:heading --><h2 class="wp-block-heading" id="intro">Intro &amp; <em>setup</em></h2><!-- /wp:heading -->
<p>See <a href="/rust/#install">the Rust post</a>, <a href='https://example.com/?p=12&#038;x=1'>this</a>,
<a href="#intro">top</a>, <a href="mailto:a@example.com">mail</a>, <a>no href</a> and
<a href="https://other.example/">other</a>.</p>
<h4>Deep</h4>
<a href="https://example.com/img/"><img src="a.png" alt="A cat"></a>
<a href="https://example.com/icon/"><img src="/icon.svg" alt=""></a>
<a title="a > b" href="https://user:secret@example.com/quoted/">Quoted</a>
<img src="data:image/gif;base64,AAA" data-src="https://example.com/b.jpg" alt="">
<img src="https://example.com/c.jpg">
<script>var s = "<a href='/x/'>x</a>";</script>
"##;
        let page = url::Url::parse("https://example.com/hello/").unwrap();
        let s = extract_structure(html, Some(&page));
        assert_eq!(
            s.headings,
            vec![
                Heading {
                    level: 2,
                    text: "Intro & setup".to_string()
                },
                Heading {
                    level: 4,
                    text: "Deep".to_string()
                }
            ]
        );
        let urls: Vec<&str> = s.links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://example.com/rust/",
                "https://example.com/?p=12&x=1",
                "https://other.example/",
                "https://example.com/img/",
                "https://example.com/icon/",
                "https://example.com/quoted/"
            ]
        );
        // altの空の画像だけのリンクは、文字の無いリンク
        assert_eq!(s.links[4].text, "");
        assert_eq!(s.links[3].text, "[image: A cat]");
        assert_eq!(s.fragment_links, 1);
        assert_eq!(
            s.images,
            vec![
                ContentImage {
                    src: "https://example.com/hello/a.png".to_string(),
                    alt: Some("A cat".to_string())
                },
                ContentImage {
                    src: "https://example.com/icon.svg".to_string(),
                    alt: Some(String::new())
                },
                ContentImage {
                    src: "https://example.com/b.jpg".to_string(),
                    alt: Some(String::new())
                },
                ContentImage {
                    src: "https://example.com/c.jpg".to_string(),
                    alt: None
                }
            ]
        );
    }

    #[test]
    fn test_heading_warnings() {
        let h = |level: u8, text: &str| Heading {
            level,
            text: text.to_string(),
        };
        assert!(heading_warnings(&[h(2, "a"), h(3, "b"), h(2, "c")]).is_empty());
        let warnings =
            heading_warnings(&[h(1, "Title"), h(2, "a"), h(4, "b"), h(3, "")]).join("\n");
        assert!(warnings.contains("has an h1"), "{warnings}");
        assert!(
            warnings.contains("h2 \"a\" is followed by h4 \"b\", skipping a level: use h3"),
            "{warnings}"
        );
        assert!(warnings.contains("1 heading(s) have no text"), "{warnings}");
        let warnings = heading_warnings(&[h(3, "a")]).join("\n");
        assert!(warnings.contains("first heading is h3"), "{warnings}");
    }

    #[test]
    fn test_same_site() {
        let url = |s: &str| url::Url::parse(s).unwrap();
        assert!(same_site(&url("https://example.com/a/"), &site()));
        assert!(same_site(&url("https://www.EXAMPLE.com/a/"), &site()));
        assert!(same_site(&url("http://example.com/a/"), &site()));
        assert!(!same_site(&url("https://example.org/"), &site()));
        assert!(!same_site(&url("https://example.com:8443/"), &site()));
        assert!(!same_site(&url("https://blog.example.com/"), &site()));
    }

    #[test]
    fn test_post_from_link_headers() {
        let headers = [
            r#"<https://example.com/wp-json/>; rel="https://api.w.org/""#,
            r#"<https://example.com/wp-json/wp/v2/posts/12>; rel="alternate"; title="JSON"; type="application/json", <https://example.com/?p=12>; rel=shortlink"#,
        ];
        assert_eq!(
            post_from_link_headers(headers.into_iter()),
            Some("posts 12".to_string())
        );
        assert_eq!(
            post_from_link_headers(
                [r#"<https://example.com/?rest_route=/wp/v2/pages/56>; rel="alternate"; type="application/json""#]
                    .into_iter()
            ),
            Some("pages 56".to_string())
        );
        assert_eq!(
            post_from_link_headers(["<https://example.com/?p=34>; rel=shortlink"].into_iter()),
            Some("ID 34".to_string())
        );
        assert_eq!(
            post_from_link_headers(
                [r#"<https://example.com/wp-json/>; rel="https://api.w.org/""#].into_iter()
            ),
            None
        );
    }

    #[test]
    fn test_decode_entities() {
        assert_eq!(
            decode_entities("a &amp; b &#038; c &#x2019; &lt;&gt; &unknown; &#99999999;"),
            "a & b & c \u{2019} <> &unknown; &#99999999;"
        );
        // 名前付きのもの（#945）。大文字と小文字を区別し、2文字のもの・数字の
        // 入る名前・いちばん長い名前も戻す
        assert_eq!(
            decode_entities("&copy;&eacute;&Eacute;&quot;&apos;&nbsp;&frac12;&NotEqualTilde;"),
            "\u{a9}\u{e9}\u{c9}\"'\u{a0}\u{bd}\u{2242}\u{338}"
        );
        assert_eq!(
            decode_entities("&CounterClockwiseContourIntegral;"),
            "\u{2233}"
        );
        // 1回だけ戻す。`;`の無いもの（URLの引数等）と、途中までの名前は残す
        assert_eq!(
            decode_entities("&amp;copy; ?a=1&copy=2 &CounterClockwise;"),
            "&copy; ?a=1&copy=2 &CounterClockwise;"
        );
    }

    /// リンクの`href`は、ブラウザーが開くURLと同じ形にする（#945）
    #[test]
    fn test_links_with_named_entities_in_href() {
        let structure = extract_structure(
            r#"<a href="https://example.com/caf&eacute;?a=1&amp;b=&copy;">x</a>"#,
            None,
        );
        let expected = url::Url::parse("https://example.com/caf\u{e9}?a=1&b=\u{a9}").unwrap();
        assert_eq!(url::Url::parse(&structure.links[0].url).unwrap(), expected);
    }

    /// 見出し・リンクの状態を、`Link`ヘッダーを付ける小さなサーバーで確かめる
    async fn spawn_link_server() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let base = base_url.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let base = base.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&buf).to_string();
                    let mut words = request.split_whitespace();
                    let method = words.next().unwrap_or("").to_string();
                    let path = words.next().unwrap_or("").to_string();
                    let post = serde_json::json!({
                        "id": 7,
                        "status": "draft",
                        "type": "post",
                        "link": format!("{base}/?p=7"),
                        "title": {"rendered": "Hello"},
                        "content": {"rendered": format!(
                            "<h2>A</h2><h4>B</h4><p><a href=\"{base}/rust/\">Rust</a> <a href=\"/gone/\">Gone</a> <a href=\"/old/\">Old</a> <a href=\"/head-refused/\">Refused</a> <a href=\"/away/\">Away</a> <a href=\"https://other.example/\">Other</a></p><img src=\"{base}/a.png\">"
                        )}
                    })
                    .to_string();
                    let (status, headers, body) = match (method.as_str(), path.as_str()) {
                        (_, p) if p.starts_with("/wp-json/wp/v2/posts/7") => {
                            ("200 OK", String::new(), post)
                        }
                        (_, "/rust/") => (
                            "200 OK",
                            format!("Link: <{base}/wp-json/wp/v2/posts/12>; rel=\"alternate\"; type=\"application/json\"\r\n"),
                            String::new(),
                        ),
                        (_, "/old/") => (
                            "301 Moved Permanently",
                            format!("Location: {base}/rust/\r\n"),
                            String::new(),
                        ),
                        (_, "/away/") => (
                            "302 Found",
                            "Location: https://other.example/away/\r\n".to_string(),
                            String::new(),
                        ),
                        ("HEAD", "/head-refused/") => {
                            ("405 Method Not Allowed", String::new(), String::new())
                        }
                        ("GET", "/head-refused/") => ("200 OK", String::new(), String::new()),
                        _ => ("404 Not Found", String::new(), String::new()),
                    };
                    let body = if method == "HEAD" {
                        String::new()
                    } else {
                        body
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        base_url
    }

    /// 本文が返らない・パスワードで隠されたときは、空の本文として確かめない
    /// （PR #884のレビュー）
    #[tokio::test]
    async fn test_unreadable_content_is_not_checked_as_empty() {
        let post = |id: u64, content: Option<serde_json::Value>| {
            let mut post = serde_json::json!({
                "id": id,
                "status": "publish",
                "type": "post",
                "link": "https://example.com/?p=1",
                "title": {"rendered": "T"}
            });
            if let Some(content) = content {
                post["content"] = content;
            }
            post.to_string()
        };
        let base_url = spawn_routing_server(vec![
            ("/wp-json/wp/v2/posts/1", "200 OK", post(1, None)),
            (
                "/wp-json/wp/v2/posts/2",
                "200 OK",
                post(
                    2,
                    Some(serde_json::json!({"rendered": "", "protected": true})),
                ),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);
        for (id, why) in [(1, "did not return its content"), (2, "password protected")] {
            let result = call_tool_with(
                &handler,
                "check_post",
                serde_json::json!({"check": "structure", "post_id": id}),
            )
            .await;
            match result {
                Err(McpError::ExternalApi(msg)) => assert!(msg.contains(why), "{msg}"),
                other => panic!("{id}: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn test_check_post_structure_tool() {
        let base_url = spawn_link_server().await;
        let handler = handler_for_local_server(base_url.clone());
        let result = call_tool_with(
            &handler,
            "check_post",
            serde_json::json!({"check": "structure", "post_id": 7}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("Structure of post 7 (Status: draft): Hello"),
            "{text}"
        );
        assert!(text.contains("- h2 A\n    - h4 B"), "{text}");
        assert!(
            text.contains(&format!("{base_url}/rust/ \"Rust\": OK (200), posts 12")),
            "{text}"
        );
        assert!(
            text.contains(&format!("{base_url}/gone/ \"Gone\": BROKEN (404)")),
            "{text}"
        );
        assert!(
            text.contains(&format!(
                "{base_url}/old/ \"Old\": OK (200), posts 12; redirected to {base_url}/rust/"
            )),
            "{text}"
        );
        assert!(
            text.contains(&format!("{base_url}/head-refused/ \"Refused\": OK (200)")),
            "{text}"
        );
        assert!(
            text.contains("External links (1, not checked):\n- https://other.example/ \"Other\""),
            "{text}"
        );
        assert!(text.contains("Images (1, 1 without alt text)"), "{text}");
        assert!(text.contains("skipping a level"), "{text}");
        assert!(text.contains("1 internal link(s) are broken"), "{text}");
        // サイトの外への転送は追わない
        assert!(
            text.contains(&format!(
                "{base_url}/away/ \"Away\": redirected (302) to another site: https://other.example/away/"
            )),
            "{text}"
        );
        assert!(text.contains("2 internal link(s) are redirected"), "{text}");

        // check_linksが偽なら、リンクを読まない
        let result = call_tool_with(
            &handler,
            "check_post",
            serde_json::json!({"check": "structure", "post_id": 7, "check_links": false}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains(&format!(
                "{base_url}/gone/ \"Gone\": not checked (check_links is false)"
            )),
            "{text}"
        );
        assert!(!text.contains("BROKEN"), "{text}");
    }
}
