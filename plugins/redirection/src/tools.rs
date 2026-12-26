//! The tools: list the redirects of the WordPress plugin Redirection and their
//! groups, add a redirect, and change or turn off a redirect (#789).
//!
//! Each request goes to mcp-rs through [`Relay`], to the site's REST API under
//! `/wp-json/redirection/v1`. The plugin does not delete redirects: a redirect
//! that is no longer wanted can be turned off (`enabled: false`), and deleted
//! in Redirection's admin screen.

use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

/// The environment variable in which mcp-rs passes the names of the sites
/// this plugin may use (`wordpress_sites` of the plugin), separated by commas
pub const SITES_ENV_VAR: &str = "MCP_RS_WORDPRESS_SITES";

/// Redirection's REST API
const NAMESPACE: &str = "/wp-json/redirection/v1";
/// The HTTP codes a redirect to a URL may have
const CODES: &[u64] = &[301, 302, 307, 308];
/// Redirection's limits for one page of a list
const MAX_PER_PAGE: u64 = 200;
const MIN_PER_PAGE: u64 = 5;
const DEFAULT_PER_PAGE: u64 = 25;
/// The most pages of 200 read for one check (of the groups, or of the
/// redirects whose source contains a URL)
const MAX_CHECK_PAGES: u64 = 5;
/// After this long, a tool sends no new request (the call has to end within
/// the plugin's `call_timeout_seconds`)
pub const BUDGET: Duration = Duration::from_secs(40);
/// The longest source or target URL accepted
const MAX_URL_CHARS: usize = 2000;
/// Redirection keeps at most 500 bytes of a title (it cuts the rest, even in
/// the middle of a character)
const MAX_TITLE_BYTES: usize = 500;
/// The longest search text
const MAX_SEARCH_CHARS: usize = 200;
/// Longest text from the site passed on to the client
const MAX_MESSAGE_CHARS: usize = 300;

/// Sends one request to mcp-rs (`mcp-rs/wordpress/request`) and returns its
/// answer (`{"status": ..., "headers": ..., "body": ...}`), or why it failed.
pub trait Relay {
    fn request(&mut self, params: Value) -> Result<Value, RelayError>;
}

/// Why a request through mcp-rs failed
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayError {
    pub message: String,
    /// The status the site answered, when mcp-rs got one but could not read
    /// the rest of the answer (`data.status` of the error): the request was
    /// carried out
    pub status: Option<u64>,
}

impl From<String> for RelayError {
    fn from(message: String) -> Self {
        Self {
            message,
            status: None,
        }
    }
}

/// The plugin's settings, from its environment
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub sites: Vec<String>,
}

impl Settings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            sites: get(SITES_ENV_VAR)
                .map(|sites| split_sites(&sites))
                .unwrap_or_default(),
        }
    }
}

