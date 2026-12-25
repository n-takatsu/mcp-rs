//! The tools: draft, post and schedule an announcement on Mastodon, list and
//! cancel scheduled posts, and read the reactions to the announcements (#840).
//!
//! Posting is public and hard to take back, so drafting and posting are
//! separate tools: `draft_post` sends nothing and shows what would be
//! posted, for the user to check, and `post_status` posts it. Each request
//! goes to mcp-rs through [`Relay`].

use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use unicode_segmentation::UnicodeSegmentation;

use crate::time;

/// The environment variable in which mcp-rs passes the names of the sites
/// this plugin may use (`api_sites` of the plugin), separated by commas
pub const SITES_ENV_VAR: &str = "MCP_RS_API_SITES";

/// How long one tool call may keep sending requests. A tool that sends
/// several requests (`get_post_reactions`) sends no more after this, and
/// returns what it read. With the site's `timeout_seconds` (10 in the
/// documentation), it stays within the plugin's `call_timeout_seconds` (60 in
/// the documentation): mcp-rs stops a plugin that does not answer in time
/// (PR #923のレビュー)
pub const REQUEST_BUDGET: Duration = Duration::from_secs(40);
/// Mastodon refuses a `scheduled_at` less than 5 minutes ahead
const MIN_SCHEDULE_SECONDS: i64 = 5 * 60;
/// Mastodon's own limits for one page of a list
const MAX_LIST_LIMIT: u64 = 40;
const DEFAULT_SCHEDULED_LIMIT: u64 = 20;
/// Statuses read by `get_post_reactions` with `status_ids`
const MAX_STATUS_IDS: usize = 20;
/// Pages of the account's statuses searched for an article's URL
const MAX_SEARCH_PAGES: u64 = 5;
/// Mastodon's defaults, used when the server does not say
/// (`configuration.statuses` of `/api/v2/instance`)
const DEFAULT_MAX_CHARACTERS: u64 = 500;
const DEFAULT_URL_CHARACTERS: u64 = 23;
/// Longest text from Mastodon passed on to the client
const MAX_MESSAGE_CHARS: usize = 300;
const MAX_TEXT_CHARS: usize = 300;
/// Visibilities a post may have. `direct` (a private message to the people
/// mentioned) is not an announcement, so it is not offered
const VISIBILITIES: &[&str] = &["public", "unlisted", "private"];

/// Sends one request to mcp-rs (`mcp-rs/api/request`) and returns its answer
/// (`{"status": ..., "headers": ..., "body": ...}`), or why it failed.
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
/// (`capabilities.experimental["mcp-rs/api"].sites`)
pub fn sites_from_initialize(params: &Value) -> Option<Vec<String>> {
    let sites = params
        .get("capabilities")?
        .get("experimental")?
        .get("mcp-rs/api")?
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

/// A Mastodon ID: letters and digits only. It becomes a part of the path.
fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("must be 1 to 64 letters and digits".to_string());
    }
    Ok(())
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
        "description": "The Mastodon account, one of api_sites of this plugin in mcp-rs's config file (optional when there is only one)"
    });
    if !settings.sites.is_empty() {
        site["enum"] = json!(settings.sites);
    }
    let post_properties = json!({
        "status": {
            "type": "string",
            "description": "The text of the post, with the article's URL"
        },
        "visibility": {
            "type": "string",
            "enum": VISIBILITIES,
            "description": "Who can see it (optional, default 'public'): 'public', 'unlisted' (public, but not in public timelines) or 'private' (followers only)"
        },
        "spoiler_text": {
            "type": "string",
            "description": "A content warning shown before the text (optional)"
        },
        "language": {
            "type": "string",
            "description": "The language of the text, as an ISO 639-1 code such as 'ja' or 'en' (optional)"
        },
        "scheduled_at": {
            "type": "string",
            "description": "When to post it, with the time zone, such as '2026-12-20T09:00:00+09:00' (optional; at least 5 minutes ahead). Use the time the article is scheduled to be published, so the announcement does not come before the article"
        },
        "site": site.clone()
    });
    vec![
        json!({
            "name": "draft_post",
            "title": "Draft a Mastodon announcement",
            "description": "Check an announcement without posting it: returns what post_status would send (text, visibility, and the time in UTC if scheduled), its length as Mastodon counts it (estimated) against the server's limit, and problems to fix. Nothing is posted. Show the result to the user, and call post_status with the same arguments only after the user approves it.",
            "inputSchema": {
                "type": "object",
                "properties": post_properties.clone(),
                "required": ["status"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "post_status",
            "title": "Post a Mastodon announcement",
            "description": "Post the announcement on Mastodon, or schedule it with scheduled_at. A post is public at once and cannot be taken back once people have seen it: call draft_post first, show its result to the user, and call this only after the user has approved that exact text. Returns the post's URL, or the scheduled post's ID (get_scheduled_posts lists them, cancel_scheduled_post cancels one).",
            "inputSchema": {
                "type": "object",
                "properties": post_properties,
                "required": ["status"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": true
            }
        }),
        json!({
            "name": "get_scheduled_posts",
            "title": "List scheduled Mastodon posts",
            "description": "List the posts waiting to be posted at a set time, with their IDs, times (UTC), visibility and text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LIST_LIMIT,
                        "description": format!("How many, 1-{MAX_LIST_LIMIT} (optional, default {DEFAULT_SCHEDULED_LIMIT})")
                    },
                    "max_id": {
                        "type": "string",
                        "description": "Only scheduled posts with a lower ID than this, for the next page (optional; the last ID of the previous page)"
                    },
                    "site": site.clone()
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "cancel_scheduled_post",
            "title": "Cancel a scheduled Mastodon post",
            "description": "Cancel a scheduled post, so that it is never posted (it cannot be restored; schedule it again with post_status if needed). get_scheduled_posts lists the IDs. Posts already posted are not affected.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scheduled_id": {
                        "type": "string",
                        "description": "The scheduled post's ID"
                    },
                    "site": site.clone()
                },
                "required": ["scheduled_id"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": true,
                "openWorldHint": true
            }
        }),
        json!({
            "name": "get_post_reactions",
            "title": "Read reactions to Mastodon announcements",
            "description": "Read how people reacted to announcements: favourites, boosts, replies and quotes of each post, and their totals. Give the posts' IDs (status_ids), or an article's URL (url) to find your own recent posts that link to it. Mastodon does not tell how many people saw a post or clicked its link. Only reads.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "status_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": MAX_STATUS_IDS,
                        "description": format!("IDs of posts, up to {MAX_STATUS_IDS} (give this or url)")
                    },
                    "url": {
                        "type": "string",
                        "description": "An article's URL: finds your own posts that contain it (give this or status_ids)"
                    },
                    "pages": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_SEARCH_PAGES,
                        "description": format!("With url: how many pages of {MAX_LIST_LIMIT} of your recent posts to search, 1-{MAX_SEARCH_PAGES} (optional, default 1). Replies and boosts are not searched")
                    },
                    "site": site
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }),
    ]
}

