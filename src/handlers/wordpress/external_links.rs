//! `check_external_links`（#895）。記事の中の、ほかのサイトへのリンクを
//! 確かめ、切れたもの・転送されるものを記事ごとに報告する。
//!
//! 記事の本文（だれでも書ける）が送り先を決めるので、送り先を絞る。
//! - `http`・`https`で、ポートは80か443だけ。URLに利用者名・パスワードが
//!   あるものは送らない
//! - 公開のアドレスにだけ送る。名前は、引いた後のアドレスで確かめる
//!   （[`PublicOnlyResolver`]。DNS rebindingで内部のアドレスを指されても
//!   届かない）。IPアドレスのURLも同じ
//! - 転送は追わない（転送されるリンクとして報告する）。プロキシの設定は
//!   使わない（プロキシが名前を引くと、アドレスを確かめられない）
//! - 資格情報・クッキーは送らない。`HEAD`を断るサイトには`GET`で送り、
//!   本文は読まない
//! - 1回に確かめるのは`MAX_LINKS_PER_CALL`件まで。同じホストへは1つずつ、
//!   `SAME_HOST_INTERVAL`の間を空ける。全体の時間にも上限がある

use super::post_structure::{check_link, extract_structure, same_site, LinkStatus};
use super::*;
use futures::StreamExt;
use std::net::{IpAddr, SocketAddr};

/// 1回に確かめるリンク（同じURLは1つ）の数の上限
const MAX_LINKS_PER_CALL: usize = 100;
/// 1回に読む記事の数の既定と上限
const DEFAULT_POSTS_PER_CALL: u64 = 20;
const MAX_POSTS_PER_CALL: u64 = 100;
/// 同時に確かめるホストの数
const HOST_CONCURRENCY: usize = 4;
/// 同じホストへの要求の間隔
const SAME_HOST_INTERVAL: Duration = Duration::from_secs(1);
/// 1つのリンクを確かめる時間の上限
const EXTERNAL_LINK_TIMEOUT: Duration = Duration::from_secs(10);
/// 1回の呼び出しで、リンクを確かめる時間の上限
const EXTERNAL_LINKS_TOTAL_TIMEOUT: Duration = Duration::from_secs(90);

/// 確かめる記事
pub(super) enum ExternalLinksTarget {
    /// 1つの記事
    Post {
        post_id: u64,
        post_type: String,
        link_offset: usize,
    },
    /// 公開済みの記事を、IDの小さい順に`offset`件飛ばして`count`件
    Posts {
        post_type: String,
        offset: u64,
        count: u64,
        link_offset: usize,
    },
}

impl ExternalLinksTarget {
    /// ツールの引数から
    pub(super) fn from_args(args: &HashMap<String, serde_json::Value>) -> Result<Self, McpError> {
        let post_type = match args.get("post_type") {
            None | Some(serde_json::Value::Null) => "post".to_string(),
            Some(serde_json::Value::String(t)) if !t.trim().is_empty() => t.trim().to_string(),
            Some(_) => {
                return Err(McpError::InvalidParams(
                    "post_type must be a post type name such as 'post' or 'page'".to_string(),
                ))
            }
        };
        let number = |key: &str| -> Result<Option<u64>, McpError> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(value) => value.as_u64().map(Some).ok_or_else(|| {
                    McpError::InvalidParams(format!("{key} must be a non-negative integer"))
                }),
            }
        };
        // 1つ目の記事の、ほかのサイトへのリンクを、いくつ飛ばすか（前の
        // 呼び出しが記事の途中で止まったとき）
        let link_offset = number("link_offset")?.unwrap_or(0) as usize;
        match args.get("post_id") {
            None | Some(serde_json::Value::Null) => {}
            Some(value) => {
                let post_id = positive_integer_id(value).ok_or_else(|| {
                    McpError::InvalidParams("post_id must be a positive integer".to_string())
                })?;
                if let Some(key) = ["offset", "count"].iter().find(|k| args.contains_key(**k)) {
                    return Err(McpError::InvalidParams(format!(
                        "{key} is used only without post_id"
                    )));
                }
                return Ok(Self::Post {
                    post_id,
                    post_type,
                    link_offset,
                });
            }
        }
        let count = number("count")?.unwrap_or(DEFAULT_POSTS_PER_CALL);
        if !(1..=MAX_POSTS_PER_CALL).contains(&count) {
            return Err(McpError::InvalidParams(format!(
                "count must be 1 to {MAX_POSTS_PER_CALL}"
            )));
        }
        Ok(Self::Posts {
            post_type,
            offset: number("offset")?.unwrap_or(0),
            count,
            link_offset,
        })
    }
}