fn split_sites(sites: &str) -> Vec<String> {
    sites
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// The names of the sites, as mcp-rs sends them in `initialize`
/// (`capabilities.experimental["mcp-rs/wordpress"].sites`)
pub fn sites_from_initialize(params: &Value) -> Option<Vec<String>> {
    let sites = params
        .get("capabilities")?
        .get("experimental")?
        .get("mcp-rs/wordpress")?
        .get("sites")?
        .as_array()?;
    Some(
        sites
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
    )
}

/// Why a tool call failed
#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    /// No tool with this name (a JSON-RPC error)
    Unknown(String),
    /// The tool ran and failed (a result with `isError`)
    Failed(String),
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// The tools, as `tools/list` returns them
pub fn definitions(settings: &Settings) -> Vec<Value> {
    let mut site = json!({
        "type": "string",
        "description": "The WordPress site (one of the plugin's wordpress_sites; can be left out when there is only one)"
    });
    if !settings.sites.is_empty() {
        site["enum"] = json!(settings.sites);
    }
    let source = json!({
        "type": "string",
        "maxLength": MAX_URL_CHARS,
        "description": "The URL to redirect from: a path on the site, starting with /, such as /2024/05/old-slug/ (the article's old URL without the domain)"
    });
    let target = json!({
        "type": "string",
        "maxLength": MAX_URL_CHARS,
        "description": "Where to send visitors: a path on the site starting with / (such as /2024/05/new-slug/), or a full URL starting with https:// or http://"
    });
    let code = json!({
        "type": "integer",
        "enum": CODES,
        "description": "The HTTP code: 301 (moved for good, the default; search engines move the page's ranking to the target), 302 or 307 (for now), 308 (for good, keeping the method)"
    });
    let title = json!({
        "type": "string",
        "maxLength": MAX_TITLE_BYTES,
        "description": "A note shown in Redirection's list, such as why the redirect was made (optional; at most 500 bytes in UTF-8, so about 160 Japanese characters)"
    });
    vec![
        json!({
            "name": "get_redirects",
            "title": "List the redirects",
            "description": "List the redirects of the Redirection plugin, one page at a time, with the total. Each redirect has its ID, source, target, HTTP code, whether it is enabled, hits and last access. Use search to find the redirects of a URL (for example, before create_redirect, or to check an article's old URL). Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "search": {
                        "type": "string",
                        "maxLength": MAX_SEARCH_CHARS,
                        "description": "Only the redirects whose source contains this text (optional)"
                    },
                    "target": {
                        "type": "string",
                        "maxLength": MAX_SEARCH_CHARS,
                        "description": "Only the redirects whose target contains this text (optional)"
                    },
                    "group_id": { "type": "integer", "minimum": 1, "description": "Only the redirects of this group (see get_redirect_groups; optional)" },
                    "enabled": { "type": "boolean", "description": "Only enabled (true) or turned-off (false) redirects (optional)" },
                    "page": { "type": "integer", "minimum": 1, "description": "The page, from 1 (default 1)" },
                    "per_page": { "type": "integer", "minimum": MIN_PER_PAGE, "maximum": MAX_PER_PAGE, "description": format!("Redirects on a page (default {DEFAULT_PER_PAGE})") },
                    "site": site
                },
                "required": []
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "get_redirect_groups",
            "title": "List the redirect groups",
            "description": "List the groups of the Redirection plugin (Redirection keeps each redirect in a group), with their IDs, names, whether they are enabled, and how many redirects they have: all of them, up to 1000 (by ID; see the rest in Redirection's admin screen). create_redirect puts a redirect in a group. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": { "site": site },
                "required": []
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "create_redirect",
            "title": "Add a redirect",
            "description": "Add a redirect to the Redirection plugin, from a path on the site to another path or URL. Use it after changing an article's slug (update_post with slug), so that the old URL sends visitors and search engines to the new one with a 301. Refuses a source that already has a redirect (change that one with update_redirect instead), a redirect to itself, and one that would send visitors back and forth with another redirect. The redirect works at once on the site.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "source": source,
                    "target": target,
                    "code": code,
                    "group_id": { "type": "integer", "minimum": 1, "description": "The group to put it in (see get_redirect_groups). Default: the first enabled group of WordPress redirects (usually 'Redirections')" },
                    "title": title,
                    "site": site
                },
                "required": ["source", "target"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "update_redirect",
            "title": "Change or turn off a redirect",
            "description": "Change a redirect of the Redirection plugin (redirect_id, from get_redirects): its target, HTTP code or title (an empty title removes it), or turn it off (enabled: false) or on again. Only redirects to a URL can be changed, and the target only of redirects matched by URL alone (not, for example, by login status); the source cannot be changed (add a new redirect and turn this one off instead). The change works at once on the site. To delete a redirect, use Redirection's admin screen.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "redirect_id": { "type": "integer", "minimum": 1, "description": "The redirect's ID (from get_redirects)" },
                    "target": target,
                    "code": code,
                    "title": title,
                    "enabled": { "type": "boolean", "description": "false turns the redirect off (the source then shows the page at that URL, or not found), true turns it on" },
                    "site": site
                },
                "required": ["redirect_id"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

/// Run the tool `name`. Returns the result to show to the client.
pub fn call(name: &str, args: &Value, relay: &mut dyn Relay) -> Result<Value, ToolError> {
    call_within(name, args, relay, BUDGET)
}

/// [`call`], sending no new request after `budget`
fn call_within(
    name: &str,
    args: &Value,
    relay: &mut dyn Relay,
    budget: Duration,
) -> Result<Value, ToolError> {
    let empty = Map::new();
    let args = match args {
        Value::Object(args) => args,
        Value::Null => &empty,
        _ => return Err(ToolError::Failed("arguments must be an object".to_string())),
    };
    let mut tool = Tool {
        args,
        relay,
        started: Instant::now(),
        budget,
        sent: 0,
        site_host: None,
        unchecked: false,
        written: false,
    };
    match name {
        "get_redirects" => tool.get_redirects(),
        "get_redirect_groups" => tool.get_redirect_groups(),
        "create_redirect" => tool.create_redirect(),
        "update_redirect" => tool.update_redirect(),
        _ => Err(ToolError::Unknown(
            "unknown tool (use get_redirects, get_redirect_groups, create_redirect or update_redirect)".to_string(),
        )),
    }
}

struct Tool<'a> {
    args: &'a Map<String, Value>,
    relay: &'a mut dyn Relay,
    started: Instant,
    budget: Duration,
    /// Requests sent so far
    sent: u32,
    /// The host of the site (`example.com`), once read; `Some(None)` when it
    /// could not be read
    site_host: Option<Option<String>>,
    /// A full-URL target could not be checked against the site's address
    unchecked: bool,
    /// The change has been sent to the site
    written: bool,
}

impl Tool<'_> {
    /// Refuse arguments the tool does not take (a misspelled argument would
    /// otherwise be ignored silently)
    fn only(&self, allowed: &[&str]) -> Result<(), ToolError> {
        if let Some(key) = self
            .args
            .keys()
            .find(|key| !allowed.contains(&key.as_str()))
        {
            return Err(ToolError::Failed(format!(
                "unknown argument '{}' (this tool takes: {})",
                truncate(key, 64),
                allowed.join(", ")
            )));
        }
        Ok(())
    }

    fn string(&self, key: &str) -> Result<Option<&str>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value)),
            Some(_) => Err(ToolError::Failed(format!("{key} must be a string"))),
        }
    }

    /// A string that may not be empty, if given, of at most `max` characters
    fn text(&self, key: &str, max: usize) -> Result<Option<String>, ToolError> {
        let Some(text) = self.string(key)?.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        if text.chars().count() > max {
            return Err(ToolError::Failed(format!(
                "{key} must be at most {max} characters"
            )));
        }
        Ok(Some(text.to_string()))
    }

    /// The title, if given: `Some("")` when it is given empty (to remove it)
    fn title(&self) -> Result<Option<String>, ToolError> {
        let Some(title) = self.string("title")?.map(str::trim) else {
            return Ok(None);
        };
        if title.len() > MAX_TITLE_BYTES {
            return Err(ToolError::Failed(format!(
                "title must be at most {MAX_TITLE_BYTES} bytes in UTF-8 (about 160 Japanese characters); Redirection would cut the rest"
            )));
        }
        Ok(Some(title.to_string()))
    }

    fn integer(&self, key: &str, min: u64, max: u64) -> Result<Option<u64>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => match value.as_u64() {
                Some(n) if (min..=max).contains(&n) => Ok(Some(n)),
                _ => Err(ToolError::Failed(format!(
                    "{key} must be an integer from {min} to {max}"
                ))),
            },
        }
    }

    fn boolean(&self, key: &str) -> Result<Option<bool>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(ToolError::Failed(format!("{key} must be true or false"))),
        }
    }

    fn code(&self) -> Result<Option<u64>, ToolError> {
        match self.args.get("code") {
            None | Some(Value::Null) => Ok(None),
            Some(value) => match value.as_u64() {
                Some(code) if CODES.contains(&code) => Ok(Some(code)),
                _ => Err(ToolError::Failed(
                    "code must be 301, 302, 307 or 308".to_string(),
                )),
            },
        }
    }

    /// Send a request through mcp-rs to `NAMESPACE` + `route`, and return the
    /// body of the answer. A status of 400 or more is an error.
    fn send(
        &mut self,
        method: &str,
        route: &str,
        query: Option<Value>,
        body: Option<Value>,
    ) -> Result<Value, ToolError> {
        self.send_to(method, &format!("{NAMESPACE}{route}"), query, body)
    }

    /// [`Tool::send`] to any path under `/wp-json/`
    fn send_to(
        &mut self,
        method: &str,
        path: &str,
        query: Option<Value>,
        body: Option<Value>,
    ) -> Result<Value, ToolError> {
        // 呼び出しの期限（call_timeout_seconds）の前に終えるため、時間が
        // かかったら新しい要求を送らない
        if self.sent > 0 && self.started.elapsed() >= self.budget {
            return Err(ToolError::Failed(format!(
                "The tool stopped after {} seconds without sending its next request to the site (it has to end before mcp-rs's time limit for the call)",
                self.budget.as_secs()
            )));
        }
        self.sent += 1;
        let mut params = json!({ "method": method, "path": path });
        if let Some(site) = self.text("site", 200)? {
            params["site"] = json!(site);
        }
        if let Some(query) = query {
            params["query"] = query;
        }
        if let Some(body) = body {
            params["body"] = body;
        }
        let changes = method != "GET";
        let check = "check with get_redirects before trying again, so that it is not done twice";
        let reply = self.relay.request(params).map_err(|e| {
            ToolError::Failed(match e.status {
                // サイトは答えたが、その本文を読めなかった。実行されたかは状態による
                Some(status) => format!(
                    "The site answered {status}, but mcp-rs could not read the rest of the answer: {}. {}",
                    truncate(&e.message, MAX_MESSAGE_CHARS),
                    match status {
                        200..=299 if changes => format!("It was done: {check}."),
                        _ if changes => format!("It may have been done: {check}."),
                        _ => "Try again.".to_string(),
                    }
                ),
                None if changes => format!(
                    "The request did not go through: {}. If it reached the site, it may have been done: {check}.",
                    truncate(&e.message, MAX_MESSAGE_CHARS)
                ),
                None => format!(
                    "The request did not go through: {}",
                    truncate(&e.message, MAX_MESSAGE_CHARS)
                ),
            })
        })?;
        let status = reply.get("status").and_then(Value::as_u64).unwrap_or(0);
        let body = reply.get("body").cloned().unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            return Ok(body);
        }
        let message = site_message(&body);
        let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
        let hint = match status {
            404 if code == "rest_no_route" => " Redirection may not be active on the site, or its REST API may be turned off: check the site's plugins and Redirection's options.".to_string(),
            401 | 403 => " The WordPress user of the site in mcp-rs may not be allowed to manage Redirection (usually an administrator is needed).".to_string(),
            500..=599 if changes => format!(" It may have been done: {check}."),
            _ => String::new(),
        };
        Err(ToolError::Failed(format!(
            "The site answered {status}{}.{hint}",
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        )))
    }

    /// All the items of a list of Redirection, page by page (at most
    /// `MAX_CHECK_PAGES` pages), and whether they are all of them. They are
    /// not when the total changed between the pages (a redirect added or
    /// deleted meanwhile may have moved one to a page already read).
    fn all_pages(&mut self, route: &str, query: Value) -> Result<(Vec<Value>, bool), ToolError> {
        let mut all = Vec::new();
        let mut first_total = None;
        for page in 0..MAX_CHECK_PAGES {
            let mut query = query.clone();
            query["page"] = json!(page);
            query["per_page"] = json!(MAX_PER_PAGE);
            let body = self.send("GET", route, Some(query), None)?;
            let items = items(&body)?;
            let count = items.len() as u64;
            all.extend(items.iter().cloned());
            let total = body.get("total").and_then(Value::as_u64);
            if page == 0 {
                first_total = total;
            } else if total != first_total {
                return Ok((all, false));
            }
            let done = match total {
                Some(total) => all.len() as u64 >= total,
                None => count < MAX_PER_PAGE,
            };
            if done || count == 0 {
                return Ok((all, true));
            }
        }
        Ok((all, false))
    }

    fn get_redirects(&mut self) -> Result<Value, ToolError> {
        self.only(&[
            "search", "target", "group_id", "enabled", "page", "per_page", "site",
        ])?;
        let page = self.integer("page", 1, 100_000)?.unwrap_or(1);
        let per_page = self
            .integer("per_page", MIN_PER_PAGE, MAX_PER_PAGE)?
            .unwrap_or(DEFAULT_PER_PAGE);
        // Redirectionのページは0から数える
        let mut query = json!({ "page": page - 1, "per_page": per_page });
        if let Some(search) = self.text("search", MAX_SEARCH_CHARS)? {
            // Redirectionは元のURLを%を戻して保つ。%の形のまま探すと
            // WordPressが%xxを取り除き、見つからない
            query["filterBy[url]"] = json!(decode_percent(&search).unwrap_or(search));
        }
        if let Some(target) = self.text("target", MAX_SEARCH_CHARS)? {
            query["filterBy[target]"] = json!(target);
        }
        if let Some(group) = self.integer("group_id", 1, u32::MAX as u64)? {
            query["filterBy[group]"] = json!(group);
        }
        if let Some(enabled) = self.boolean("enabled")? {
            query["filterBy[status]"] = json!(if enabled { "enabled" } else { "disabled" });
        }
        let body = self.send("GET", "/redirect", Some(query), None)?;
        let items = items(&body)?;
        Ok(json!({
            "total": body.get("total").cloned().unwrap_or(Value::Null),
            "page": page,
            "per_page": per_page,
            "redirects": items.iter().map(redirect).collect::<Vec<_>>()
        }))
    }

    fn get_redirect_groups(&mut self) -> Result<Value, ToolError> {
        self.only(&["site"])?;
        let (groups, complete) = self.groups()?;
        let mut result = json!({ "groups": groups.iter().map(group).collect::<Vec<_>>() });
        if !complete {
            result["note"] = json!(format!(
                "Only {} groups (by ID) are listed: there are more, or the list changed while it was read. See all of them in Redirection's admin screen",
                groups.len()
            ));
        }
        Ok(result)
    }

    /// The groups, by ID
    fn groups(&mut self) -> Result<(Vec<Value>, bool), ToolError> {
        self.all_pages("/group", json!({ "orderby": "id", "direction": "asc" }))
    }

    /// All the redirects whose source may be `url` (ignoring a `/` at the
    /// end) and is not a regular expression. Fails when they cannot all be
    /// read.
    fn redirects_of(&mut self, url: &str) -> Result<Vec<Value>, ToolError> {
        // Redirectionは含む文字で探すので、/ を除いて探せば /old も /old/ も入る
        let key = url.trim_end_matches('/');
        let key = if key.is_empty() { url } else { key };
        let (items, complete) = self.all_pages(
            "/redirect",
            json!({ "filterBy[url]": key, "filterBy[url-match]": "plain" }),
        )?;
        if !complete {
            return Err(ToolError::Failed(format!(
                "The plugin could not read all the redirects whose source contains {} (there are more than {}, or the list changed while it was read){}",
                truncate(key, MAX_MESSAGE_CHARS),
                MAX_CHECK_PAGES * MAX_PER_PAGE,
                if self.written {
                    ""
                } else {
                    ". Nothing was changed: try again, or use Redirection's admin screen"
                }
            )));
        }
        Ok(items)
    }

    /// The redirect with this ID
    fn redirect_by_id(&mut self, id: u64) -> Result<Value, ToolError> {
        let body = self.send(
            "GET",
            "/redirect",
            // Redirectionは5件より少ないページを受け付けない
            Some(json!({ "page": 0, "per_page": MIN_PER_PAGE, "filterBy[id]": id })),
            None,
        )?;
        items(&body)?
            .iter()
            .find(|item| item.get("id").and_then(Value::as_u64) == Some(id))
            .cloned()
            .ok_or_else(|| {
                ToolError::Failed(format!(
                    "There is no redirect {id}: check the ID with get_redirects"
                ))
            })
    }

    /// The host of the site (`example.com`), from WordPress's settings, or
    /// `None` when it cannot be read
    fn site_host(&mut self) -> Option<String> {
        if let Some(host) = &self.site_host {
            return host.clone();
        }
        let host = self
            .send_to("GET", "/wp-json/wp/v2/settings", None, None)
            .ok()
            .and_then(|body| body.get("url").and_then(Value::as_str).map(str::to_string))
            .and_then(|url| split_full_url(&url).map(|(host, _)| host));
        self.site_host = Some(host.clone());
        host
    }

    /// The path on the site that `url` points to: the path itself, or the
    /// path of a full URL of the site. `None` for another site, and for a full
    /// URL when the site's address cannot be read.
    fn local_path(&mut self, url: &str) -> Option<String> {
        // `#`から後ろは、ブラウザーが送らない（完全なURLと同じく除く。PR #944の
        // レビュー）
        if url.starts_with('/') && !url.starts_with("//") {
            return Some(url.split('#').next().unwrap_or_default().to_string());
        }
        let (host, path) = split_full_url(url)?;
        match self.site_host() {
            Some(site) => (site == host).then_some(path),
            None => {
                self.unchecked = true;
                None
            }
        }
    }

    fn create_redirect(&mut self) -> Result<Value, ToolError> {
        self.only(&["source", "target", "code", "group_id", "title", "site"])?;
        let source = self
            .text("source", MAX_URL_CHARS)?
            .ok_or_else(|| ToolError::Failed("source is required".to_string()))?;
        // Redirectionは元のURLの%を戻して保つので、同じ形で比べて送る
        let source = decode_percent(&source).ok_or_else(|| {
            ToolError::Failed("source has %-encoded bytes that are not UTF-8".to_string())
        })?;
        check_source(&source).map_err(|e| ToolError::Failed(format!("source {e}")))?;
        let target = self
            .text("target", MAX_URL_CHARS)?
            .ok_or_else(|| ToolError::Failed("target is required".to_string()))?;
        check_target(&target).map_err(|e| ToolError::Failed(format!("target {e}")))?;
        let code = self.code()?.unwrap_or(301);
        let title = self.title()?.filter(|t| !t.is_empty());
        let group_id = self.integer("group_id", 1, u32::MAX as u64)?;
        let target_path = self.local_path(&target);
        if target_path
            .as_deref()
            .is_some_and(|path| same_path(&source, path))
        {
            return Err(ToolError::Failed(
                "source and target are the same URL: the redirect would send visitors to itself"
                    .to_string(),
            ));
        }
        let group_id = match group_id {
            Some(id) => id,
            None => default_group(&self.groups()?.0)?,
        };

        // 同じ元のリダイレクトが既にあれば、足さない（どちらが効くか分からず、
        // 人が直すときに迷う）
        let existing = self.redirects_of(&source)?;
        if let Some(item) = existing.iter().find(|item| same_source(item, &source)) {
            return Err(ToolError::Failed(format!(
                "{source} already has a redirect (ID {}, to {}{}). Change it with update_redirect instead",
                item.get("id").cloned().unwrap_or(Value::Null),
                truncate(&target_of(item), MAX_MESSAGE_CHARS),
                if enabled(item) { "" } else { ", turned off" }
            )));
        }
        // 行き先から元へ戻すリダイレクトがあれば、行き来して開けなくなる
        if let Some(path) = &target_path {
            let back = decode_percent(path).unwrap_or_else(|| path.clone());
            for item in self.redirects_of(&back)? {
                if !(same_source(&item, &back) && enabled(&item)) {
                    continue;
                }
                let to = target_of(&item);
                if self
                    .local_path(&to)
                    .is_some_and(|to| same_path(&to, &source))
                {
                    return Err(ToolError::Failed(format!(
                        "Redirect {} already sends {target} to {source}: with this one, visitors would be sent back and forth. Turn that one off with update_redirect first, if the article moved back",
                        item.get("id").cloned().unwrap_or(Value::Null)
                    )));
                }
            }
        }

        let mut body = json!({
            "url": source,
            "match_type": "url",
            "action_type": "url",
            "action_code": code,
            "action_data": { "url": target },
            "group_id": group_id,
            "regex": false,
            "status": "enabled"
        });
        if let Some(title) = title {
            body["title"] = json!(title);
        }
        self.send("POST", "/redirect", None, Some(body))?;
        self.written = true;

        // 足したリダイレクトを読み直して返す（Redirectionの答えは一覧の形で、
        // 足したものが入るとは限らない）。足す前に同じ元は無かったので、
        // 見つかるのは足したものだけのはず
        let found: Vec<Value> = self
            .redirects_of(&source)
            .map_err(|e| after_write("The redirect was added", e))?
            .into_iter()
            .filter(|item| same_source(item, &source))
            .collect();
        let mut result = match found.as_slice() {
            [item] => json!({ "created": redirect(item) }),
            [] => json!({
                "created": null,
                "note": "Redirection answered that it was added, but it was not found in the list: check with get_redirects before adding it again"
            }),
            _ => json!({
                "created": null,
                "note": format!("Redirection answered that it was added, but {} redirects now have this source (another may have been added at the same time): check with get_redirects", found.len())
            }),
        };
        self.note_unchecked(&mut result);
        Ok(result)
    }

    fn update_redirect(&mut self) -> Result<Value, ToolError> {
        self.only(&["redirect_id", "target", "code", "title", "enabled", "site"])?;
        let id = self
            .integer("redirect_id", 1, u32::MAX as u64)?
            .ok_or_else(|| ToolError::Failed("redirect_id is required".to_string()))?;
        let target = self.text("target", MAX_URL_CHARS)?;
        if let Some(target) = &target {
            check_target(target).map_err(|e| ToolError::Failed(format!("target {e}")))?;
        }
        let code = self.code()?;
        let title = self.title()?;
        let status = self.boolean("enabled")?;
        let fields = target.is_some() || code.is_some() || title.is_some();
        if !fields && status.is_none() {
            return Err(ToolError::Failed(
                "give at least one of target, code, title and enabled".to_string(),
            ));
        }
        let mut item = self.redirect_by_id(id)?;
        if item.get("action_type").and_then(Value::as_str) != Some("url") {
            return Err(ToolError::Failed(format!(
                "Redirect {id} is not a redirect to a URL (its action is {}): change it in Redirection's admin screen",
                item.get("action_type").cloned().unwrap_or(Value::Null)
            )));
        }
        if let Some(target) = &target {
            // ログインの状態などで行き先を分けるものは、行き先が1つではない
            let matching = item.get("match_type").and_then(Value::as_str);
            if matching != Some("url") {
                return Err(ToolError::Failed(format!(
                    "Redirect {id} is matched by {} (not by URL alone), so it can have more than one target: change its target in Redirection's admin screen",
                    item.get("match_type").cloned().unwrap_or(Value::Null)
                )));
            }
            let source = item
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if self
                .local_path(target)
                .is_some_and(|path| same_path(&source, &path))
            {
                return Err(ToolError::Failed(
                    "target is the redirect's own source: it would send visitors to itself"
                        .to_string(),
                ));
            }
        }

        if fields {
            // Redirectionは、送らなかった項目を既定に戻すことがあるので、今の
            // 値に変える分だけを重ねて、全部を送る（有効かどうかは、この方法
            // では保たれず、下で別に変える）
            let mut body = Map::new();
            for key in [
                "url",
                "match_type",
                "match_data",
                "action_type",
                "action_code",
                "action_data",
                "regex",
                "group_id",
                "position",
                "title",
            ] {
                if let Some(value) = item.get(key) {
                    if !value.is_null() {
                        body.insert(key.to_string(), value.clone());
                    }
                }
            }
            if let Some(target) = target {
                let mut data = item
                    .get("action_data")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                data.insert("url".to_string(), json!(target));
                body.insert("action_data".to_string(), Value::Object(data));
            }
            if let Some(code) = code {
                body.insert("action_code".to_string(), json!(code));
            }
            if let Some(title) = title {
                // 空なら、Redirectionは題を消す
                body.insert("title".to_string(), json!(title));
            }
            let answer = self.send(
                "POST",
                &format!("/redirect/{id}"),
                None,
                Some(Value::Object(body)),
            )?;
            // Redirectionは変えた後のリダイレクトを item で返す
            item = match answer.get("item").filter(|item| item.is_object()) {
                Some(updated) => updated.clone(),
                None => self
                    .redirect_by_id(id)
                    .map_err(|e| after_write("The redirect was changed", e))?,
            };
        }
        if let Some(on) = status {
            // 有効かどうかは、Redirectionの一括の操作でしか変えられない
            let action = if on { "enable" } else { "disable" };
            let done = if on { "turned on" } else { "turned off" };
            self.send(
                "POST",
                &format!("/bulk/redirect/{action}"),
                None,
                Some(json!({ "items": [id] })),
            )
            .map_err(|e| match (fields, e) {
                // 一括の操作の結果は、その誤りの文が伝える（届いたか分からない
                // こともある）
                (true, ToolError::Failed(message)) => ToolError::Failed(format!(
                    "The target, code or title was changed. Then the redirect was to be {done}, but that request failed: {message}"
                )),
                (_, e) => e,
            })?;
            item = self
                .redirect_by_id(id)
                .map_err(|e| after_write(&format!("The redirect was {done}"), e))?;
        }
        let mut result = json!({ "updated": redirect(&item) });
        self.note_unchecked(&mut result);
        Ok(result)
    }

    /// Say in the result when a full-URL target could not be checked
    fn note_unchecked(&self, result: &mut Value) {
        if !self.unchecked {
            return;
        }
        let unchecked = "The site's address could not be read (from WordPress's settings), so full-URL targets were not checked for pointing back to the source on this site";
        result["note"] = json!(match result.get("note").and_then(Value::as_str) {
            Some(note) => format!("{note}. {unchecked}"),
            None => unchecked.to_string(),
        });
    }
}