/// Run the tool `name` at `now` (seconds since 1970). Returns the result to
/// show to the client.
pub fn call(
    name: &str,
    args: &Value,
    relay: &mut dyn Relay,
    now: i64,
    budget: Duration,
) -> Result<Value, ToolError> {
    let empty = Map::new();
    let args = match args {
        Value::Object(args) => args,
        Value::Null => &empty,
        _ => return Err(ToolError::Failed("arguments must be an object".to_string())),
    };
    let tool = Tool {
        args,
        relay,
        now,
        started: Instant::now(),
        budget,
    };
    match name {
        "draft_post" => tool.draft_post(),
        "post_status" => tool.post_status(),
        "get_scheduled_posts" => tool.get_scheduled_posts(),
        "cancel_scheduled_post" => tool.cancel_scheduled_post(),
        "get_post_reactions" => tool.get_post_reactions(),
        _ => Err(ToolError::Unknown(
            "unknown tool (use draft_post, post_status, get_scheduled_posts, cancel_scheduled_post or get_post_reactions)".to_string(),
        )),
    }
}

/// A post, checked and ready to send
struct Post {
    body: Map<String, Value>,
    /// `scheduled_at` in UTC
    scheduled_at: Option<String>,
}

struct Tool<'a> {
    args: &'a Map<String, Value>,
    relay: &'a mut dyn Relay,
    now: i64,
    started: Instant,
    budget: Duration,
}

