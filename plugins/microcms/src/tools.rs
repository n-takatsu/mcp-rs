//! The tools: list, read, draft and edit microCMS content (#841).
//!
//! The names and arguments follow the WordPress tools of mcp-rs (`get_posts`,
//! `get_post`, `create_post`, `update_post`), so that the same instructions
//! work for both. Each request goes to mcp-rs through [`Relay`].

use serde_json::{json, Map, Value};

/// The environment variable in which mcp-rs passes the names of the sites
/// this plugin may use (`api_sites` of the plugin), separated by commas
pub const SITES_ENV_VAR: &str = "MCP_RS_API_SITES";
/// The API to use when a tool is called without `endpoint`
const ENDPOINT_ENV_VAR: &str = "MICROCMS_ENDPOINT";
/// The field that holds the title
const TITLE_FIELD_ENV_VAR: &str = "MICROCMS_TITLE_FIELD";
/// The field that holds the body
const CONTENT_FIELD_ENV_VAR: &str = "MICROCMS_CONTENT_FIELD";

/// microCMS's blog template uses these
const DEFAULT_ENDPOINT: &str = "blogs";
const DEFAULT_TITLE_FIELD: &str = "title";
const DEFAULT_CONTENT_FIELD: &str = "content";

/// The path of microCMS's content API (`https://<service>.microcms.io/api/v1/`)
const API_PATH: &str = "/api/v1";
const DEFAULT_PER_PAGE: u64 = 20;
/// microCMS returns at most 100 items at a time
const MAX_PER_PAGE: u64 = 100;
/// Longest error message from microCMS passed on to the client
const MAX_MESSAGE_CHARS: usize = 300;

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

/// The plugin's settings, from its environment (`env` of `[[plugins]]`)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub sites: Vec<String>,
    pub endpoint: String,
    pub title_field: String,
    pub content_field: String,
}