/// The error when the change was made but reading it back failed
fn after_write(done: &str, error: ToolError) -> ToolError {
    let message = match error {
        ToolError::Failed(message) | ToolError::Unknown(message) => message,
    };
    ToolError::Failed(format!(
        "{done}, but reading it back failed: {message}. Check it with get_redirects instead of doing it again"
    ))
}

/// The `items` of one of Redirection's lists
fn items(body: &Value) -> Result<&Vec<Value>, ToolError> {
    body.get("items").and_then(Value::as_array).ok_or_else(|| {
        ToolError::Failed(
            "The site's answer is not a list of Redirection (no items): is the Redirection plugin active on the site?"
                .to_string(),
        )
    })
}

/// A redirect, as the tools return it
fn redirect(item: &Value) -> Value {
    json!({
        "id": item.get("id").cloned().unwrap_or(Value::Null),
        "source": item.get("url").cloned().unwrap_or(Value::Null),
        "target": target_of(item),
        "code": item.get("action_code").cloned().unwrap_or(Value::Null),
        "action": item.get("action_type").cloned().unwrap_or(Value::Null),
        "match": item.get("match_type").cloned().unwrap_or(Value::Null),
        "regex": item.get("regex").cloned().unwrap_or(Value::Null),
        "enabled": enabled(item),
        "group_id": item.get("group_id").cloned().unwrap_or(Value::Null),
        "title": item.get("title").cloned().unwrap_or(Value::Null),
        "hits": item.get("hits").cloned().unwrap_or(Value::Null),
        "last_access": item.get("last_access").cloned().unwrap_or(Value::Null)
    })
}