impl Tool<'_> {
    /// Whether the call has used its time for requests ([`REQUEST_BUDGET`])
    fn out_of_time(&self) -> bool {
        self.started.elapsed() >= self.budget
    }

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

    /// A string that may not be empty, if given
    fn text(&self, key: &str) -> Result<Option<String>, ToolError> {
        Ok(self
            .string(key)?
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string))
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

    fn id(&self, key: &str) -> Result<String, ToolError> {
        let id = self
            .text(key)?
            .ok_or_else(|| ToolError::Failed(format!("{key} is required")))?;
        check_id(&id).map_err(|e| ToolError::Failed(format!("{key} {e}")))?;
        Ok(id)
    }

    /// Check the arguments of `draft_post` and `post_status`
    fn post(&self) -> Result<Post, ToolError> {
        self.only(&[
            "status",
            "visibility",
            "spoiler_text",
            "language",
            "scheduled_at",
            "site",
        ])?;
        // 前後の空白は、Mastodonでも意味が無いので除く。中の改行は残す
        let status = self.text("status")?.ok_or_else(|| {
            ToolError::Failed("status (the text of the post) is required".to_string())
        })?;
        let visibility = self.text("visibility")?.unwrap_or("public".to_string());
        if !VISIBILITIES.contains(&visibility.as_str()) {
            return Err(ToolError::Failed(format!(
                "visibility must be one of {}",
                VISIBILITIES.join(", ")
            )));
        }
        let mut body = Map::new();
        body.insert("status".to_string(), json!(status));
        body.insert("visibility".to_string(), json!(visibility));
        if let Some(spoiler) = self.text("spoiler_text")? {
            body.insert("spoiler_text".to_string(), json!(spoiler));
        }
        if let Some(language) = self.text("language")? {
            if !(2..=3).contains(&language.len())
                || !language.bytes().all(|b| b.is_ascii_lowercase())
            {
                return Err(ToolError::Failed(
                    "language must be an ISO 639 code in lowercase, such as 'ja' or 'en'"
                        .to_string(),
                ));
            }
            body.insert("language".to_string(), json!(language));
        }
        // 空の日時は断る。省いたものとして扱うと、すぐに投稿してしまう
        // （PR #944のレビュー）
        if self
            .string("scheduled_at")?
            .is_some_and(|text| text.trim().is_empty())
        {
            return Err(ToolError::Failed(
                "scheduled_at is empty. To post now, leave scheduled_at out".to_string(),
            ));
        }
        let scheduled_at = match self.text("scheduled_at")? {
            None => None,
            Some(text) => {
                let at = time::parse(&text)
                    .map_err(|e| ToolError::Failed(format!("scheduled_at {e}")))?;
                if at < self.now + MIN_SCHEDULE_SECONDS {
                    return Err(ToolError::Failed(format!(
                        "scheduled_at ({}) must be at least 5 minutes from now ({}). To post now, leave scheduled_at out",
                        time::format(at),
                        time::format(self.now)
                    )));
                }
                let at = time::format(at);
                body.insert("scheduled_at".to_string(), json!(at));
                Some(at)
            }
        };
        Ok(Post { body, scheduled_at })
    }

    /// Send a request through mcp-rs. A status of 400 or more is an error.
    fn send(
        &mut self,
        method: &str,
        path: String,
        query: Option<Value>,
        body: Option<Value>,
    ) -> Result<Value, ToolError> {
        let mut params = json!({ "method": method, "path": path });
        if let Some(site) = self.text("site")? {
            params["site"] = json!(site);
        }
        if let Some(query) = query {
            params["query"] = query;
        }
        if let Some(body) = body {
            params["body"] = body;
        }
        let posting = method == "POST";
        let changes = method != "GET";
        let check = if posting {
            "check your profile and get_scheduled_posts before trying again, so that it is not posted twice"
        } else {
            "check with get_scheduled_posts before trying again"
        };
        let reply = self.relay.request(params).map_err(|e| {
            ToolError::Failed(match e.status {
                // Mastodonは答えたが、その本文を読めなかった。実行されたかは状態による
                Some(status) => format!(
                    "Mastodon answered {status}, but mcp-rs could not read the rest of the answer: {}. {}",
                    e.message,
                    match status {
                        _ if !changes => "Try again.".to_string(),
                        200..=299 if posting => format!("It was posted (or scheduled): {check}."),
                        200..=299 => "It was carried out.".to_string(),
                        500..=599 => format!("It may have been carried out: {check}."),
                        _ => "Mastodon refused the request, so nothing was changed.".to_string(),
                    }
                ),
                None if !changes => format!("The request through mcp-rs failed: {}", e.message),
                // 送った後（答えを待つ間）に失敗したのかもしれない
                None => format!(
                    "The request through mcp-rs failed: {}. If it reached Mastodon, it may have been carried out: {check}.",
                    e.message
                ),
            })
        })?;
        let status = reply.get("status").and_then(Value::as_u64).unwrap_or(0);
        let body = reply.get("body").cloned().unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let message = body
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| match &body {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                });
            let hint = match status {
                // 5xxでは、Mastodonが処理を終えたかは答えだけでは分からない
                500..=599 if changes => format!(" It may have been carried out: {check}."),
                401 => " Check the access token stored with `mcp-rs api-site-keyring set`.".to_string(),
                403 => " The access token may not have the scope for this (write:statuses to post, read:statuses to read, profile or read:accounts to find your posts by URL).".to_string(),
                404 => " Check the ID (get_scheduled_posts lists scheduled posts).".to_string(),
                422 if posting => " Nothing was posted: fix the post and try again.".to_string(),
                429 => " Mastodon limits how many requests an account makes: try again later.".to_string(),
                _ => String::new(),
            };
            return Err(ToolError::Failed(format!(
                "Mastodon answered {status}: {}.{hint}",
                truncate(message.trim(), MAX_MESSAGE_CHARS)
            )));
        }
        Ok(body)
    }

    fn draft_post(mut self) -> Result<Value, ToolError> {
        let post = self.post()?;
        // サーバーの文字数の上限（読むだけ。答えが無ければ、Mastodonの既定）
        let (max, per_url, limits_known) =
            match self.send("GET", "/api/v2/instance".to_string(), None, None) {
                Ok(instance) => {
                    let statuses = &instance["configuration"]["statuses"];
                    (
                        statuses["max_characters"].as_u64(),
                        statuses["characters_reserved_per_url"].as_u64(),
                        statuses["max_characters"].is_u64(),
                    )
                }
                Err(_) => (None, None, false),
            };
        let max = max.unwrap_or(DEFAULT_MAX_CHARACTERS);
        let per_url = per_url.unwrap_or(DEFAULT_URL_CHARACTERS);
        let status = post.body["status"].as_str().unwrap_or_default();
        let spoiler = post.body.get("spoiler_text").and_then(Value::as_str);
        let length = count_length(spoiler.unwrap_or_default(), status, per_url);
        let mut problems = Vec::new();
        if length > max {
            problems.push(format!(
                "About {length} characters, over the limit of {max}: shorten the text"
            ));
        }
        if !status.contains("http://") && !status.contains("https://") {
            problems.push("The text has no URL: add the article's URL".to_string());
        }
        let mut result = json!({
            "would_post": Value::Object(post.body),
            "when": post.scheduled_at.as_deref().map_or("now, when post_status is called".to_string(), |at| format!("at {at} (UTC)")),
            "length": length,
            "max_characters": max,
            "problems": problems,
            "next": "Nothing was posted. Show would_post to the user, and call post_status with the same arguments only after the user approves it",
        });
        if !limits_known {
            result["note"] = json!(format!(
                "Could not read the server's limit, so Mastodon's default ({DEFAULT_MAX_CHARACTERS}) is shown"
            ));
        }
        result["length_note"] = json!(format!(
            "Counted as Mastodon does, as far as the plugin can tell: each URL as {per_url} characters, a mention such as @name@example.social as @name, and the content warning with the text"
        ));
        Ok(result)
    }

    fn post_status(mut self) -> Result<Value, ToolError> {
        let post = self.post()?;
        let scheduled = post.scheduled_at.is_some();
        let answer = self.send(
            "POST",
            "/api/v1/statuses".to_string(),
            None,
            Some(Value::Object(post.body)),
        )?;
        // IDが無ければ、確かめられない。投稿したかもしれないので、やり直す前に見てもらう
        let Some(id) = answer.get("id").and_then(Value::as_str) else {
            return Err(ToolError::Failed(
                "Mastodon answered that it succeeded, but without the post's ID. It may have been posted: check your profile and get_scheduled_posts before trying again, so that it is not posted twice".to_string(),
            ));
        };
        if scheduled {
            // 予約の答えには`scheduled_at`がある。無ければ、予約されずにすぐ
            // 投稿されたのかもしれない。空や日時でない値も同じ（PR #923のレビュー）
            let Some(scheduled_at) = answer
                .get("scheduled_at")
                .and_then(Value::as_str)
                .filter(|at| time::parse(at).is_ok())
            else {
                return Err(ToolError::Failed(format!(
                    "Mastodon answered without the scheduled time, so the post (ID {id}) may have been posted now instead of being scheduled: check your profile and get_scheduled_posts before trying again, so that it is not posted twice"
                )));
            };
            Ok(json!({
                "scheduled_id": id,
                "scheduled_at": scheduled_at,
                "next": "It will be posted at scheduled_at (UTC). get_scheduled_posts lists it, and cancel_scheduled_post cancels it",
            }))
        } else {
            Ok(json!({
                "id": id,
                "url": answer.get("url").cloned().unwrap_or(Value::Null),
                "created_at": answer.get("created_at").cloned().unwrap_or(Value::Null),
                "visibility": answer.get("visibility").cloned().unwrap_or(Value::Null),
                "next": "Read its reactions later with get_post_reactions (status_ids or the article's url)",
            }))
        }
    }

    fn get_scheduled_posts(mut self) -> Result<Value, ToolError> {
        self.only(&["limit", "max_id", "site"])?;
        let limit = self
            .integer("limit", 1, MAX_LIST_LIMIT)?
            .unwrap_or(DEFAULT_SCHEDULED_LIMIT);
        let mut query = json!({ "limit": limit });
        if self.text("max_id")?.is_some() {
            query["max_id"] = json!(self.id("max_id")?);
        }
        let answer = self.send(
            "GET",
            "/api/v1/scheduled_statuses".to_string(),
            Some(query),
            None,
        )?;
        let list = answer
            .as_array()
            .ok_or_else(|| ToolError::Failed("Mastodon did not return a list".to_string()))?;
        let items: Vec<Value> = list
            .iter()
            .map(|item| {
                let params = &item["params"];
                json!({
                    "scheduled_id": item.get("id").cloned().unwrap_or(Value::Null),
                    "scheduled_at": item.get("scheduled_at").cloned().unwrap_or(Value::Null),
                    "visibility": params.get("visibility").cloned().unwrap_or(Value::Null),
                    "text": params.get("text").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let mut result = json!({ "scheduled_posts": items });
        if list.len() as u64 == limit {
            if let Some(last) = list.last().and_then(|item| item.get("id")) {
                result["next_max_id"] = last.clone();
            }
        }
        Ok(result)
    }

    fn cancel_scheduled_post(mut self) -> Result<Value, ToolError> {
        self.only(&["scheduled_id", "site"])?;
        let id = self.id("scheduled_id")?;
        self.send(
            "DELETE",
            format!("/api/v1/scheduled_statuses/{id}"),
            None,
            None,
        )?;
        Ok(json!({ "cancelled": id }))
    }

    fn get_post_reactions(mut self) -> Result<Value, ToolError> {
        self.only(&["status_ids", "url", "pages", "site"])?;
        let ids = match self.args.get("status_ids") {
            None | Some(Value::Null) => None,
            Some(Value::Array(ids)) if !ids.is_empty() && ids.len() <= MAX_STATUS_IDS => {
                let mut checked = Vec::new();
                for id in ids {
                    let id = id.as_str().map(str::trim).unwrap_or_default();
                    check_id(id)
                        .map_err(|e| ToolError::Failed(format!("status_ids: each ID {e}")))?;
                    // 同じIDは1度だけ読む（合計に2度入れない。PR #923のレビュー）
                    if !checked.iter().any(|seen| seen == id) {
                        checked.push(id.to_string());
                    }
                }
                Some(checked)
            }
            Some(_) => {
                return Err(ToolError::Failed(format!(
                    "status_ids must be a list of 1 to {MAX_STATUS_IDS} IDs"
                )))
            }
        };
        let url = self.text("url")?;
        let pages = self.integer("pages", 1, MAX_SEARCH_PAGES)?;
        let mut result = match (ids, url) {
            (Some(ids), None) if pages.is_none() => {
                let mut statuses = Vec::new();
                let mut not_read = Vec::new();
                let mut stopped = None;
                for id in ids {
                    if stopped.is_some() {
                        not_read.push(id);
                        continue;
                    }
                    // 最初の要求の前にも確かめる（PR #923のレビュー）
                    if self.out_of_time() {
                        stopped = Some("Stopped before reading every post, to answer in time: call again with the IDs in not_read".to_string());
                        not_read.push(id);
                        continue;
                    }
                    match self.send("GET", format!("/api/v1/statuses/{id}"), None, None) {
                        Ok(status) => statuses.push(status),
                        // 読めた分は捨てずに返す（PR #923のレビュー）。接続が切れたときと
                        // 取り消されたときは、server.rsがこの答えを使わない
                        Err(ToolError::Failed(e)) if !statuses.is_empty() => {
                            stopped = Some(format!("Could not read the post {id}, so stopped there (call again with the IDs in not_read): {e}"));
                            not_read.push(id);
                        }
                        Err(e) => return Err(e),
                    }
                }
                let mut result = json!({ "statuses": statuses });
                if let Some(stopped) = stopped {
                    result["not_read"] = json!(not_read);
                    result["incomplete"] = json!(stopped);
                }
                result
            }
            (None, Some(url)) => {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(ToolError::Failed(
                        "url must start with http:// or https://".to_string(),
                    ));
                }
                self.find_posts_linking(&url, pages.unwrap_or(1))?
            }
            (Some(_), None) => {
                return Err(ToolError::Failed("pages is used only with url".to_string()))
            }
            _ => {
                return Err(ToolError::Failed(
                    "give either status_ids or url".to_string(),
                ))
            }
        };
        let statuses: Vec<Value> = result["statuses"]
            .as_array()
            .map(|list| list.iter().map(reactions).collect())
            .unwrap_or_default();
        // どの投稿にも数が無ければ（古いMastodonの引用の数等）、0ではなく
        // nullにする（PR #923のレビュー）
        let total = |key: &str| -> Value {
            let counts: Vec<u64> = statuses.iter().filter_map(|s| s[key].as_u64()).collect();
            if counts.is_empty() && !statuses.is_empty() {
                Value::Null
            } else {
                json!(counts.iter().sum::<u64>())
            }
        };
        result["total"] = json!({
            "favourites": total("favourites"),
            "boosts": total("boosts"),
            "replies": total("replies"),
            "quotes": total("quotes"),
        });
        result["statuses"] = json!(statuses);
        result["note"] = json!("Mastodon does not tell how many people saw a post or clicked its link: these are the reactions only");
        Ok(result)
    }

    /// Your own recent posts (not replies or boosts) that link to `url`
    fn find_posts_linking(&mut self, url: &str, pages: u64) -> Result<Value, ToolError> {
        let stopped_in_time = "Stopped before searching every page, to answer in time";
        // 最初の要求の前にも確かめる（PR #923のレビュー）
        if self.out_of_time() {
            return Ok(json!({
                "url": url,
                "statuses": [],
                "searched_posts": 0,
                "searched_back_to": Value::Null,
                "incomplete": stopped_in_time,
            }));
        }
        let me = self.send(
            "GET",
            "/api/v1/accounts/verify_credentials".to_string(),
            None,
            None,
        )?;
        let account = me
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| check_id(id).is_ok())
            .ok_or_else(|| {
                ToolError::Failed("Mastodon did not return the account's ID".to_string())
            })?
            .to_string();
        let mut found = Vec::new();
        let mut searched = 0;
        let mut oldest = Value::Null;
        let mut max_id: Option<String> = None;
        let mut incomplete: Option<String> = None;
        // 読み終えたページの数（空でないページを読むと次へ進むので、回数と同じ）
        for read_pages in 0..pages {
            if self.out_of_time() {
                incomplete = Some(stopped_in_time.to_string());
                break;
            }
            let mut query = json!({
                "limit": MAX_LIST_LIMIT,
                "exclude_replies": true,
                "exclude_reblogs": true,
            });
            if let Some(max_id) = &max_id {
                query["max_id"] = json!(max_id);
            }
            let page = match self.send(
                "GET",
                format!("/api/v1/accounts/{account}/statuses"),
                Some(query),
                None,
            ) {
                Ok(page) => page,
                // 読めたページは捨てずに返す（PR #923のレビュー）
                Err(ToolError::Failed(e)) if read_pages > 0 => {
                    incomplete = Some(format!(
                        "Could not read the next page of your posts, so stopped there: {e}"
                    ));
                    break;
                }
                Err(e) => return Err(e),
            };
            // 一覧でない答え（HTML等）は、投稿が無いのではなく、読めなかった
            // （PR #923のレビュー）
            let Some(list) = page.as_array() else {
                let problem = "Mastodon did not answer with a list of posts";
                if read_pages == 0 {
                    return Err(ToolError::Failed(format!(
                        "{problem}: check that the api_sites entry points at the Mastodon server"
                    )));
                }
                incomplete = Some(format!("{problem}, so stopped there"));
                break;
            };
            if list.is_empty() {
                break;
            }
            searched += list.len();
            for status in list {
                let content = status["content"].as_str().unwrap_or_default();
                // リンク先がURLと同じもの（`.../post/1`で`.../post/10`を拾わない。
                // PR #923のレビュー）
                if links(content).iter().any(|link| same_url(link, url)) {
                    found.push(status.clone());
                }
            }
            let last = list.last().unwrap_or(&Value::Null);
            oldest = last.get("created_at").cloned().unwrap_or(Value::Null);
            max_id = last
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| check_id(id).is_ok())
                .map(str::to_string);
            if max_id.is_none() || (list.len() as u64) < MAX_LIST_LIMIT {
                break;
            }
        }
        let mut result = json!({
            "url": url,
            "statuses": found,
            "searched_posts": searched,
            "searched_back_to": oldest,
        });
        if let Some(incomplete) = incomplete {
            result["incomplete"] = json!(incomplete);
        }
        Ok(result)
    }
}