impl Settings {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let value = |name: &str, default: &str| -> Result<String, String> {
            let value = get(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_string());
            check_name(&value).map_err(|e| format!("{name}: {e}"))?;
            Ok(value)
        };
        let settings = Self {
            sites: get(SITES_ENV_VAR)
                .map(|sites| split_sites(&sites))
                .unwrap_or_default(),
            endpoint: value(ENDPOINT_ENV_VAR, DEFAULT_ENDPOINT)?,
            title_field: value(TITLE_FIELD_ENV_VAR, DEFAULT_TITLE_FIELD)?,
            content_field: value(CONTENT_FIELD_ENV_VAR, DEFAULT_CONTENT_FIELD)?,
        };
        if settings.title_field == settings.content_field {
            return Err(format!(
                "{TITLE_FIELD_ENV_VAR} and {CONTENT_FIELD_ENV_VAR} must be different fields"
            ));
        }
        Ok(settings)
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

/// An API name, a field ID or a content ID: letters, digits, `-` and `_`.
/// They become a part of the path, so nothing else is allowed.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 100 {
        return Err("must be 1 to 100 characters".to_string());
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("may contain only letters, digits, - and _".to_string());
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
    let site = if settings.sites.is_empty() {
        json!({
            "type": "string",
            "description": "The site, one of api_sites of this plugin in mcp-rs's config file (optional when there is only one)"
        })
    } else {
        json!({
            "type": "string",
            "enum": settings.sites,
            "description": "The site, one of api_sites of this plugin in mcp-rs's config file (optional when there is only one)"
        })
    };
    let endpoint = json!({
        "type": "string",
        "description": format!("The API (endpoint) in microCMS, such as 'blogs' or 'news' (optional, default '{}')", settings.endpoint),
        "default": settings.endpoint
    });
    let fields = json!({
        "type": "object",
        "description": format!(
            "Other fields of the API as microCMS takes them, by field ID, e.g. {{\"category\": \"<content ID>\", \"eyecatch\": \"<image URL>\"}} (optional). The title goes in title ('{}') and the body in content ('{}'), not here",
            settings.title_field, settings.content_field
        )
    });
    vec![
        json!({
            "name": "get_posts",
            "title": "List microCMS content",
            "description": "List the content of a microCMS API (list-format), newest first by default. Returns one page and the total. Each item has its ID, title, and its published, last modified and created dates; use get_post with the ID to read one item's fields. Which items are listed (for example, drafts) depends on the permissions of the API key in microCMS.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "site": site.clone(),
                    "endpoint": endpoint.clone(),
                    "search": {
                        "type": "string",
                        "description": "Keyword to search for in the content (optional, microCMS's q)"
                    },
                    "filters": {
                        "type": "string",
                        "description": "microCMS's filters, e.g. 'category[equals]news' (optional)"
                    },
                    "orderby": {
                        "type": "string",
                        "enum": ["date", "modified", "created", "title"],
                        "description": "Sort field (optional, default 'date': the published date; with search and no orderby or order, the best matches first)"
                    },
                    "order": {
                        "type": "string",
                        "enum": ["asc", "desc"],
                        "description": "Sort order (optional, default 'desc')"
                    },
                    "per_page": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_PER_PAGE,
                        "description": format!("Items per page, 1-{MAX_PER_PAGE} (optional, default {DEFAULT_PER_PAGE})")
                    },
                    "page": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Page number, from 1 (optional)"
                    }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "get_post",
            "title": "Read microCMS content",
            "description": "Read one item of a microCMS API by its content ID, with all of its fields as microCMS returns them (the body is HTML for a rich editor field). Use get_posts to find the ID. To read a draft that the API key cannot read, give its draft_key.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "string",
                        "description": "The content ID"
                    },
                    "site": site.clone(),
                    "endpoint": endpoint.clone(),
                    "draft_key": {
                        "type": "string",
                        "description": "The draft key shown in microCMS's admin screen, to read the draft (optional)"
                    }
                },
                "required": ["post_id"],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "create_post",
            "title": "Draft microCMS content",
            "description": "Create an item in a microCMS API as a draft (never published: publish it in microCMS's admin screen after checking it). Returns the new content ID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": format!("The title (the '{}' field)", settings.title_field)
                    },
                    "content": {
                        "type": "string",
                        "description": format!("The body (the '{}' field), as HTML for a rich editor field", settings.content_field)
                    },
                    "fields": fields.clone(),
                    "status": {
                        "type": "string",
                        "enum": ["draft"],
                        "description": "Always 'draft' (optional): the plugin never publishes"
                    },
                    "site": site.clone(),
                    "endpoint": endpoint.clone()
                },
                "required": ["title", "content"],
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
            "name": "update_post",
            "title": "Edit microCMS content",
            "description": "Change fields of an existing item of a microCMS API. Only the fields given are changed. The change is saved as a draft: a published item stays as it is on the site, with the change waiting as its draft, until it is published in microCMS's admin screen. microCMS does not change an item whose publication has ended (closed), but still answers that it succeeded. Returns the content ID and the fields given.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "string",
                        "description": "The content ID"
                    },
                    "title": {
                        "type": "string",
                        "description": format!("New title (the '{}' field, optional)", settings.title_field)
                    },
                    "content": {
                        "type": "string",
                        "description": format!("New body, replacing the whole body (the '{}' field, optional)", settings.content_field)
                    },
                    "fields": fields,
                    "site": site,
                    "endpoint": endpoint
                },
                "required": ["post_id"],
                "additionalProperties": false
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": true,
                "openWorldHint": true
            }
        }),
    ]
}

/// Run the tool `name`. Returns the result to show to the client.
pub fn call(
    name: &str,
    args: &Value,
    settings: &Settings,
    relay: &mut dyn Relay,
) -> Result<Value, ToolError> {
    let empty = Map::new();
    let args = match args {
        Value::Object(args) => args,
        Value::Null => &empty,
        _ => return Err(ToolError::Failed("arguments must be an object".to_string())),
    };
    let tool = Tool {
        args,
        settings,
        relay,
    };
    match name {
        "get_posts" => tool.get_posts(),
        "get_post" => tool.get_post(),
        "create_post" => tool.create_post(),
        "update_post" => tool.update_post(),
        _ => Err(ToolError::Unknown(
            "unknown tool (use get_posts, get_post, create_post or update_post)".to_string(),
        )),
    }
}