fn group(item: &Value) -> Value {
    json!({
        "id": item.get("id").cloned().unwrap_or(Value::Null),
        "name": item.get("name").cloned().unwrap_or(Value::Null),
        "enabled": item.get("enabled").cloned().unwrap_or(Value::Null),
        "redirects": item.get("redirects").cloned().unwrap_or(Value::Null),
        "module": item.get("moduleName").cloned().unwrap_or(Value::Null)
    })
}

/// The group a new redirect goes in: the first enabled group of WordPress
/// redirects (module 1; the others are Apache and Nginx)
fn default_group(groups: &[Value]) -> Result<u64, ToolError> {
    groups
        .iter()
        .filter(|g| g.get("enabled").and_then(Value::as_bool) != Some(false))
        .filter(|g| matches!(g.get("module_id").and_then(Value::as_u64), Some(1) | None))
        .filter_map(|g| g.get("id").and_then(Value::as_u64))
        .min()
        .ok_or_else(|| {
            ToolError::Failed(
                "Redirection has no enabled group for WordPress redirects: give group_id (see get_redirect_groups), or add a group in Redirection's admin screen"
                    .to_string(),
            )
        })
}

fn target_of(item: &Value) -> String {
    item.get("action_data")
        .and_then(|data| data.get("url"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Whether the redirect is enabled (Redirection's lists have `enabled`)
fn enabled(item: &Value) -> bool {
    match item.get("enabled").and_then(Value::as_bool) {
        Some(enabled) => enabled,
        None => item.get("status").and_then(Value::as_str) != Some("disabled"),
    }
}

/// Whether the redirect's source is `url` (not a regular expression)
fn same_source(item: &Value, url: &str) -> bool {
    item.get("regex").and_then(Value::as_bool) != Some(true)
        && same_path(
            item.get("url").and_then(Value::as_str).unwrap_or_default(),
            url,
        )
}

/// Whether two URLs are the same path, ignoring case, a `/` at the end and
/// %-encoding (as Redirection matches them by default)
fn same_path(a: &str, b: &str) -> bool {
    let key = |url: &str| {
        decode_percent(url)
            .unwrap_or_else(|| url.to_string())
            .trim_end_matches('/')
            .to_lowercase()
    };
    !a.is_empty() && key(a) == key(b)
}

/// `text` with its %-encoding decoded, or `None` when the decoded bytes are
/// not UTF-8. A `%` not followed by two hex digits is kept.
fn decode_percent(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// The host (lowercase, without the default port) and the path of a full
/// http(s) URL; the path is `/` when there is none
fn split_full_url(url: &str) -> Option<(String, String)> {
    let lower = url.to_ascii_lowercase();
    let (rest, default_port) = if lower.starts_with("https://") {
        (&url[8..], ":443")
    } else if lower.starts_with("http://") {
        (&url[7..], ":80")
    } else {
        return None;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    // その方式の既定のポートだけを省く（https の :80 は別の接続先）
    let host = host.strip_suffix(default_port).unwrap_or(&host).to_string();
    if host.is_empty() {
        return None;
    }
    let path = rest[end..].split('#').next().unwrap_or_default();
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    Some((host, path))
}

fn has_bad_chars(url: &str) -> bool {
    url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A source: a path on the site
fn check_source(url: &str) -> Result<(), String> {
    if url.contains("://") {
        return Err(
            "must be a path on the site starting with /, without the domain (such as /old-slug/)"
                .to_string(),
        );
    }
    if !url.starts_with('/') || url.starts_with("//") {
        return Err("must start with / (such as /old-slug/)".to_string());
    }
    if url == "/" {
        return Err("cannot be the home page (/)".to_string());
    }
    if has_bad_chars(url) {
        return Err("must not contain spaces or control characters".to_string());
    }
    // WordPressは探すときに <...> や %xx を取り除くので、そのままでは
    // 同じ元のリダイレクトを見つけられない
    if url.contains(['<', '>']) {
        return Err("must not contain < or >".to_string());
    }
    if decode_percent(url).as_deref() != Some(url) {
        return Err("must not be %-encoded twice (such as %25E7)".to_string());
    }
    Ok(())
}

/// A target: a path on the site, or an http(s) URL
fn check_target(url: &str) -> Result<(), String> {
    if has_bad_chars(url) {
        return Err("must not contain spaces or control characters".to_string());
    }
    let lower = url.to_lowercase();
    let full = lower.starts_with("https://") || lower.starts_with("http://");
    if !full && (!url.starts_with('/') || url.starts_with("//")) {
        return Err(
            "must be a path on the site starting with / or a URL starting with https:// or http://"
                .to_string(),
        );
    }
    Ok(())
}

/// The message of an error answer of the site (WordPress's `message`)
fn site_message(body: &Value) -> String {
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| {
            body.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
        })
        .unwrap_or_default();
    truncate(message, MAX_MESSAGE_CHARS)
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A relay that answers from a list and keeps the requests
    struct FakeRelay {
        answers: Vec<Result<Value, RelayError>>,
        requests: Vec<Value>,
    }

    impl FakeRelay {
        fn new(answers: Vec<Result<Value, RelayError>>) -> Self {
            Self {
                answers,
                requests: Vec::new(),
            }
        }
    }

    impl Relay for FakeRelay {
        fn request(&mut self, params: Value) -> Result<Value, RelayError> {
            self.requests.push(params);
            if self.answers.is_empty() {
                panic!("no more answers for {:?}", self.requests.last());
            }
            self.answers.remove(0)
        }
    }

    fn ok(body: Value) -> Result<Value, RelayError> {
        Ok(json!({ "status": 200, "headers": {}, "body": body }))
    }

    fn list(items: Vec<Value>) -> Result<Value, RelayError> {
        let total = items.len();
        ok(json!({ "items": items, "total": total }))
    }

    fn item(id: u64, url: &str, target: &str) -> Value {
        json!({
            "id": id, "url": url, "match_type": "url", "match_data": { "source": { "flag_regex": false } },
            "action_type": "url", "action_code": 301, "action_data": { "url": target },
            "regex": false, "group_id": 1, "position": 0, "title": "", "enabled": true,
            "hits": 3, "last_access": "-"
        })
    }

    fn groups() -> Result<Value, RelayError> {
        list(vec![
            json!({ "id": 2, "name": "Modified Posts", "enabled": true, "redirects": 0, "moduleName": "WordPress", "module_id": 1 }),
            json!({ "id": 1, "name": "Redirections", "enabled": true, "redirects": 4, "moduleName": "WordPress", "module_id": 1 }),
            json!({ "id": 3, "name": "Apache", "enabled": true, "redirects": 0, "moduleName": "Apache", "module_id": 2 }),
        ])
    }

    fn run(name: &str, args: Value, relay: &mut FakeRelay) -> Result<Value, ToolError> {
        call(name, &args, relay)
    }

    fn settings(url: &str) -> Result<Value, RelayError> {
        ok(json!({ "title": "Blog", "url": url }))
    }

    /// One page of a longer list
    fn page(items: Vec<Value>, total: usize) -> Result<Value, RelayError> {
        ok(json!({ "items": items, "total": total }))
    }

    fn many(from: u64, count: u64) -> Vec<Value> {
        (from..from + count)
            .map(|id| item(id, &format!("/old/child-{id}/"), "/x/"))
            .collect()
    }

    fn failed(result: Result<Value, ToolError>) -> String {
        match result {
            Err(ToolError::Failed(message)) => message,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn test_definitions() {
        let settings =
            Settings::from_env(|name| (name == SITES_ENV_VAR).then(|| "blog, shop".to_string()));
        assert_eq!(settings.sites, ["blog", "shop"]);
        let tools = definitions(&settings);
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "get_redirects",
                "get_redirect_groups",
                "create_redirect",
                "update_redirect"
            ]
        );
        for tool in &tools {
            assert_eq!(
                tool["inputSchema"]["properties"]["site"]["enum"],
                json!(["blog", "shop"])
            );
            let read_only = tool["annotations"]["readOnlyHint"].as_bool().unwrap();
            assert_eq!(
                read_only,
                tool["name"].as_str().unwrap().starts_with("get_")
            );
        }
    }

    #[test]
    fn test_sites_from_initialize() {
        let params = json!({ "capabilities": { "experimental": { "mcp-rs/wordpress": { "sites": ["blog"] } } } });
        assert_eq!(
            sites_from_initialize(&params),
            Some(vec!["blog".to_string()])
        );
        assert_eq!(sites_from_initialize(&json!({})), None);
    }

    #[test]
    fn test_get_redirects() {
        let mut relay = FakeRelay::new(vec![list(vec![item(5, "/old/", "/new/")])]);
        let result = run(
            "get_redirects",
            json!({ "search": "old", "enabled": true, "page": 2, "per_page": 10, "group_id": 1, "site": "blog" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[0],
            json!({ "method": "GET", "path": "/wp-json/redirection/v1/redirect", "site": "blog",
                    "query": { "page": 1, "per_page": 10, "filterBy[url]": "old",
                               "filterBy[group]": 1, "filterBy[status]": "enabled" } })
        );
        assert_eq!(result["total"], 1);
        assert_eq!(result["redirects"][0]["source"], "/old/");
        assert_eq!(result["redirects"][0]["target"], "/new/");
        assert_eq!(result["redirects"][0]["enabled"], true);

        let message = failed(run("get_redirects", json!({ "serch": "x" }), &mut relay));
        assert!(message.contains("unknown argument 'serch'"), "{message}");
        let message = failed(run("get_redirects", json!({ "per_page": 500 }), &mut relay));
        assert!(message.contains("per_page"), "{message}");
        // Redirectionは5件より少ないページを受け付けない
        let message = failed(run("get_redirects", json!({ "per_page": 1 }), &mut relay));
        assert!(message.contains("from 5"), "{message}");

        // 有効かどうかは enabled から読み、%の形の検索は戻して送る
        let mut off = item(6, "/猫/", "/new/");
        off["enabled"] = json!(false);
        let mut relay = FakeRelay::new(vec![list(vec![off])]);
        let result = run(
            "get_redirects",
            json!({ "search": "/%E7%8C%AB/", "enabled": false }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.requests[0]["query"]["filterBy[url]"], "/猫/");
        assert_eq!(result["redirects"][0]["enabled"], false);
    }

    #[test]
    fn test_errors_of_the_site() {
        let mut relay = FakeRelay::new(vec![
            Ok(
                json!({ "status": 404, "body": { "code": "rest_no_route", "message": "No route was found" } }),
            ),
            Ok(json!({ "status": 403, "body": { "code": "rest_forbidden", "message": "Sorry" } })),
            ok(json!({ "posts": [] })),
        ]);
        let message = failed(run("get_redirect_groups", json!({}), &mut relay));
        assert!(
            message.contains("404") && message.contains("may not be active"),
            "{message}"
        );
        let message = failed(run("get_redirect_groups", json!({}), &mut relay));
        assert!(
            message.contains("403") && message.contains("administrator"),
            "{message}"
        );
        let message = failed(run("get_redirect_groups", json!({}), &mut relay));
        assert!(message.contains("no items"), "{message}");
    }

    #[test]
    fn test_get_redirect_groups() {
        let mut relay = FakeRelay::new(vec![groups()]);
        let result = run("get_redirect_groups", json!({}), &mut relay).unwrap();
        assert_eq!(result["groups"].as_array().unwrap().len(), 3);
        assert_eq!(result["groups"][1]["name"], "Redirections");
        assert_eq!(result["groups"][2]["module"], "Apache");
        assert_eq!(
            relay.requests[0]["query"],
            json!({ "orderby": "id", "direction": "asc", "page": 0, "per_page": 200 })
        );
        assert!(result.get("note").is_none());

        // 200件を超えると、次のページも読む
        let group = |id: u64| json!({ "id": id, "name": format!("g{id}"), "enabled": true, "module_id": 1 });
        let mut relay = FakeRelay::new(vec![
            page((1..=200).map(group).collect(), 201),
            page(vec![group(201)], 201),
        ]);
        let result = run("get_redirect_groups", json!({}), &mut relay).unwrap();
        assert_eq!(result["groups"].as_array().unwrap().len(), 201);
        assert_eq!(relay.requests[1]["query"]["page"], 1);
    }

    #[test]
    fn test_create_redirect() {
        let mut relay = FakeRelay::new(vec![
            groups(),
            // 同じ元は無い（含むだけのものはある）
            list(vec![item(4, "/old-slug-2/", "/x/")]),
            // 行き先から戻すものも無い
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![
                item(4, "/old-slug-2/", "/x/"),
                item(9, "/old-slug/", "/new-slug/"),
            ]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old-slug/", "target": "/new-slug/", "title": "slug changed" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["created"]["id"], 9);
        assert!(result.get("note").is_none());
        assert_eq!(
            relay.requests[1]["query"],
            json!({ "filterBy[url]": "/old-slug", "filterBy[url-match]": "plain", "page": 0, "per_page": 200 })
        );
        assert_eq!(
            relay.requests[3],
            json!({ "method": "POST", "path": "/wp-json/redirection/v1/redirect", "body": {
                "url": "/old-slug/", "match_type": "url", "action_type": "url", "action_code": 301,
                "action_data": { "url": "/new-slug/" }, "group_id": 1, "regex": false,
                "status": "enabled", "title": "slug changed"
            }})
        );
    }

    #[test]
    fn test_create_redirect_refuses() {
        let mut relay = FakeRelay::new(vec![]);
        for (args, expected) in [
            (json!({ "target": "/new/" }), "source is required"),
            (
                json!({ "source": "https://example.com/old/", "target": "/new/" }),
                "without the domain",
            ),
            (
                json!({ "source": "old/", "target": "/new/" }),
                "must start with /",
            ),
            (json!({ "source": "/", "target": "/new/" }), "home page"),
            (
                json!({ "source": "/old/", "target": "new" }),
                "target must be",
            ),
            (
                json!({ "source": "/old/", "target": "javascript:alert(1)" }),
                "target must be",
            ),
            (json!({ "source": "/Old", "target": "/old/" }), "to itself"),
            // `#`から後ろは送られない（PR #944のレビュー）
            (
                json!({ "source": "/old/", "target": "/old/#top" }),
                "to itself",
            ),
            (
                json!({ "source": "/old/", "target": "/new/", "code": 404 }),
                "code must be",
            ),
        ] {
            let message = failed(run("create_redirect", args.clone(), &mut relay));
            assert!(message.contains(expected), "{args} -> {message}");
        }
        assert!(relay.requests.is_empty());

        // 既に同じ元がある
        let mut relay = FakeRelay::new(vec![list(vec![item(4, "/old", "/elsewhere/")])]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(
            message.contains("ID 4") && message.contains("update_redirect"),
            "{message}"
        );

        // 行き先から戻すリダイレクトがある
        let mut relay = FakeRelay::new(vec![list(vec![]), list(vec![item(6, "/new/", "/old/")])]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(message.contains("back and forth"), "{message}");
        assert_eq!(relay.requests.len(), 2);
    }

    #[test]
    fn test_create_redirect_failure_after_sending() {
        let mut relay = FakeRelay::new(vec![
            list(vec![]),
            list(vec![]),
            Err(RelayError {
                message: "could not read the answer".to_string(),
                status: Some(200),
            }),
        ]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(
            message.contains("It was done") && message.contains("get_redirects"),
            "{message}"
        );
    }

    #[test]
    fn test_create_redirect_checks_more() {
        // %の形の元は、戻して探し、戻して送る
        let mut relay = FakeRelay::new(vec![
            list(vec![]),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![item(9, "/猫/", "/neko/")]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/%E7%8C%AB/", "target": "/neko/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["created"]["id"], 9);
        // 末尾の / を除いて探す（/猫 も /猫/ も見つかる）
        assert_eq!(relay.requests[0]["query"]["filterBy[url]"], "/猫");
        assert_eq!(relay.requests[2]["body"]["url"], "/猫/");
        let mut relay = FakeRelay::new(vec![]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/%25E7%258C%25AB/", "target": "/neko/" }),
            &mut relay,
        ));
        assert!(message.contains("twice"), "{message}");

        // 同じ元が2ページ目にあっても見つける
        let mut first = many(100, 200);
        first[0] = item(300, "/old/child/", "/x/");
        let mut relay = FakeRelay::new(vec![
            page(first, 201),
            page(vec![item(7, "/old/", "/elsewhere/")], 201),
        ]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(message.contains("ID 7"), "{message}");
        // 多すぎて調べきれなければ、足さない
        let answers = (0..5).map(|n| page(many(n * 200, 200), 5000)).collect();
        let mut relay = FakeRelay::new(answers);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(
            message.contains("could not read all") && message.contains("Nothing was changed"),
            "{message}"
        );
        assert_eq!(relay.requests.len(), 5);
        // 読む間に総数が変わったら、読みきれたとしない
        let mut relay = FakeRelay::new(vec![page(many(100, 200), 201), page(vec![], 200)]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(message.contains("changed while it was read"), "{message}");
        assert_eq!(relay.requests.len(), 2);

        // 止めてあるリダイレクトは、行き来にならない
        let mut off = item(6, "/new/", "/old/");
        off["enabled"] = json!(false);
        let mut relay = FakeRelay::new(vec![
            list(vec![]),
            list(vec![off]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![item(9, "/old/", "/new/")]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["created"]["id"], 9);
    }

    #[test]
    fn test_create_redirect_full_url_of_the_site() {
        // このサイトの完全なURLは、パスとして調べる
        let mut relay = FakeRelay::new(vec![settings("https://example.com")]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "https://Example.com/old", "group_id": 1 }),
            &mut relay,
        ));
        assert!(message.contains("to itself"), "{message}");
        assert_eq!(relay.requests[0]["path"], "/wp-json/wp/v2/settings");

        let mut relay = FakeRelay::new(vec![
            settings("https://example.com/"),
            list(vec![]),
            list(vec![item(6, "/new/", "https://example.com/old/")]),
        ]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "https://example.com/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(message.contains("back and forth"), "{message}");
        assert_eq!(relay.requests[2]["query"]["filterBy[url]"], "/new");

        // 別のサイトへは、同じパスでも足せる
        let mut relay = FakeRelay::new(vec![
            settings("https://example.com"),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![item(9, "/old/", "https://new.example/old/")]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old/", "target": "https://new.example/old/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["created"]["id"], 9);
        assert!(result.get("note").is_none());

        // サイトのアドレスを読めなければ、そう書き添える
        let mut relay = FakeRelay::new(vec![
            Ok(json!({ "status": 403, "body": { "code": "rest_forbidden" } })),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![item(9, "/old/", "https://example.com/new/")]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old/", "target": "https://example.com/new/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        assert!(
            result["note"].as_str().unwrap().contains("not checked"),
            "{result}"
        );

        // ほかの注記があっても、確かめなかったことを書き添える
        let mut relay = FakeRelay::new(vec![
            Ok(json!({ "status": 403, "body": { "code": "rest_forbidden" } })),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old/", "target": "https://example.com/new/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        let note = result["note"].as_str().unwrap();
        assert!(
            note.contains("not found in the list") && note.contains("not checked"),
            "{note}"
        );
    }

    #[test]
    fn test_create_redirect_after_writing() {
        // 足せたが、読み直せなかった
        let mut relay = FakeRelay::new(vec![
            list(vec![]),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            Ok(json!({ "status": 503, "body": { "message": "busy" } })),
        ]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(
            message.contains("was added, but reading it back failed"),
            "{message}"
        );
        // 足した後に読みきれなくても、「何も変えていない」とは言わない
        let mut relay = FakeRelay::new(vec![
            page(many(100, 200), 200),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            page(many(100, 200), 201),
            page(vec![], 200),
        ]);
        let message = failed(run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        ));
        assert!(
            message.contains("was added, but reading it back failed")
                && !message.contains("Nothing was changed"),
            "{message}"
        );
        // 同じ元が2つになった（同時に足された）
        let mut relay = FakeRelay::new(vec![
            list(vec![]),
            list(vec![]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![item(9, "/old/", "/new/"), item(10, "/old", "/other/")]),
        ]);
        let result = run(
            "create_redirect",
            json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["created"], Value::Null);
        assert!(result["note"].as_str().unwrap().contains("2 redirects"));
    }

    #[test]
    fn test_budget() {
        let mut relay = FakeRelay::new(vec![list(vec![])]);
        let result = call_within(
            "create_redirect",
            &json!({ "source": "/old/", "target": "/new/", "group_id": 1 }),
            &mut relay,
            Duration::ZERO,
        );
        let message = failed(result);
        assert!(message.contains("stopped after 0 seconds"), "{message}");
        assert_eq!(relay.requests.len(), 1);
    }

    #[test]
    fn test_update_redirect() {
        let mut current = item(5, "/old/", "/new/");
        current["title"] = json!("keep me");
        let mut changed = current.clone();
        changed["action_code"] = json!(308);
        let mut off = changed.clone();
        off["enabled"] = json!(false);
        let mut relay = FakeRelay::new(vec![
            list(vec![current.clone()]),
            ok(json!({ "item": changed })),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![off]),
        ]);
        let result = run(
            "update_redirect",
            json!({ "redirect_id": 5, "enabled": false, "code": 308 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["updated"]["enabled"], false);
        assert_eq!(result["updated"]["code"], 308);
        assert_eq!(
            relay.requests[0]["query"],
            json!({ "page": 0, "per_page": 5, "filterBy[id]": 5 })
        );
        let body = &relay.requests[1]["body"];
        assert_eq!(
            relay.requests[1]["path"],
            "/wp-json/redirection/v1/redirect/5"
        );
        assert_eq!(body["action_code"], 308);
        assert!(body.get("status").is_none(), "{body}");
        // 変えない項目も、今の値のまま送る
        assert_eq!(body["title"], "keep me");
        assert_eq!(body["url"], "/old/");
        assert_eq!(body["action_data"], json!({ "url": "/new/" }));
        // 有効かどうかは一括の操作で変える
        assert_eq!(
            relay.requests[2],
            json!({ "method": "POST", "path": "/wp-json/redirection/v1/bulk/redirect/disable",
                    "body": { "items": [5] } })
        );

        // 有効かどうかだけなら、その操作だけ
        let mut relay = FakeRelay::new(vec![
            list(vec![current.clone()]),
            ok(json!({ "items": [], "total": 0 })),
            list(vec![current.clone()]),
        ]);
        run(
            "update_redirect",
            json!({ "redirect_id": 5, "enabled": true }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[1]["path"],
            "/wp-json/redirection/v1/bulk/redirect/enable"
        );
        assert_eq!(relay.requests.len(), 3);

        // 空の題は、題を消す
        let mut relay = FakeRelay::new(vec![
            list(vec![current.clone()]),
            ok(json!({ "item": item(5, "/old/", "/new/") })),
        ]);
        run(
            "update_redirect",
            json!({ "redirect_id": 5, "title": "" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.requests[1]["body"]["title"], "");

        // 変えたが、止める要求が失敗した（届いたかは分からない）
        let mut code_changed = current.clone();
        code_changed["action_code"] = json!(302);
        let mut relay = FakeRelay::new(vec![
            list(vec![current.clone()]),
            ok(json!({ "item": code_changed })),
            Ok(json!({ "status": 500, "body": { "message": "oops" } })),
        ]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "code": 302, "enabled": false }),
            &mut relay,
        ));
        assert!(
            message.contains(
                "was changed. Then the redirect was to be turned off, but that request failed"
            ) && message.contains("may have been done")
                && !message.contains("was not turned off"),
            "{message}"
        );
    }

    #[test]
    fn test_update_redirect_refuses() {
        let mut relay = FakeRelay::new(vec![]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5 }),
            &mut relay,
        ));
        assert!(message.contains("at least one"), "{message}");
        // 題はバイトで数える
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "title": "あ".repeat(200) }),
            &mut relay,
        ));
        assert!(message.contains("500 bytes"), "{message}");
        assert!(relay.requests.is_empty());

        let mut relay = FakeRelay::new(vec![list(vec![])]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "title": "a".repeat(500) }),
            &mut relay,
        ));
        assert!(message.contains("no redirect 5"), "{message}");

        let mut other = item(5, "/old/", "");
        other["action_type"] = json!("error");
        let mut relay = FakeRelay::new(vec![list(vec![other])]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "target": "/x/" }),
            &mut relay,
        ));
        assert!(message.contains("not a redirect to a URL"), "{message}");

        // ログインの状態で行き先を分けるものは、行き先を変えない
        let mut login = item(5, "/old/", "");
        login["match_type"] = json!("login");
        login["action_data"] = json!({ "logged_in": "/a/", "logged_out": "/b/" });
        let mut relay = FakeRelay::new(vec![list(vec![login])]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "target": "/x/" }),
            &mut relay,
        ));
        assert!(message.contains("more than one target"), "{message}");

        let mut relay = FakeRelay::new(vec![list(vec![item(5, "/old/", "/new/")])]);
        let message = failed(run(
            "update_redirect",
            json!({ "redirect_id": 5, "target": "/old" }),
            &mut relay,
        ));
        assert!(message.contains("to itself"), "{message}");
    }

    #[test]
    fn test_split_full_url_and_decode() {
        assert_eq!(
            split_full_url("HTTPS://user@Example.com:443/a?b#c"),
            Some(("example.com".to_string(), "/a?b".to_string()))
        );
        assert_eq!(
            split_full_url("http://example.com"),
            Some(("example.com".to_string(), "/".to_string()))
        );
        // その方式の既定のポートだけを省く
        assert_eq!(
            split_full_url("https://example.com:80/a").unwrap().0,
            "example.com:80"
        );
        assert_eq!(
            split_full_url("http://example.com:80/a").unwrap().0,
            "example.com"
        );
        assert_eq!(split_full_url("/a"), None);
        assert_eq!(
            decode_percent("/%E7%8C%AB/100%"),
            Some("/猫/100%".to_string())
        );
        assert_eq!(decode_percent("/%FF"), None);
        assert!(same_path("/%E7%8C%AB", "/猫/"));
    }

    #[test]
    fn test_default_group() {
        let Ok(groups) = groups() else { unreachable!() };
        let items = groups["body"]["items"].as_array().unwrap().clone();
        assert_eq!(default_group(&items), Ok(1));
        let apache_only = vec![items[2].clone()];
        assert!(default_group(&apache_only).is_err());
    }

    #[test]
    fn test_unknown_tool() {
        let mut relay = FakeRelay::new(vec![]);
        assert!(matches!(
            run("delete_redirect", json!({}), &mut relay),
            Err(ToolError::Unknown(_))
        ));
    }
}