/// What `get_post_reactions` shows of a post
fn reactions(status: &Value) -> Value {
    let text = status["content"]
        .as_str()
        .map(|html| truncate(&strip_tags(html), MAX_TEXT_CHARS));
    json!({
        "id": status.get("id").cloned().unwrap_or(Value::Null),
        "url": status.get("url").cloned().unwrap_or(Value::Null),
        "created_at": status.get("created_at").cloned().unwrap_or(Value::Null),
        "favourites": status.get("favourites_count").cloned().unwrap_or(Value::Null),
        "boosts": status.get("reblogs_count").cloned().unwrap_or(Value::Null),
        "replies": status.get("replies_count").cloned().unwrap_or(Value::Null),
        "quotes": status.get("quotes_count").cloned().unwrap_or(Value::Null),
        "text": text,
    })
}

/// The link targets (`href`) in a post's HTML, with `&amp;` and the like
/// decoded
fn links(html: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("href=\"") {
        rest = &rest[start + 6..];
        let Some(end) = rest.find('"') else {
            break;
        };
        links.push(decode_entities(&rest[..end]));
        rest = &rest[end..];
    }
    links
}

/// Whether a link is the article's URL. A `/` at the end of the path and the
/// case of the scheme and host do not matter; the query and fragment must be
/// the same
fn same_url(link: &str, url: &str) -> bool {
    fn normal(url: &str) -> String {
        let url = url.trim();
        let Some(scheme_end) = url.find("://") else {
            return url.to_string();
        };
        let after = scheme_end + 3;
        // ホストは`/`、`?`、`#`の前まで。`/`を削るのはパスだけ（PR #923のレビュー）
        let host_end = url[after..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |i| after + i);
        let path_end = url[host_end..]
            .find(['?', '#'])
            .map_or(url.len(), |i| host_end + i);
        format!(
            "{}{}{}",
            url[..host_end].to_ascii_lowercase(),
            url[host_end..path_end].trim_end_matches('/'),
            &url[path_end..]
        )
    }
    normal(link) == normal(url)
}

fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// The text of a post's HTML, for showing it shortly
fn strip_tags(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    decode_entities(&text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The length of a post as Mastodon counts it, as far as the plugin can tell:
/// the content warning `spoiler` followed by `text`, where each `http://` or
/// `https://` URL in `text` counts as `per_url` characters and a mention of
/// another server's account (`@name@example.social`) as `@name`, counted by
/// grapheme clusters, as Mastodon does (an emoji with a skin tone is one
/// character. PR #923のレビュー)
fn count_length(spoiler: &str, text: &str, per_url: u64) -> u64 {
    let chars: Vec<char> = text.chars().collect();
    // Mastodonと同じく、URLを`x`に、言及を`@名前`に置き換え、CWの後に続けてから
    // 数える。URLの`x`は1つだけ置き、残りは数で足す（サーバーの答えが大きな数でも、
    // その長さの文字列を作らない。PR #923のレビュー）
    let mut countable = spoiler.to_string();
    let mut urls: u64 = 0;
    let mut i = 0;
    let starts_with = |i: usize, prefix: &str| {
        prefix
            .chars()
            .enumerate()
            .all(|(k, c)| chars.get(i + k).is_some_and(|x| x.eq_ignore_ascii_case(&c)))
    };
    let after_word = |i: usize| i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
    while i < chars.len() {
        if !after_word(i) && (starts_with(i, "https://") || starts_with(i, "http://")) {
            // URLは、空白か、ASCIIでない文字の前まで（日本語が続く書き方に合わせる）
            while i < chars.len() && chars[i].is_ascii_graphic() {
                i += 1;
            }
            if per_url > 0 {
                countable.push('x');
                urls += 1;
            }
            continue;
        }
        if chars[i] == '@' && !after_word(i) {
            let name_end = (i + 1..chars.len())
                .find(|&j| !(chars[j].is_ascii_alphanumeric() || chars[j] == '_'))
                .unwrap_or(chars.len());
            if name_end > i + 1 && chars.get(name_end) == Some(&'@') {
                let domain_end = (name_end + 1..chars.len())
                    .find(|&j| !(chars[j].is_ascii_alphanumeric() || matches!(chars[j], '.' | '-')))
                    .unwrap_or(chars.len());
                if domain_end > name_end + 1 {
                    countable.extend(&chars[i..name_end]);
                    i = domain_end;
                    continue;
                }
            }
        }
        countable.push(chars[i]);
        i += 1;
    }
    (countable.graphemes(true).count() as u64)
        .saturating_add(urls.saturating_mul(per_url.saturating_sub(1)))
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-18T00:00:00Z
    const NOW: i64 = 1_797_552_000;

    /// Records the requests and answers each with the next reply
    struct FakeRelay {
        sent: Vec<Value>,
        replies: Vec<Result<Value, RelayError>>,
    }

    impl FakeRelay {
        fn new(replies: Vec<Result<Value, RelayError>>) -> Self {
            Self {
                sent: Vec::new(),
                replies,
            }
        }
    }

    impl Relay for FakeRelay {
        fn request(&mut self, params: Value) -> Result<Value, RelayError> {
            self.sent.push(params);
            self.replies.remove(0)
        }
    }

    fn settings() -> Settings {
        Settings::from_env(|name| (name == SITES_ENV_VAR).then(|| "social".to_string()))
    }

    fn run(name: &str, args: Value, relay: &mut FakeRelay) -> Result<Value, ToolError> {
        call(name, &args, relay, NOW, Duration::from_secs(3600))
    }

    fn ok(status: u64, body: Value) -> Result<Value, RelayError> {
        Ok(json!({ "status": status, "headers": {}, "body": body }))
    }

    fn failed(result: Result<Value, ToolError>) -> String {
        match result {
            Err(ToolError::Failed(message)) => message,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn test_settings_and_sites() {
        assert_eq!(settings().sites, ["social"]);
        let params = json!({ "capabilities": { "experimental": { "mcp-rs/api": { "sites": ["a", "b"] } } } });
        assert_eq!(sites_from_initialize(&params).unwrap(), ["a", "b"]);
        assert!(sites_from_initialize(&json!({})).is_none());
    }

    /// 読むだけのツールには読み取り専用の印を付ける（mcp-rsはGETだけを通す）。
    /// 投稿するツールは別にする
    #[test]
    fn test_definitions() {
        let tools = definitions(&settings());
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "draft_post",
                "post_status",
                "get_scheduled_posts",
                "cancel_scheduled_post",
                "get_post_reactions"
            ]
        );
        let read_only: Vec<bool> = tools
            .iter()
            .map(|t| t["annotations"]["readOnlyHint"].as_bool().unwrap())
            .collect();
        assert_eq!(read_only, [true, false, true, false, true]);
        assert_eq!(tools[3]["annotations"]["destructiveHint"], true);
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["site"]["enum"],
            json!(["social"])
        );
        assert!(tools[1]["description"]
            .as_str()
            .unwrap()
            .contains("only after the user has approved"));
    }

    #[test]
    fn test_draft_post_sends_nothing_but_reads_the_limit() {
        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({ "configuration": { "statuses": { "max_characters": 30, "characters_reserved_per_url": 23 } } }),
        )]);
        let result = run(
            "draft_post",
            json!({
                "status": "  新しい記事 https://example.com/a-very-long/path?x=1  ",
                "scheduled_at": "2026-12-20T09:00:00+09:00",
                "language": "ja",
                "site": "social"
            }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent,
            [json!({ "method": "GET", "path": "/api/v2/instance", "site": "social" })]
        );
        assert_eq!(
            result["would_post"],
            json!({
                "status": "新しい記事 https://example.com/a-very-long/path?x=1",
                "visibility": "public",
                "language": "ja",
                "scheduled_at": "2026-12-20T00:00:00Z"
            })
        );
        // 5文字 + 空白 + URL（23）
        assert_eq!(result["length"], 29);
        assert_eq!(result["problems"], json!([]));
        assert!(result["when"]
            .as_str()
            .unwrap()
            .contains("2026-12-20T00:00:00Z"));
        assert!(result.get("note").is_none());

        // 上限を超える・URLが無い。上限を読めなければ既定の500
        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({ "configuration": { "statuses": { "max_characters": 10 } } }),
        )]);
        let result = run(
            "draft_post",
            json!({ "status": "a".repeat(8), "spoiler_text": "CW!" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["length"], 11);
        let problems = result["problems"].to_string();
        assert!(problems.contains("over the limit of 10") && problems.contains("no URL"));
        let mut relay = FakeRelay::new(vec![Err("not reachable".to_string().into())]);
        let result = run(
            "draft_post",
            json!({ "status": "x https://e.com" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["max_characters"], 500);
        assert!(result["note"].as_str().unwrap().contains("default"));
    }

    #[test]
    fn test_post_status_now_and_scheduled() {
        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({ "id": "111", "url": "https://social.example/@me/111", "created_at": "2026-12-18T00:00:01.000Z", "visibility": "unlisted" }),
        )]);
        let result = run(
            "post_status",
            json!({ "status": "記事 https://example.com/", "visibility": "unlisted" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({
                "method": "POST",
                "path": "/api/v1/statuses",
                "body": { "status": "記事 https://example.com/", "visibility": "unlisted" }
            })
        );
        assert_eq!(result["id"], "111");
        assert_eq!(result["url"], "https://social.example/@me/111");

        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({ "id": "7", "scheduled_at": "2026-12-18T00:06:00.000Z", "params": {} }),
        )]);
        let result = run(
            "post_status",
            json!({ "status": "x", "scheduled_at": "2026-12-18T09:06:00+09:00" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0]["body"]["scheduled_at"],
            "2026-12-18T00:06:00Z"
        );
        assert_eq!(result["scheduled_id"], "7");
        assert_eq!(result["scheduled_at"], "2026-12-18T00:06:00.000Z");

        // 予約の時刻の無い答え・空や日時でない時刻（すぐに投稿されたのかもしれない）
        for answer in [
            json!({ "id": "8", "content": "x" }),
            json!({ "id": "8", "scheduled_at": "" }),
            json!({ "id": "8", "scheduled_at": "soon" }),
        ] {
            let mut relay = FakeRelay::new(vec![ok(200, answer)]);
            let e = failed(run(
                "post_status",
                json!({ "status": "x", "scheduled_at": "2026-12-18T09:06:00+09:00" }),
                &mut relay,
            ));
            assert!(
                e.contains("posted now") && e.contains("posted twice"),
                "{e}"
            );
        }
    }

    #[test]
    fn test_links_and_same_url() {
        assert_eq!(
            links("<p><a href=\"https://e.com/?a=1&amp;b=2\" rel=\"x\">e</a> <a href=\"https://f.com\">f</a></p>"),
            ["https://e.com/?a=1&b=2", "https://f.com"]
        );
        assert!(same_url("HTTPS://E.com/Post/", "https://e.com/Post"));
        assert!(!same_url("https://e.com/post/10", "https://e.com/post/1"));
        assert!(!same_url("https://e.com/Post", "https://e.com/post"));
        // クエリとフラグメントは、大文字小文字も末尾の`/`もそのまま比べる
        assert!(same_url("HTTPS://E.COM?ref=Ab", "https://e.com?ref=Ab"));
        assert!(!same_url("https://e.com?ref=Ab", "https://e.com?ref=ab"));
        assert!(!same_url("https://e.com/p?ref=a/", "https://e.com/p?ref=a"));
        assert!(same_url(
            "https://e.com/p/?ref=a#x",
            "https://e.com/p?ref=a#x"
        ));
        assert!(!same_url("https://e.com/p#X", "https://e.com/p#x"));
    }

    #[test]
    fn test_refuses_bad_arguments_without_sending() {
        let cases = [
            ("draft_post", json!({})),
            ("draft_post", json!({ "status": "  " })),
            (
                "post_status",
                json!({ "status": "x", "visibility": "direct" }),
            ),
            (
                "post_status",
                json!({ "status": "x", "language": "Japanese" }),
            ),
            (
                "post_status",
                json!({ "status": "x", "scheduled_at": "2026-12-20T09:00:00" }),
            ),
            // 5分より先でない・過ぎた時刻
            (
                "post_status",
                json!({ "status": "x", "scheduled_at": "2026-12-18T00:04:59Z" }),
            ),
            (
                "post_status",
                json!({ "status": "x", "scheduled_at": "2026-12-17T00:00:00Z" }),
            ),
            // 空の日時（すぐに投稿しない。PR #944のレビュー）
            ("post_status", json!({ "status": "x", "scheduled_at": " " })),
            ("draft_post", json!({ "status": "x", "scheduled_at": "" })),
            ("post_status", json!({ "status": "x", "media_ids": ["1"] })),
            ("post_status", json!({ "status": 1 })),
            ("get_scheduled_posts", json!({ "limit": 41 })),
            ("get_scheduled_posts", json!({ "max_id": "../x" })),
            ("cancel_scheduled_post", json!({})),
            ("cancel_scheduled_post", json!({ "scheduled_id": "1/../2" })),
            ("get_post_reactions", json!({})),
            ("get_post_reactions", json!({ "status_ids": [] })),
            ("get_post_reactions", json!({ "status_ids": ["a b"] })),
            (
                "get_post_reactions",
                json!({ "status_ids": ["1"], "url": "https://e.com" }),
            ),
            (
                "get_post_reactions",
                json!({ "status_ids": ["1"], "pages": 2 }),
            ),
            ("get_post_reactions", json!({ "url": "e.com/a" })),
            (
                "get_post_reactions",
                json!({ "url": "https://e.com", "pages": 6 }),
            ),
        ];
        for (name, args) in cases {
            let mut relay = FakeRelay::new(vec![]);
            let message = failed(run(name, args.clone(), &mut relay));
            assert!(relay.sent.is_empty(), "{name} {args}: {message}");
        }
        let mut relay = FakeRelay::new(vec![]);
        assert!(matches!(
            run("delete_status", json!({}), &mut relay),
            Err(ToolError::Unknown(_))
        ));
    }

    #[test]
    fn test_scheduled_posts_list_and_cancel() {
        let mut relay = FakeRelay::new(vec![
            ok(
                200,
                json!([
                    { "id": "9", "scheduled_at": "2026-12-20T00:00:00.000Z", "params": { "text": "記事", "visibility": "public" }, "media_attachments": [] },
                    { "id": "8", "scheduled_at": "2026-12-21T00:00:00.000Z", "params": { "text": "次", "visibility": "unlisted" } }
                ]),
            ),
            ok(200, json!({})),
        ]);
        let result = run(
            "get_scheduled_posts",
            json!({ "limit": 2, "max_id": "10" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({ "method": "GET", "path": "/api/v1/scheduled_statuses", "query": { "limit": 2, "max_id": "10" } })
        );
        assert_eq!(result["scheduled_posts"][0]["scheduled_id"], "9");
        assert_eq!(result["scheduled_posts"][1]["text"], "次");
        assert_eq!(result["next_max_id"], "8");

        let result = run(
            "cancel_scheduled_post",
            json!({ "scheduled_id": "9" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[1],
            json!({ "method": "DELETE", "path": "/api/v1/scheduled_statuses/9" })
        );
        assert_eq!(result["cancelled"], "9");
    }

    #[test]
    fn test_reactions_by_id() {
        let mut relay = FakeRelay::new(vec![
            ok(
                200,
                json!({ "id": "1", "content": "<p>記事 <a href=\"https://e.com/?a=1&amp;b=2\">e.com</a></p>", "favourites_count": 3, "reblogs_count": 2, "replies_count": 1, "quotes_count": 0 }),
            ),
            ok(
                200,
                json!({ "id": "2", "favourites_count": 4, "reblogs_count": 0, "replies_count": 0 }),
            ),
        ]);
        let result = run(
            "get_post_reactions",
            // 同じIDは1度だけ読む
            json!({ "status_ids": ["1", " 2 ", "1"] }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.sent.len(), 2);
        assert_eq!(relay.sent[1]["path"], "/api/v1/statuses/2");
        assert_eq!(result["statuses"][0]["text"], "記事 e.com");
        assert_eq!(result["statuses"][1]["quotes"], Value::Null);
        assert_eq!(
            result["total"],
            json!({ "favourites": 7, "boosts": 2, "replies": 1, "quotes": 0 })
        );
        assert!(result["note"].as_str().unwrap().contains("clicked"));
        assert!(result.get("incomplete").is_none());

        // どの投稿にも数が無ければnull。途中で読めなくなったら、読めた分を返す
        let mut relay = FakeRelay::new(vec![
            ok(200, json!({ "id": "1", "favourites_count": 1 })),
            ok(503, json!({ "error": "unavailable" })),
        ]);
        let result = run(
            "get_post_reactions",
            json!({ "status_ids": ["1", "2", "3"] }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.sent.len(), 2);
        assert_eq!(result["total"]["favourites"], 1);
        assert_eq!(result["total"]["quotes"], Value::Null);
        assert_eq!(result["not_read"], json!(["2", "3"]));
        let incomplete = result["incomplete"].as_str().unwrap();
        assert!(
            incomplete.contains("post 2") && incomplete.contains("503"),
            "{incomplete}"
        );
        // 最初の投稿が読めなければ、エラー
        let mut relay = FakeRelay::new(vec![ok(404, json!({ "error": "Record not found" }))]);
        let e = failed(run(
            "get_post_reactions",
            json!({ "status_ids": ["1", "2"] }),
            &mut relay,
        ));
        assert!(e.contains("404"), "{e}");

        // 時間を使い切っていたら、最初の要求も送らない
        let mut relay = FakeRelay::new(vec![]);
        let result = call(
            "get_post_reactions",
            &json!({ "status_ids": ["1", "2", "3"] }),
            &mut relay,
            NOW,
            Duration::ZERO,
        )
        .unwrap();
        assert!(relay.sent.is_empty());
        assert_eq!(result["not_read"], json!(["1", "2", "3"]));
        assert!(result["incomplete"].as_str().unwrap().contains("not_read"));
        let result = call(
            "get_post_reactions",
            &json!({ "url": "https://e.com/post" }),
            &mut relay,
            NOW,
            Duration::ZERO,
        )
        .unwrap();
        assert!(relay.sent.is_empty());
        assert_eq!(result["searched_posts"], 0);
        assert!(result["incomplete"].as_str().unwrap().contains("in time"));
    }

    #[test]
    fn test_reactions_by_url_search_your_posts() {
        let page = |first: u64, count: u64| -> Value {
            json!((first..first + count)
                .map(|n| json!({
                    "id": (1000 - n).to_string(),
                    "created_at": format!("2026-12-{:02}T00:00:00.000Z", 1 + n % 28),
                    "content": if n == 3 || n == 41 {
                        "<p>読んで <a href=\"https://e.com/post?a=1&amp;b=2\">link</a></p>".to_string()
                    } else if n == 5 {
                        // URLの続きが違うリンクは、同じ記事でない
                        "<p><a href=\"https://e.com/post?a=1&amp;b=20\">x</a> https://e.com/post?a=1&amp;b=2</p>".to_string()
                    } else {
                        format!("<p>other {n}</p>")
                    },
                    "favourites_count": n,
                }))
                .collect::<Vec<_>>())
        };
        let mut relay = FakeRelay::new(vec![
            ok(200, json!({ "id": "42", "username": "me" })),
            ok(200, page(0, 40)),
            ok(200, page(40, 5)),
        ]);
        let result = run(
            "get_post_reactions",
            json!({ "url": "https://e.com/post?a=1&b=2", "pages": 3 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.sent[0]["path"], "/api/v1/accounts/verify_credentials");
        assert_eq!(
            relay.sent[1],
            json!({ "method": "GET", "path": "/api/v1/accounts/42/statuses", "query": { "limit": 40, "exclude_replies": true, "exclude_reblogs": true } })
        );
        assert_eq!(relay.sent[2]["query"]["max_id"], "961");
        // 40件に満たないページで止める
        assert_eq!(relay.sent.len(), 3);
        assert_eq!(result["searched_posts"], 45);
        let ids: Vec<&str> = result["statuses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["997", "959"]);
        assert_eq!(result["total"]["favourites"], 44);
        assert!(result.get("incomplete").is_none());

        // 次のページが読めなければ、読めたページの分を返す
        let mut relay = FakeRelay::new(vec![
            ok(200, json!({ "id": "42" })),
            ok(200, page(0, 40)),
            Err("the API site did not answer in time".to_string().into()),
        ]);
        let result = run(
            "get_post_reactions",
            json!({ "url": "https://e.com/post?a=1&b=2", "pages": 3 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["searched_posts"], 40);
        assert_eq!(result["statuses"][0]["id"], "997");
        assert!(result["incomplete"].as_str().unwrap().contains("in time"));

        // 一覧でない答え（HTML等）は、投稿が無いとは言わない
        let mut relay = FakeRelay::new(vec![
            ok(200, json!({ "id": "42" })),
            ok(200, json!("<html>login</html>")),
        ]);
        let e = failed(run(
            "get_post_reactions",
            json!({ "url": "https://e.com/post" }),
            &mut relay,
        ));
        assert!(e.contains("list of posts"), "{e}");
        let mut relay = FakeRelay::new(vec![
            ok(200, json!({ "id": "42" })),
            ok(200, page(0, 40)),
            ok(200, json!("<html>login</html>")),
        ]);
        let result = run(
            "get_post_reactions",
            json!({ "url": "https://e.com/post?a=1&b=2", "pages": 2 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["searched_posts"], 40);
        assert!(result["incomplete"]
            .as_str()
            .unwrap()
            .contains("list of posts"));
    }

    #[test]
    fn test_errors_from_mastodon_and_mcp_rs() {
        let mut relay = FakeRelay::new(vec![
            ok(
                422,
                json!({ "error": "Validation failed: Text character limit of 500 exceeded" }),
            ),
            ok(401, json!({ "error": "The access token is invalid" })),
            Err(RelayError {
                message: "could not read the response".to_string(),
                status: Some(200),
            }),
            Err("could not reach the API site 'social'".to_string().into()),
            ok(200, json!({})),
            ok(503, json!({ "error": "unavailable" })),
            ok(404, json!({ "error": "Record not found" })),
            Err("api: the site 'x' is not one of this plugin's api_sites"
                .to_string()
                .into()),
        ]);
        let post = json!({ "status": "x" });
        let e = failed(run("post_status", post.clone(), &mut relay));
        assert!(e.contains("422") && e.contains("Nothing was posted"), "{e}");
        let e = failed(run("post_status", post.clone(), &mut relay));
        assert!(e.contains("401") && e.contains("api-site-keyring"), "{e}");
        let e = failed(run("post_status", post.clone(), &mut relay));
        assert!(
            e.contains("It was posted") && e.contains("posted twice"),
            "{e}"
        );
        let e = failed(run("post_status", post.clone(), &mut relay));
        assert!(
            e.contains("may have been carried out") && e.contains("posted twice"),
            "{e}"
        );
        let e = failed(run("post_status", post.clone(), &mut relay));
        assert!(e.contains("without the post's ID"), "{e}");
        let e = failed(run("post_status", post, &mut relay));
        assert!(e.contains("503") && e.contains("posted twice"), "{e}");
        let e = failed(run(
            "cancel_scheduled_post",
            json!({ "scheduled_id": "5" }),
            &mut relay,
        ));
        assert!(
            e.contains("404") && e.contains("get_scheduled_posts"),
            "{e}"
        );
        let e = failed(run(
            "get_scheduled_posts",
            json!({ "site": "x" }),
            &mut relay,
        ));
        assert!(
            e.contains("through mcp-rs failed") && !e.contains("twice"),
            "{e}"
        );
    }

    #[test]
    fn test_count_length() {
        assert_eq!(count_length("", "abc", 23), 3);
        assert_eq!(count_length("", "記事です", 23), 4);
        assert_eq!(
            count_length("", "see https://example.com/very/long/path", 23),
            4 + 23
        );
        // 日本語が続くURL、2つのURL
        assert_eq!(count_length("", "https://e.com/a記事", 23), 23 + 2);
        assert_eq!(count_length("", "http://a.b https://c.d", 23), 23 + 1 + 23);
        // ほかのサーバーのアカウントへの言及は、@名前だけ数える
        assert_eq!(count_length("", "hi @alice@example.social!", 23), 3 + 6 + 1);
        assert_eq!(count_length("", "@bob", 23), 4);
        assert_eq!(count_length("", "mail a@b.c", 23), 10);
        // 書記素クラスタで数える（肌の色の付いた絵文字は1文字）
        assert_eq!(count_length("", "👍🏽👍🏽 https://e.com", 23), 2 + 1 + 23);
        // CWは本文の前に続けて数える（🇯と🇵で1つの旗になる）
        assert_eq!(count_length("🇯", "🇵 https://e.com", 23), 1 + 1 + 23);
        assert_eq!(count_length("A", "🇵 https://e.com", 23), 2 + 1 + 23);
        // URLの文字数が大きくても、その長さの文字列は作らない
        assert_eq!(
            count_length("", "a https://e.com https://f.com", u64::MAX),
            u64::MAX
        );
        assert_eq!(count_length("", "a https://e.com", 0), 2);
    }
}