/// 公開のアドレスだけを返す、名前の引き方（#895）
struct PublicOnlyResolver;

impl reqwest::dns::Resolve for PublicOnlyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|address| crate::egress_proxy::is_public(address.ip()))
                .collect();
            if addresses.is_empty() {
                return Err(std::io::Error::other(format!(
                    "{host} does not resolve to a public address"
                ))
                .into());
            }
            let addresses: reqwest::dns::Addrs = Box::new(addresses.into_iter());
            Ok(addresses)
        })
    }
}

/// ほかのサイトへのリンクを確かめるHTTPクライアント。`allow_private`は
/// テストだけで使う（試しのサーバーは127.0.0.1にある）
fn external_link_client(allow_private: bool) -> Result<Client, McpError> {
    let mut builder = Client::builder()
        .timeout(EXTERNAL_LINK_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent("mcp-rs/1.0 (link checker)")
        .no_proxy()
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .redirect(reqwest::redirect::Policy::none());
    if !allow_private {
        builder = builder.dns_resolver(Arc::new(PublicOnlyResolver));
    }
    builder.build().map_err(McpError::Http)
}

/// 送らないリンクなら、その理由。`allow_private`（テストだけ）は、
/// アドレスとポートを確かめない
fn refusal(url: &url::Url, allow_private: bool) -> Option<&'static str> {
    if !matches!(url.scheme(), "http" | "https") {
        return Some("not an http or https link");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some("it has a user name or password in it");
    }
    if allow_private {
        return None;
    }
    if !matches!(url.port(), None | Some(80) | Some(443)) {
        return Some("a port other than 80 or 443");
    }
    let public = match url.host() {
        Some(url::Host::Ipv4(ip)) => crate::egress_proxy::is_public(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => crate::egress_proxy::is_public(IpAddr::V6(ip)),
        Some(url::Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            domain != "localhost" && !domain.ends_with(".localhost")
        }
        None => return Some("it has no host"),
    };
    (!public).then_some("not a public address")
}

/// 1つの記事の、ほかのサイトへのリンク
struct PostLinks {
    id: u64,
    title: String,
    /// 確かめるリンク（同じURLは1つ、本文の順）
    urls: Vec<String>,
    /// 送らないリンクと、その理由
    refused: Vec<(String, &'static str)>,
    /// サイトの中へのリンクの数（`check_post_structure`で確かめる）
    internal: usize,
    /// 確かめられない理由（本文が読めない等）
    unreadable: Option<&'static str>,
}

/// 本文からリンクを分ける
fn post_links(
    id: u64,
    title: String,
    html: &str,
    link: Option<&str>,
    site: Option<&url::Url>,
    allow_private: bool,
) -> PostLinks {
    let page_url = link
        .and_then(|link| url::Url::parse(link).ok())
        .or_else(|| site.cloned());
    let structure = extract_structure(html, page_url.as_ref());
    let mut post = PostLinks {
        id,
        title,
        urls: Vec::new(),
        refused: Vec::new(),
        internal: 0,
        unreadable: None,
    };
    // 同じURLは1つにする（リンクの多い記事でも、比べる回数が増えないよう
    // `HashSet`で）
    let mut seen_urls = std::collections::HashSet::new();
    let mut seen_refused = std::collections::HashSet::new();
    for link in structure.links {
        let Ok(url) = url::Url::parse(&link.url) else {
            continue;
        };
        if site.is_some_and(|site| same_site(&url, site)) {
            post.internal += 1;
            continue;
        }
        let reason = if link.had_credentials {
            Some("it has a user name or password in it")
        } else {
            refusal(&url, allow_private)
        };
        if let Some(reason) = reason {
            if seen_refused.insert(link.url.clone()) {
                post.refused.push((link.url, reason));
            }
        } else if seen_urls.insert(link.url.clone()) {
            post.urls.push(link.url);
        }
    }
    post
}

/// 読めた記事を、`PostLinks`にする。パスワードで守られた記事等は、確かめ
/// られないと書く
fn post_links_from_json(
    post: &serde_json::Value,
    site: Option<&url::Url>,
    allow_private: bool,
) -> Option<PostLinks> {
    let id = post.get("id")?.as_u64()?;
    let title = post
        .pointer("/title/rendered")
        .and_then(|t| t.as_str())
        .map(|t| post_structure::decode_entities(t).trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "no title".to_string());
    let content = post.get("content");
    let html = content
        .and_then(|c| c.get("rendered"))
        .and_then(|r| r.as_str());
    let protected = content
        .and_then(|c| c.get("protected"))
        .and_then(|p| p.as_bool())
        .unwrap_or(false);
    let unreadable = match html {
        None => Some("WordPress did not return its content"),
        Some(html) if protected && html.trim().is_empty() => Some("it is password protected"),
        Some(_) => None,
    };
    let mut links = post_links(
        id,
        title,
        html.unwrap_or_default(),
        post.get("link").and_then(|l| l.as_str()),
        site,
        allow_private,
    );
    links.unreadable = unreadable;
    Some(links)
}

/// 確かめた結果の、1行の書き方。問題が無ければ`None`
fn problem_text(url: &str, status: &LinkStatus) -> Option<(Problem, String)> {
    Some(match status {
        LinkStatus::Ok { .. } => return None,
        LinkStatus::Broken { status } => (Problem::Broken, format!("broken ({status}): {url}")),
        LinkStatus::LeavesSite { status, to } => (
            Problem::Redirected,
            format!("redirected ({status}) to {to}: {url}"),
        ),
        LinkStatus::Other { status } => (
            Problem::Unknown,
            format!("could not tell (the site answered {status}): {url}"),
        ),
        LinkStatus::Failed(reason) => (
            Problem::Unknown,
            format!("could not check ({reason}): {url}"),
        ),
        LinkStatus::NotChecked(reason) => (
            Problem::NotChecked,
            format!("not checked ({reason}): {url}"),
        ),
    })
}

/// 結果の種類
#[derive(Clone, Copy, PartialEq)]
enum Problem {
    Broken,
    Redirected,
    Unknown,
    NotChecked,
}

/// リンクの数の上限（`limit`）までの記事を、前から選ぶ。1つ目の記事だけで
/// 超えるなら、その記事の始めの`limit`件だけを確かめ、残りは確かめない。
/// 選んだ記事の数、確かめるURL、上限を超えて確かめないURLを返す
fn select_posts(posts: &[PostLinks], limit: usize) -> (usize, Vec<String>, Vec<String>) {
    let mut selected = 0;
    let mut urls: Vec<String> = Vec::new();
    let mut over_limit: Vec<String> = Vec::new();
    for post in posts {
        let new: Vec<&String> = post.urls.iter().filter(|u| !urls.contains(u)).collect();
        if selected > 0 && urls.len() + new.len() > limit {
            break;
        }
        for url in new {
            if urls.len() < limit {
                urls.push(url.clone());
            } else {
                over_limit.push(url.clone());
            }
        }
        selected += 1;
    }
    (selected, urls, over_limit)
}

/// 次に続ける位置。確かめ終えていない最初の記事の、`posts`の中の位置と、
/// その記事の中で確かめ終えたリンクの数（前から続けて）。`first_link_offset`
/// は、1つ目の記事で飛ばしたリンクの数。すべて確かめ終えたら`None`
fn resume_point(
    posts: &[PostLinks],
    statuses: &HashMap<String, LinkStatus>,
    first_link_offset: usize,
) -> Option<(usize, usize)> {
    let done = |url: &String| {
        statuses
            .get(url)
            .is_some_and(|s| !matches!(s, LinkStatus::NotChecked(_)))
    };
    posts.iter().enumerate().find_map(|(index, post)| {
        let checked = post.urls.iter().take_while(|url| done(url)).count();
        (checked < post.urls.len()).then(|| {
            (
                index,
                checked + if index == 0 { first_link_offset } else { 0 },
            )
        })
    })
}

/// `urls`を確かめる。ホストごとに1つずつ、間を空けて送る。期限（全体の
/// 上限と、要求の期限 #916）を過ぎたものは、確かめていないとする
async fn check_external_urls(
    client: &Client,
    urls: &[String],
    total_timeout: Duration,
) -> HashMap<String, LinkStatus> {
    let mut by_host: Vec<(String, Vec<String>)> = Vec::new();
    for url in urls {
        let host = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .unwrap_or_default();
        match by_host.iter_mut().find(|(h, _)| *h == host) {
            Some((_, list)) => list.push(url.clone()),
            None => by_host.push((host, vec![url.clone()])),
        }
    }
    let deadline = tokio::time::Instant::now() + total_timeout;
    let checked: Vec<Vec<(String, LinkStatus)>> = futures::stream::iter(by_host)
        .map(|(_, urls)| async move {
            let mut statuses = Vec::new();
            for (index, url) in urls.into_iter().enumerate() {
                // 同じホストへは間を空ける。間を空けると期限を過ぎるなら、
                // 待たずに、残りを確かめていないとする
                let wait = if index > 0 {
                    SAME_HOST_INTERVAL
                } else {
                    Duration::ZERO
                };
                let status = if tokio::time::Instant::now() + wait >= deadline
                    || crate::mcp::deadline_is_near()
                {
                    LinkStatus::NotChecked("time limit reached")
                } else {
                    match tokio::time::timeout_at(
                        deadline,
                        crate::mcp::until_deadline_is_near(async {
                            tokio::time::sleep(wait).await;
                            check_link(client, &url, SAME_HOST_INTERVAL).await
                        }),
                    )
                    .await
                    {
                        Ok(Ok(status)) => status,
                        _ => LinkStatus::NotChecked("time limit reached"),
                    }
                };
                statuses.push((url, status));
            }
            statuses
        })
        .buffer_unordered(HOST_CONCURRENCY)
        .collect()
        .await;
    checked.into_iter().flatten().collect()
}

impl WordPressHandler {
    /// `check_external_links`（#895）。`allow_private`は、テストだけで`true`
    pub(super) async fn check_external_links_text(
        &self,
        target: &ExternalLinksTarget,
        allow_private: bool,
    ) -> Result<String, McpError> {
        let site = url::Url::parse(&self.base_url).ok();
        let (mut posts, offset, total) = match target {
            ExternalLinksTarget::Post {
                post_id, post_type, ..
            } => {
                let post = self.get_post(*post_id, post_type, false).await?;
                let value = serde_json::to_value(&post).map_err(McpError::Serialization)?;
                let links = post_links_from_json(&value, site.as_ref(), allow_private).ok_or_else(
                    || McpError::ExternalApi("WordPress did not return the post's ID".to_string()),
                )?;
                (vec![links], None, None)
            }
            ExternalLinksTarget::Posts {
                post_type,
                offset,
                count,
                ..
            } => {
                let endpoint = self.post_type_endpoint(post_type).await?;
                let url = format!(
                    "{}/wp-json/wp/v2/{endpoint}?status=publish&orderby=id&order=asc&per_page={count}&offset={offset}&_fields=id,link,title,content",
                    self.base_url
                );
                info!("Reading {count} published {post_type} items from {offset} to check their links");
                let (items, _, total): (Vec<serde_json::Value>, u32, u64) = self
                    .execute_request_with_retry_capturing_total_pages(
                        self.authed(self.client.get(&url)),
                        None,
                    )
                    .await?;
                let posts: Vec<PostLinks> = items
                    .iter()
                    .filter_map(|post| post_links_from_json(post, site.as_ref(), allow_private))
                    .collect();
                // 総数のヘッダーが無ければ、読めた分から数える
                let total = total.max(offset + items.len() as u64);
                (posts, Some(*offset), Some(total))
            }
        };

        // 前の呼び出しが記事の途中で止まったなら、1つ目の記事の確かめた分を
        // 飛ばす。送らないリンク・サイトの中へのリンクは、前に書いた
        let link_offset = match target {
            ExternalLinksTarget::Post { link_offset, .. }
            | ExternalLinksTarget::Posts { link_offset, .. } => *link_offset,
        };
        let mut started_from = None;
        if link_offset > 0 {
            if let Some(first) = posts.first_mut() {
                first.urls.drain(..link_offset.min(first.urls.len()));
                first.refused.clear();
                first.internal = 0;
                started_from = Some(first.id);
            }
        }
        let (selected, urls, over_limit) = select_posts(&posts, MAX_LINKS_PER_CALL);
        let posts = &posts[..selected];

        let mut statuses = if urls.is_empty() {
            HashMap::new()
        } else {
            let client = external_link_client(allow_private)?;
            check_external_urls(&client, &urls, EXTERNAL_LINKS_TOTAL_TIMEOUT).await
        };
        for url in over_limit {
            statuses.insert(url, LinkStatus::NotChecked("too many links in one call"));
        }

        // 期限・数の上限で確かめ終えなかった記事は、確かめ終えたリンクの
        // 次から続ける
        let resume = resume_point(posts, &statuses, link_offset);
        let finished = resume.map_or(posts.len(), |(index, _)| index);

        let mut counts = [0usize; 4];
        let mut sections = Vec::new();
        let mut fine = Vec::new();
        let mut internal = 0;
        for post in posts {
            internal += post.internal;
            if let Some(reason) = post.unreadable {
                sections.push(format!(
                    "Post {} ({}): not checked: {reason}",
                    post.id, post.title
                ));
                continue;
            }
            let mut lines = Vec::new();
            for url in &post.urls {
                let status = statuses
                    .get(url)
                    .cloned()
                    .unwrap_or(LinkStatus::NotChecked("time limit reached"));
                if let Some((kind, line)) = problem_text(url, &status) {
                    counts[kind as usize] += 1;
                    lines.push(format!("- {line}"));
                }
            }
            for (url, reason) in &post.refused {
                counts[Problem::NotChecked as usize] += 1;
                lines.push(format!("- not checked ({reason}): {url}"));
            }
            if lines.is_empty() {
                fine.push(post.id.to_string());
            } else {
                sections.push(format!(
                    "Post {} ({}):\n{}",
                    post.id,
                    post.title,
                    lines.join("\n")
                ));
            }
        }

        let checked = statuses
            .values()
            .filter(|s| !matches!(s, LinkStatus::NotChecked(_)))
            .count();
        let mut text = match (offset, total) {
            (Some(offset), Some(total)) if posts.is_empty() => {
                format!(
                    "No published items to check from offset {offset} (there are {total})."
                )
            }
            (Some(offset), Some(total)) if finished == 0 => format!(
                "Could not finish checking any of the published items from offset {offset} (of {total}) in this call: {checked} links checked."
            ),
            (Some(offset), Some(total)) => format!(
                "Checked the links to other sites in published items {} to {} of {total} (by ID, oldest first): {checked} links checked.",
                offset + 1,
                offset + finished as u64
            ),
            _ => format!("Checked the links to other sites: {checked} links checked."),
        };
        if let Some(id) = started_from {
            text.push_str(&format!(
                " In post {id}, the first {link_offset} links to other sites were skipped (checked before)."
            ));
        }
        text.push_str(&format!(
            " Broken: {}. Redirected: {}. Could not tell: {}. Not checked: {}.",
            counts[Problem::Broken as usize],
            counts[Problem::Redirected as usize],
            counts[Problem::Unknown as usize],
            counts[Problem::NotChecked as usize]
        ));
        if !sections.is_empty() {
            text.push_str(&format!("\n\n{}", sections.join("\n\n")));
        }
        if !fine.is_empty() {
            text.push_str(&format!(
                "\n\nNo problems found in: IDs {}",
                fine.join(", ")
            ));
        }
        if internal > 0 {
            text.push_str(&format!(
                "\n\nLinks to this site ({internal}) are not checked here: use check_post with check 'structure'"
            ));
        }
        // 続きの案内。`post_type`も書く（書かないと`post`に戻る）
        let go_on = |args: String| {
            let post_type = match target {
                ExternalLinksTarget::Post { post_type, .. }
                | ExternalLinksTarget::Posts { post_type, .. } => post_type,
            };
            format!(
                "\n\nTo go on, call check_external_links again with {args} and post_type {post_type}"
            )
        };
        match (target, resume) {
            (ExternalLinksTarget::Post { post_id, .. }, Some((_, next_link))) => {
                text.push_str(&go_on(format!(
                    "post_id {post_id}, link_offset {next_link}"
                )));
            }
            (ExternalLinksTarget::Posts { offset, .. }, Some((index, next_link))) => {
                let next = offset + index as u64;
                text.push_str(&go_on(if next_link > 0 {
                    format!("offset {next}, link_offset {next_link}")
                } else {
                    format!("offset {next}")
                }));
            }
            (ExternalLinksTarget::Posts { offset, .. }, None) if !posts.is_empty() => {
                let next = offset + finished as u64;
                if next < total.unwrap_or(0) {
                    text.push_str(&go_on(format!("offset {next}")));
                } else {
                    text.push_str("\n\nAll published items were checked.");
                }
            }
            _ => {}
        }
        text.push_str("\n\nA redirect is not always a problem (for example, http:// to https://). \"Could not tell\" includes sites that refuse automated requests (403, 429): open them in a browser.");
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::wordpress::test_support::*;

    fn url(text: &str) -> url::Url {
        url::Url::parse(text).unwrap()
    }

    #[test]
    fn test_refusal() {
        for (link, expected) in [
            ("https://example.com/a", None),
            ("http://example.com:80/a", None),
            ("https://8.8.8.8/", None),
            ("ftp://example.com/", Some("not an http or https link")),
            (
                "https://user:pw@example.com/",
                Some("it has a user name or password in it"),
            ),
            (
                "https://example.com:8080/",
                Some("a port other than 80 or 443"),
            ),
            ("http://127.0.0.1/", Some("not a public address")),
            ("http://0x7f.1/", Some("not a public address")),
            ("http://10.0.0.1/", Some("not a public address")),
            (
                "http://169.254.169.254/latest",
                Some("not a public address"),
            ),
            ("http://[::1]/", Some("not a public address")),
            ("http://[::ffff:192.168.0.1]/", Some("not a public address")),
            ("http://localhost/", Some("not a public address")),
            ("http://api.localhost./", Some("not a public address")),
        ] {
            assert_eq!(refusal(&url(link), false), expected, "{link}");
        }
        assert_eq!(refusal(&url("http://127.0.0.1:8080/"), true), None);
    }

    /// 名前を引いた後のアドレスが公開でなければ、つながない
    #[tokio::test]
    async fn test_resolver_refuses_private_addresses() {
        use reqwest::dns::Resolve;
        let error = PublicOnlyResolver
            .resolve("localhost".parse().unwrap())
            .await
            .err()
            .expect("localhost should be refused");
        assert!(
            error
                .to_string()
                .contains("does not resolve to a public address"),
            "{error}"
        );
        // 本当のクライアントでも、送る前に止まる
        let (base, count) = spawn_silent_server().await;
        let port = url(&base).port().unwrap();
        let client = external_link_client(false).unwrap();
        let status = check_link(
            &client,
            &format!("http://localhost:{port}/"),
            Duration::ZERO,
        )
        .await;
        assert!(matches!(status, LinkStatus::Failed(_)), "{status:?}");
        assert_eq!(request_count(&count), 0);
    }

    #[test]
    fn test_target_from_args() {
        let args = |value: serde_json::Value| -> HashMap<String, serde_json::Value> {
            serde_json::from_value(value).unwrap()
        };
        assert!(matches!(
            ExternalLinksTarget::from_args(&args(serde_json::json!({}))).unwrap(),
            ExternalLinksTarget::Posts {
                offset: 0,
                count: 20,
                ..
            }
        ));
        assert!(matches!(
            ExternalLinksTarget::from_args(&args(serde_json::json!({"post_id": 5, "post_type": "page"}))).unwrap(),
            ExternalLinksTarget::Post { post_id: 5, ref post_type, link_offset: 0 } if post_type == "page"
        ));
        assert!(matches!(
            ExternalLinksTarget::from_args(&args(
                serde_json::json!({"offset": 3, "link_offset": 40})
            ))
            .unwrap(),
            ExternalLinksTarget::Posts {
                offset: 3,
                link_offset: 40,
                ..
            }
        ));
        for (value, message) in [
            (
                serde_json::json!({"post_id": 0}),
                "post_id must be a positive integer",
            ),
            (
                serde_json::json!({"post_id": 1, "offset": 3}),
                "offset is used only without post_id",
            ),
            (serde_json::json!({"count": 0}), "count must be 1 to 100"),
            (serde_json::json!({"count": 101}), "count must be 1 to 100"),
            (
                serde_json::json!({"offset": -1}),
                "offset must be a non-negative integer",
            ),
            (serde_json::json!({"post_type": 3}), "post_type must be"),
        ] {
            let error = ExternalLinksTarget::from_args(&args(value.clone()))
                .err()
                .unwrap_or_else(|| panic!("{value} should be refused"))
                .to_string();
            assert!(error.contains(message), "{value}: {error}");
        }
    }

    #[test]
    fn test_post_links_separates_links() {
        let site = url("https://blog.example/");
        let html = r#"<p><a href="https://other.example/a#x">a</a> <a href="https://other.example/a">again</a>
            <a href="/about/">about</a> <a href="https://www.blog.example/b">b</a>
            <a href="http://127.0.0.1/admin">local</a> <a href="https://other.example:8443/">port</a>
            <a href="https://user:pw@other.example/c">credentials</a></p>"#;
        let links = post_links(
            1,
            "T".to_string(),
            html,
            Some("https://blog.example/post/"),
            Some(&site),
            false,
        );
        assert_eq!(links.urls, vec!["https://other.example/a".to_string()]);
        assert_eq!(links.internal, 2);
        assert_eq!(
            links.refused,
            vec![
                ("http://127.0.0.1/admin".to_string(), "not a public address"),
                (
                    "https://other.example:8443/".to_string(),
                    "a port other than 80 or 443"
                ),
                // 利用者名・パスワードは、除いてから書く
                (
                    "https://other.example/c".to_string(),
                    "it has a user name or password in it"
                ),
            ]
        );
    }

    /// 確かめ終えていない最初の記事と、その中で前から確かめ終えた数
    #[test]
    fn test_resume_point() {
        let post = |urls: &[&str]| PostLinks {
            id: 1,
            title: String::new(),
            urls: urls.iter().map(|u| u.to_string()).collect(),
            refused: Vec::new(),
            internal: 0,
            unreadable: None,
        };
        let statuses: HashMap<String, LinkStatus> = [
            ("a", LinkStatus::Broken { status: 404 }),
            ("b", LinkStatus::Failed("timed out".to_string())),
            ("c", LinkStatus::NotChecked("time limit reached")),
            ("d", LinkStatus::Broken { status: 410 }),
        ]
        .into_iter()
        .map(|(u, s)| (u.to_string(), s))
        .collect();
        // すべて確かめた
        assert_eq!(resume_point(&[post(&["a", "b"])], &statuses, 0), None);
        // 1つ目の記事の途中。前の呼び出しで飛ばした分も数える
        assert_eq!(
            resume_point(&[post(&["a", "c", "d"])], &statuses, 5),
            Some((0, 6))
        );
        // 2つ目の記事の途中（`d`は確かめたが、`c`の後なので数えない）
        assert_eq!(
            resume_point(&[post(&["a"]), post(&["b", "c", "d"])], &statuses, 5),
            Some((1, 1))
        );
    }

    /// 期限を過ぎるなら、同じホストへの間を待たずに、残りを確かめていない
    /// とする
    #[tokio::test]
    async fn test_check_external_urls_does_not_wait_past_the_limit() {
        let links = spawn_routing_server(vec![("/", "200 OK", "fine".to_string())]).await;
        let urls: Vec<String> = (0..5).map(|i| format!("{links}/{i}")).collect();
        let client = external_link_client(true).unwrap();
        let started = std::time::Instant::now();
        let statuses = check_external_urls(&client, &urls, Duration::from_millis(500)).await;
        assert!(
            started.elapsed() < SAME_HOST_INTERVAL,
            "{:?}",
            started.elapsed()
        );
        assert!(
            matches!(statuses[&urls[0]], LinkStatus::Ok { .. }),
            "{statuses:?}"
        );
        for url in &urls[1..] {
            assert!(
                matches!(statuses[url], LinkStatus::NotChecked("time limit reached")),
                "{statuses:?}"
            );
        }
    }

    /// `link_offset`で、1つ目の記事の確かめた分を飛ばす
    #[tokio::test]
    async fn test_check_external_links_skips_checked_links() {
        let links = spawn_routing_server(vec![("/ok", "200 OK", "fine".to_string())]).await;
        let posts = serde_json::json!([{
            "id": 9,
            "link": "https://blog.example/9/",
            "title": {"rendered": "Nine"},
            "content": {
                "rendered": format!(r#"<a href="{links}/ok">ok</a> <a href="{links}/gone">gone</a>"#),
                "protected": false
            }
        }]);
        let (base, _) =
            spawn_routing_capturing_server(vec![("/wp-json/wp/v2/posts?", posts.to_string())])
                .await;
        let handler = handler_for_local_server(base);
        let target = ExternalLinksTarget::Posts {
            post_type: "post".to_string(),
            offset: 0,
            count: 20,
            link_offset: 1,
        };
        let text = handler
            .check_external_links_text(&target, true)
            .await
            .unwrap();
        assert!(text.contains("1 links checked"), "{text}");
        assert!(
            text.contains("In post 9, the first 1 links to other sites were skipped"),
            "{text}"
        );
        assert!(
            text.contains(&format!("- broken (404): {links}/gone")),
            "{text}"
        );
        assert!(text.contains("All published items were checked."), "{text}");
    }

    #[test]
    fn test_select_posts_stops_at_the_link_limit() {
        let post = |id: u64, urls: &[&str]| PostLinks {
            id,
            title: String::new(),
            urls: urls.iter().map(|u| u.to_string()).collect(),
            refused: Vec::new(),
            internal: 0,
            unreadable: None,
        };
        // 同じURLは1回と数える。3つ目で上限を超えるので、2つまで
        let posts = [
            post(1, &["a", "b"]),
            post(2, &["b", "c"]),
            post(3, &["d", "e"]),
        ];
        let (selected, urls, over) = select_posts(&posts, 4);
        assert_eq!(selected, 2);
        assert_eq!(urls, ["a", "b", "c"]);
        assert!(over.is_empty());
        // 1つ目だけで超えるなら、その始めの分だけ
        let posts = [post(1, &["a", "b", "c"]), post(2, &["d"])];
        let (selected, urls, over) = select_posts(&posts, 2);
        assert_eq!(selected, 1);
        assert_eq!(urls, ["a", "b"]);
        assert_eq!(over, ["c"]);
    }

    /// 要求の期限が近ければ、リンクを確かめずに、同じ`offset`から続けるよう
    /// 言う（#916）
    #[tokio::test]
    async fn test_check_external_links_stops_at_the_deadline() {
        let (links, count) = spawn_silent_server().await;
        let posts = serde_json::json!([{
            "id": 4,
            "link": "https://blog.example/4/",
            "title": {"rendered": "Four"},
            "content": {"rendered": format!(r#"<a href="{links}/a">a</a>"#), "protected": false}
        }]);
        let (base, _) =
            spawn_routing_capturing_server(vec![("/wp-json/wp/v2/posts?", posts.to_string())])
                .await;
        let target = ExternalLinksTarget::Posts {
            post_type: "post".to_string(),
            offset: 7,
            count: 20,
            link_offset: 0,
        };
        let handler = handler_for_local_server(base);
        let text = crate::mcp::with_call_deadline(
            Duration::ZERO,
            handler.check_external_links_text(&target, true),
        )
        .await
        .unwrap();
        assert!(
            text.contains(&format!("- not checked (time limit reached): {links}/a")),
            "{text}"
        );
        assert!(
            text.contains(
                "To go on, call check_external_links again with offset 7 and post_type post"
            ),
            "{text}"
        );
        assert_eq!(request_count(&count), 0);
    }

    /// 記事のリンクを確かめ、切れたもの・転送されるものを記事ごとに書く。
    /// 同じホストへは間を空ける
    #[tokio::test]
    async fn test_check_external_links_reports_each_post() {
        let links = spawn_routing_server(vec![("/ok", "200 OK", "fine".to_string())]).await;
        let page = |id: u64, body: String| {
            serde_json::json!({
                "id": id,
                "link": format!("https://blog.example/{id}/"),
                "title": {"rendered": format!("Post &#8220;{id}&#8221;")},
                "content": {"rendered": body, "protected": false}
            })
        };
        let posts = serde_json::json!([
            page(
                1,
                format!(r#"<a href="{links}/ok">ok</a> <a href="{links}/missing">gone</a>"#)
            ),
            page(2, format!(r#"<a href="{links}/ok">ok</a>"#)),
        ]);
        let (base, captured) =
            spawn_routing_capturing_server(vec![("/wp-json/wp/v2/posts?", posts.to_string())])
                .await;
        let handler = handler_for_local_server(base);
        let target = ExternalLinksTarget::Posts {
            post_type: "post".to_string(),
            offset: 0,
            count: 20,
            link_offset: 0,
        };
        let started = std::time::Instant::now();
        let text = handler
            .check_external_links_text(&target, true)
            .await
            .unwrap();
        assert!(
            started.elapsed() >= SAME_HOST_INTERVAL,
            "{:?}\n{text}",
            started.elapsed()
        );
        assert!(text.contains("2 links checked"), "{text}");
        assert!(text.contains("Broken: 1. Redirected: 0."), "{text}");
        assert!(
            text.contains(&format!(
                "Post 1 (Post \u{201c}1\u{201d}):\n- broken (404): {links}/missing"
            )),
            "{text}"
        );
        assert!(text.contains("No problems found in: IDs 2"), "{text}");
        assert!(text.contains("All published items were checked."), "{text}");
        let requests = captured.lock().await;
        assert!(
            requests[0]
                .0
                .contains("status=publish&orderby=id&order=asc&per_page=20&offset=0"),
            "{requests:?}"
        );
    }
}