struct Tool<'a> {
    args: &'a Map<String, Value>,
    settings: &'a Settings,
    relay: &'a mut dyn Relay,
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

    fn endpoint(&self) -> Result<String, ToolError> {
        let endpoint = self
            .string("endpoint")?
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .unwrap_or(&self.settings.endpoint);
        check_name(endpoint).map_err(|e| ToolError::Failed(format!("endpoint {e}")))?;
        Ok(endpoint.to_string())
    }

    fn post_id(&self) -> Result<String, ToolError> {
        let id = self
            .string("post_id")?
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ToolError::Failed("post_id is required (get_posts lists the IDs)".to_string())
            })?;
        check_name(id).map_err(|e| ToolError::Failed(format!("post_id {e}")))?;
        Ok(id.to_string())
    }

    /// The fields to send: `fields`, then the title and the body
    fn body(&self) -> Result<Map<String, Value>, ToolError> {
        let mut body = match self.args.get("fields") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(fields)) => fields.clone(),
            Some(_) => return Err(ToolError::Failed("fields must be an object".to_string())),
        };
        for key in body.keys() {
            check_name(key).map_err(|e| {
                ToolError::Failed(format!("fields: the field ID '{}' {e}", truncate(key, 64)))
            })?;
            if *key == self.settings.title_field || *key == self.settings.content_field {
                return Err(ToolError::Failed(format!(
                    "fields: give '{key}' as {} instead",
                    if *key == self.settings.title_field {
                        "title"
                    } else {
                        "content"
                    }
                )));
            }
        }
        if let Some(title) = self.string("title")? {
            body.insert(self.settings.title_field.clone(), json!(title));
        }
        if let Some(content) = self.string("content")? {
            body.insert(self.settings.content_field.clone(), json!(content));
        }
        Ok(body)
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
        if let Some(site) = self
            .string("site")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params["site"] = json!(site);
        }
        if let Some(query) = query {
            params["query"] = query;
        }
        if let Some(body) = body {
            params["body"] = body;
        }
        let changes = method != "GET";
        let reply = self.relay.request(params).map_err(|e| {
            ToolError::Failed(match e.status {
                // microCMSは答えたが、その本文を読めなかった。実行されたかは状態による
                Some(status) => format!(
                    "microCMS answered {status}, but mcp-rs could not read the rest of the answer: {}. {}",
                    e.message,
                    match status {
                        _ if !changes => "Try again.",
                        200..=299 => "The request was carried out: check in microCMS's admin screen before trying again.",
                        500..=599 => "It may have been carried out: check in microCMS's admin screen before trying again.",
                        _ => "microCMS refused the request, so nothing was changed.",
                    }
                ),
                None if method == "GET" => {
                    format!("The request through mcp-rs failed: {}", e.message)
                }
                // 送った後（応答を待つ間）に失敗したのかもしれない
                None => format!(
                    "The request through mcp-rs failed: {}. If it reached microCMS, it may have been carried out: check in microCMS's admin screen before trying again.",
                    e.message
                ),
            })
        })?;
        let status = reply.get("status").and_then(Value::as_u64).unwrap_or(0);
        let body = reply.get("body").cloned().unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let message = body
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| match &body {
                    Value::String(text) => text.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                });
            let hint = match status {
                // 5xxでは、microCMSが処理を終えたかは答えだけでは分からない
                500..=599 if changes => {
                    " The request may have been carried out: check in microCMS's admin screen before trying again."
                }
                401 => " Check the API key stored with `mcp-rs api-site-keyring set`.",
                403 => " The API key may not have the permission for this in microCMS.",
                404 => " Check post_id and endpoint (get_posts lists the IDs). A draft needs its draft_key, unless the API key may read all drafts.",
                _ => "",
            };
            return Err(ToolError::Failed(format!(
                "microCMS answered {status}: {}.{hint}",
                truncate(message.trim(), MAX_MESSAGE_CHARS)
            )));
        }
        Ok(body)
    }

    fn get_posts(mut self) -> Result<Value, ToolError> {
        self.only(&[
            "site", "endpoint", "search", "filters", "orderby", "order", "per_page", "page",
        ])?;
        let endpoint = self.endpoint()?;
        let per_page = self
            .integer("per_page", 1, MAX_PER_PAGE)?
            .unwrap_or(DEFAULT_PER_PAGE);
        let page = self.integer("page", 1, 1_000_000)?.unwrap_or(1);
        let title_field = self.settings.title_field.clone();
        let orderby = self.string("orderby")?;
        let search = self
            .string("search")?
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        let field = match orderby.unwrap_or("date") {
            "date" => "publishedAt",
            "modified" => "updatedAt",
            "created" => "createdAt",
            "title" => title_field.as_str(),
            _ => {
                return Err(ToolError::Failed(
                    "orderby must be date, modified, created or title".to_string(),
                ))
            }
        };
        let descending = match self.string("order")?.unwrap_or("desc") {
            "desc" => true,
            "asc" => false,
            _ => return Err(ToolError::Failed("order must be asc or desc".to_string())),
        };
        let mut query = json!({
            "limit": per_page,
            "offset": (page - 1) * per_page,
            "fields": format!("id,{title_field},publishedAt,updatedAt,createdAt"),
        });
        // 検索で並べ方を指定しなければ、microCMSは合う順に並べる
        if search.is_none() || orderby.is_some() || self.args.contains_key("order") {
            query["orders"] = json!(format!("{}{field}", if descending { "-" } else { "" }));
        }
        if let Some(search) = search {
            query["q"] = json!(search);
        }
        if let Some(filters) = self.string("filters")?.filter(|s| !s.trim().is_empty()) {
            query["filters"] = json!(filters);
        }
        let body = self.send("GET", format!("{API_PATH}/{endpoint}"), Some(query), None)?;
        let contents = body
            .get("contents")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ToolError::Failed(format!(
                    "microCMS did not return a list. Is '{endpoint}' a list-format API?"
                ))
            })?;
        let items: Vec<Value> = contents
            .iter()
            .map(|item| {
                let mut summary = Map::new();
                for key in [
                    "id",
                    title_field.as_str(),
                    "publishedAt",
                    "updatedAt",
                    "createdAt",
                ] {
                    if let Some(value) = item.get(key) {
                        let name = if key == title_field { "title" } else { key };
                        summary.insert(name.to_string(), value.clone());
                    }
                }
                Value::Object(summary)
            })
            .collect();
        let total = body.get("totalCount").and_then(Value::as_u64);
        let mut result = json!({
            "endpoint": endpoint,
            "page": page,
            "per_page": per_page,
            "total": total,
            "items": items,
        });
        if total.is_some_and(|total| total > page * per_page) {
            result["next_page"] = json!(page + 1);
        }
        Ok(result)
    }

    fn get_post(mut self) -> Result<Value, ToolError> {
        self.only(&["post_id", "site", "endpoint", "draft_key"])?;
        let endpoint = self.endpoint()?;
        let id = self.post_id()?;
        let query = self
            .string("draft_key")?
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(|key| json!({ "draftKey": key }));
        self.send("GET", format!("{API_PATH}/{endpoint}/{id}"), query, None)
    }

    fn create_post(mut self) -> Result<Value, ToolError> {
        self.only(&["title", "content", "fields", "status", "site", "endpoint"])?;
        // WordPressのcreate_postと同じ`status: "draft"`も受け取る。いつも下書き
        if self
            .string("status")?
            .is_some_and(|status| status != "draft")
        {
            return Err(ToolError::Failed(
                "status can only be draft: publish the content in microCMS's admin screen"
                    .to_string(),
            ));
        }
        let endpoint = self.endpoint()?;
        if self.string("title")?.is_none() || self.string("content")?.is_none() {
            return Err(ToolError::Failed(
                "title and content are required".to_string(),
            ));
        }
        let body = self.body()?;
        // 下書きとして作る（公開は、管理画面で確かめてから）
        let created = self.send(
            "POST",
            format!("{API_PATH}/{endpoint}"),
            Some(json!({ "status": "draft" })),
            Some(Value::Object(body)),
        )?;
        // IDが無ければ、確かめられない。作ったかもしれないので、作り直す前に見てもらう
        let Some(id) = created
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| check_name(id).is_ok())
        else {
            return Err(ToolError::Failed(
                "microCMS answered that it succeeded, but without the ID of the new content. The draft may have been created: check in microCMS's admin screen before trying again.".to_string(),
            ));
        };
        Ok(json!({
            "id": id,
            "endpoint": endpoint,
            "status": "draft",
            "next": "Read it with get_post (with the draft key from microCMS's admin screen if the API key cannot read drafts), and publish it in microCMS's admin screen",
        }))
    }

    fn update_post(mut self) -> Result<Value, ToolError> {
        self.only(&["post_id", "title", "content", "fields", "site", "endpoint"])?;
        let endpoint = self.endpoint()?;
        let id = self.post_id()?;
        let body = self.body()?;
        if body.is_empty() {
            return Err(ToolError::Failed(
                "give at least one of title, content and fields".to_string(),
            ));
        }
        let changed: Vec<String> = body.keys().cloned().collect();
        // 下書きとして保存する（公開中のコンテンツは、公開中のまま変えず、
        // 変更を下書きにする。公開は、管理画面で確かめてから）
        let updated = self.send(
            "PATCH",
            format!("{API_PATH}/{endpoint}/{id}"),
            Some(json!({ "status": "draft" })),
            Some(Value::Object(body)),
        )?;
        Ok(json!({
            "id": updated.get("id").cloned().unwrap_or(json!(id)),
            "endpoint": endpoint,
            "changed": changed,
            "status": "draft",
            "next": "Publish the change in microCMS's admin screen after checking it",
            // microCMSは、公開終了のコンテンツを変えないが、成功と答える
            "note": "microCMS does not change an item whose publication has ended (closed), and answers the same: if this item is closed, the change was not saved",
        }))
    }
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
        Settings::from_env(|name| (name == SITES_ENV_VAR).then(|| "blog".to_string())).unwrap()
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
    fn test_settings_from_env() {
        let settings = settings();
        assert_eq!(settings.sites, ["blog"]);
        assert_eq!(settings.endpoint, "blogs");
        assert_eq!(settings.title_field, "title");
        assert_eq!(settings.content_field, "content");

        let settings = Settings::from_env(|name| match name {
            SITES_ENV_VAR => Some(" a, b ,".to_string()),
            ENDPOINT_ENV_VAR => Some("news".to_string()),
            TITLE_FIELD_ENV_VAR => Some("headline".to_string()),
            CONTENT_FIELD_ENV_VAR => Some("body".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(settings.sites, ["a", "b"]);
        assert_eq!(settings.endpoint, "news");
        assert_eq!(settings.title_field, "headline");
        assert_eq!(settings.content_field, "body");

        let e =
            Settings::from_env(|name| (name == ENDPOINT_ENV_VAR).then(|| "../admin".to_string()))
                .unwrap_err();
        assert!(e.contains(ENDPOINT_ENV_VAR), "{e}");
        let e =
            Settings::from_env(|name| (name == CONTENT_FIELD_ENV_VAR).then(|| "title".to_string()))
                .unwrap_err();
        assert!(e.contains("different"), "{e}");
    }

    #[test]
    fn test_sites_from_initialize() {
        let params = json!({ "capabilities": { "experimental": { "mcp-rs/api": { "sites": ["blog", "news"] } } } });
        assert_eq!(sites_from_initialize(&params).unwrap(), ["blog", "news"]);
        assert!(sites_from_initialize(&json!({ "capabilities": {} })).is_none());
    }

    #[test]
    fn test_definitions_follow_wordpress_names() {
        let tools = definitions(&settings());
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["get_posts", "get_post", "create_post", "update_post"]
        );
        // 読むだけのツールには、読み取り専用の印を付ける（mcp-rsはGETだけを通す）
        for tool in &tools {
            let read_only = tool["annotations"]["readOnlyHint"].as_bool().unwrap();
            assert_eq!(
                read_only,
                tool["name"].as_str().unwrap().starts_with("get_")
            );
        }
        assert_eq!(
            tools[0]["inputSchema"]["properties"]["site"]["enum"],
            json!(["blog"])
        );
    }

    #[test]
    fn test_get_posts() {
        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({
                "contents": [
                    { "id": "abc", "title": "Hello", "publishedAt": "2026-12-01T00:00:00.000Z", "updatedAt": "2026-12-02T00:00:00.000Z", "createdAt": "2026-11-30T00:00:00.000Z", "content": "<p>x</p>" }
                ],
                "totalCount": 45, "offset": 20, "limit": 20
            }),
        )]);
        let result = call(
            "get_posts",
            &json!({ "search": "rust", "page": 2, "orderby": "modified", "order": "asc", "filters": "category[equals]news" }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({
                "method": "GET",
                "path": "/api/v1/blogs",
                "query": {
                    "limit": 20, "offset": 20, "orders": "updatedAt",
                    "fields": "id,title,publishedAt,updatedAt,createdAt",
                    "q": "rust", "filters": "category[equals]news"
                }
            })
        );
        assert_eq!(result["total"], 45);
        assert_eq!(result["next_page"], 3);
        assert_eq!(result["items"][0]["title"], "Hello");
        // 一覧には、本文を入れない
        assert!(result["items"][0].get("content").is_none());
    }

    #[test]
    fn test_get_posts_maps_the_title_field() {
        let settings = Settings::from_env(|name| {
            (name == TITLE_FIELD_ENV_VAR).then(|| "headline".to_string())
        })
        .unwrap();
        let mut relay = FakeRelay::new(vec![ok(
            200,
            json!({ "contents": [{ "id": "a", "headline": "H" }], "totalCount": 1 }),
        )]);
        let result = call(
            "get_posts",
            &json!({ "orderby": "title", "site": "blog", "per_page": 5 }),
            &settings,
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.sent[0]["site"], "blog");
        assert_eq!(relay.sent[0]["query"]["orders"], "-headline");
        assert_eq!(relay.sent[0]["query"]["limit"], 5);
        assert_eq!(result["items"][0]["title"], "H");
        assert!(result.get("next_page").is_none());
    }

    #[test]
    fn test_search_without_order_uses_relevance() {
        let mut relay = FakeRelay::new(vec![ok(200, json!({ "contents": [], "totalCount": 0 }))]);
        call(
            "get_posts",
            &json!({ "search": "rust" }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert!(relay.sent[0]["query"].get("orders").is_none());
        assert_eq!(relay.sent[0]["query"]["q"], "rust");
    }

    #[test]
    fn test_get_post() {
        let mut relay = FakeRelay::new(vec![ok(200, json!({ "id": "abc", "title": "T" }))]);
        let result = call(
            "get_post",
            &json!({ "post_id": "abc", "endpoint": "news", "draft_key": "dk" }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({ "method": "GET", "path": "/api/v1/news/abc", "query": { "draftKey": "dk" } })
        );
        assert_eq!(result["title"], "T");
    }

    #[test]
    fn test_create_post_is_a_draft() {
        let mut relay = FakeRelay::new(vec![ok(201, json!({ "id": "new1" }))]);
        let result = call(
            "create_post",
            &json!({ "title": "T", "content": "<p>c</p>", "fields": { "category": "news" } }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({
                "method": "POST",
                "path": "/api/v1/blogs",
                "query": { "status": "draft" },
                "body": { "title": "T", "content": "<p>c</p>", "category": "news" }
            })
        );
        assert_eq!(result["id"], "new1");
        assert_eq!(result["status"], "draft");

        // WordPressと同じ`status: "draft"`も受け取り、送るのは同じ
        let mut relay = FakeRelay::new(vec![ok(201, json!({ "id": "new2" }))]);
        call(
            "create_post",
            &json!({ "title": "T", "content": "c", "status": "draft" }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.sent[0]["query"], json!({ "status": "draft" }));
        assert!(relay.sent[0]["body"].get("status").is_none());
    }

    #[test]
    fn test_update_post() {
        let mut relay = FakeRelay::new(vec![ok(200, json!({ "id": "abc" }))]);
        let result = call(
            "update_post",
            &json!({ "post_id": "abc", "title": "New" }),
            &settings(),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.sent[0],
            json!({
                "method": "PATCH",
                "path": "/api/v1/blogs/abc",
                "query": { "status": "draft" },
                "body": { "title": "New" }
            })
        );
        assert_eq!(result["changed"], json!(["title"]));
        assert_eq!(result["status"], "draft");
    }

    #[test]
    fn test_refuses_bad_arguments_without_sending() {
        let cases = [
            ("get_post", json!({})),
            ("get_post", json!({ "post_id": "../x" })),
            ("get_post", json!({ "post_id": "a", "endpoint": "a/b" })),
            ("get_posts", json!({ "per_page": 101 })),
            ("get_posts", json!({ "page": 0 })),
            ("get_posts", json!({ "orderby": "random" })),
            ("get_posts", json!({ "limit": 5 })),
            ("create_post", json!({ "title": "T" })),
            (
                "create_post",
                json!({ "title": "T", "content": "c", "fields": { "title": "x" } }),
            ),
            (
                "create_post",
                json!({ "title": "T", "content": "c", "fields": { "a/b": 1 } }),
            ),
            (
                "create_post",
                json!({ "title": "T", "content": "c", "fields": [] }),
            ),
            (
                "create_post",
                json!({ "title": "T", "content": "c", "status": "publish" }),
            ),
            ("update_post", json!({ "post_id": "abc" })),
            (
                "update_post",
                json!({ "post_id": "abc", "status": "publish" }),
            ),
        ];
        for (name, args) in cases {
            let mut relay = FakeRelay::new(vec![]);
            let message = failed(call(name, &args, &settings(), &mut relay));
            assert!(relay.sent.is_empty(), "{name} {args}: {message}");
        }
        let mut relay = FakeRelay::new(vec![]);
        assert!(matches!(
            call("delete_post", &json!({}), &settings(), &mut relay),
            Err(ToolError::Unknown(_))
        ));
    }

    #[test]
    fn test_errors_from_microcms_and_mcp_rs() {
        let mut relay = FakeRelay::new(vec![
            ok(404, json!({ "message": "Content is not found." })),
            ok(
                401,
                json!({ "message": "X-MICROCMS-API-KEY header is invalid." }),
            ),
            Err("api: the site 'shop' is not one of this plugin's api_sites"
                .to_string()
                .into()),
            ok(200, json!({ "id": "abc" })),
            // 作った後に本文を読めなかった、送った後に失敗した、IDが無い
            Err(RelayError {
                message: "could not read the response".to_string(),
                status: Some(201),
            }),
            Err("could not reach the API site 'blog'".to_string().into()),
            ok(201, json!({})),
            // 拒まれた答えの本文を読めなかった、5xx
            Err(RelayError {
                message: "could not read the response".to_string(),
                status: Some(403),
            }),
            ok(503, json!({ "message": "Service Unavailable" })),
        ]);
        let settings = settings();
        let e = failed(call(
            "get_post",
            &json!({ "post_id": "abc" }),
            &settings,
            &mut relay,
        ));
        assert!(
            e.contains("404") && e.contains("not found") && e.contains("get_posts"),
            "{e}"
        );
        let e = failed(call("get_posts", &json!({}), &settings, &mut relay));
        assert!(e.contains("401") && e.contains("api-site-keyring"), "{e}");
        let e = failed(call(
            "get_posts",
            &json!({ "site": "shop" }),
            &settings,
            &mut relay,
        ));
        assert!(
            e.contains("through mcp-rs failed") && !e.contains("admin"),
            "{e}"
        );
        // 一覧でない答え（オブジェクト形式のAPI）
        let e = failed(call("get_posts", &json!({}), &settings, &mut relay));
        assert!(e.contains("list-format"), "{e}");
        let create = json!({ "title": "T", "content": "c" });
        let e = failed(call("create_post", &create, &settings, &mut relay));
        assert!(e.contains("201") && e.contains("was carried out"), "{e}");
        let e = failed(call("create_post", &create, &settings, &mut relay));
        assert!(e.contains("may have been carried out"), "{e}");
        let e = failed(call("create_post", &create, &settings, &mut relay));
        assert!(e.contains("without the ID") && e.contains("admin"), "{e}");
        let e = failed(call("create_post", &create, &settings, &mut relay));
        assert!(
            e.contains("403") && e.contains("nothing was changed"),
            "{e}"
        );
        let e = failed(call("create_post", &create, &settings, &mut relay));
        assert!(
            e.contains("503") && e.contains("may have been carried out"),
            "{e}"
        );
    }

    #[test]
    fn test_truncate() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("あいうえおか", 5), "あいうえお...");
    }
}
