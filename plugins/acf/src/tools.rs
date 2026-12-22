//! The tools: read and change the custom fields of the WordPress plugin
//! Advanced Custom Fields (ACF) on a post, page, custom post type or term
//! (#789).
//!
//! ACF (5.11 and later) adds the fields to WordPress's own REST API, as `acf`
//! in the answers for posts and terms, for the field groups whose "Show in
//! REST API" is turned on. Each request goes to mcp-rs through [`Relay`].

use serde_json::{json, Map, Value};

/// The environment variable in which mcp-rs passes the names of the sites
/// this plugin may use (`wordpress_sites` of the plugin), separated by commas
pub const SITES_ENV_VAR: &str = "MCP_RS_WORDPRESS_SITES";

/// WordPress's REST API
const NAMESPACE: &str = "/wp-json/wp/v2";
/// The most fields changed in one call
const MAX_FIELDS: usize = 50;
/// The largest new values of one call, as JSON
const MAX_VALUES_BYTES: usize = 100_000;
/// The longest field name accepted
const MAX_NAME_CHARS: usize = 200;
/// Longest text from the site passed on to the client
const MAX_MESSAGE_CHARS: usize = 300;
/// The most field names listed in an error
const MAX_LISTED_NAMES: usize = 50;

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
    let kind = json!({
        "type": "string",
        "pattern": "^[a-z0-9_-]{1,64}$",
        "description": "What the ID is of, as the REST API names it: posts (the default), pages, categories, tags, or the REST base of a custom post type or taxonomy (such as book; usually its slug)"
    });
    let id = json!({ "type": "integer", "minimum": 1, "description": "The ID of the post, page or term" });
    vec![
        json!({
            "name": "get_fields",
            "title": "Read the custom fields",
            "description": "Read the ACF (Advanced Custom Fields) fields of a post, page, custom post type item or term: their names and values. Only the fields of the field groups whose \"Show in REST API\" is turned on in ACF are there. Use it to learn the field names before update_fields. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "type": kind,
                    "id": id,
                    "fields": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": MAX_FIELDS,
                        "description": "Only these fields, by name (optional; default all)"
                    },
                    "format": {
                        "type": "string",
                        "enum": ["light", "standard"],
                        "description": "light (the default): the values as they are saved, such as an image's attachment ID, in the form update_fields takes. standard: formatted as the theme gets them, such as an image as an object with its URL and sizes"
                    },
                    "site": site
                },
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "update_fields",
            "title": "Change the custom fields",
            "description": "Change ACF (Advanced Custom Fields) fields of a post, page, custom post type item or term. Give the fields by name with their new values; the other fields are left as they are. Values take the form get_fields returns with format light: text and numbers as they are, an image or file as its attachment ID, a gallery or relationship as an array of IDs, true/false as a boolean, a date as Ymd (such as 20261220), a group as an object of its sub fields, a repeater as an array of rows. A group, repeater or flexible content field is replaced as a whole, so give all of it. null empties a field (for an image or file field, ACF 6.0.4 or later). Only fields that get_fields shows can be changed. On a published post the change shows on the site at once. The result has the values before and after, so a change can be put back (before is read just before the change: if someone else changes the same fields in between, it is not what was overwritten).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "type": kind,
                    "id": id,
                    "fields": {
                        "type": "object",
                        "minProperties": 1,
                        "maxProperties": MAX_FIELDS,
                        "description": "The fields to change: { \"<field name>\": <new value>, ... }"
                    },
                    "site": site
                },
                "required": ["id", "fields"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
    ]
}

/// Run the tool `name`. Returns the result to show to the client.
pub fn call(name: &str, args: &Value, relay: &mut dyn Relay) -> Result<Value, ToolError> {
    let empty = Map::new();
    let args = match args {
        Value::Object(args) => args,
        Value::Null => &empty,
        _ => return Err(ToolError::Failed("arguments must be an object".to_string())),
    };
    let mut tool = Tool { args, relay };
    match name {
        "get_fields" => tool.get_fields(),
        "update_fields" => tool.update_fields(),
        _ => Err(ToolError::Unknown(
            "unknown tool (use get_fields or update_fields)".to_string(),
        )),
    }
}

struct Tool<'a> {
    args: &'a Map<String, Value>,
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

    fn id(&self) -> Result<u64, ToolError> {
        match self.args.get("id").and_then(Value::as_u64) {
            Some(id) if (1..=u32::MAX as u64).contains(&id) => Ok(id),
            _ if self.args.get("id").is_none_or(Value::is_null) => {
                Err(ToolError::Failed("id is required".to_string()))
            }
            _ => Err(ToolError::Failed(
                "id must be an integer of 1 or more".to_string(),
            )),
        }
    }

    /// The REST base (`posts` by default)
    fn kind(&self) -> Result<String, ToolError> {
        let kind = self.string("type")?.unwrap_or("posts");
        let valid = !kind.is_empty()
            && kind.len() <= 64
            && kind
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        if !valid {
            return Err(ToolError::Failed(
                "type must be a REST base such as posts, pages, categories, tags or book (lowercase letters, digits, - and _)"
                    .to_string(),
            ));
        }
        // 利用者は個人情報で、mcp-rsもプラグインからの書き込みを断る
        if kind == "users" {
            return Err(ToolError::Failed(
                "The plugin does not read or change the fields of users".to_string(),
            ));
        }
        Ok(kind.to_string())
    }

    /// Send a request through mcp-rs to `NAMESPACE` + `route`, and return the
    /// body of the answer. A status of 400 or more is an error.
    fn send(
        &mut self,
        method: &str,
        route: &str,
        query: Value,
        body: Option<Value>,
    ) -> Result<Value, ToolError> {
        let mut params =
            json!({ "method": method, "path": format!("{NAMESPACE}{route}"), "query": query });
        if let Some(site) = self
            .string("site")?
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            params["site"] = json!(site);
        }
        if let Some(body) = body {
            params["body"] = body;
        }
        let changes = method != "GET";
        let check = "check with get_fields before trying again";
        let reply = self.relay.request(params).map_err(|e| {
            ToolError::Failed(match e.status {
                // サイトは答えたが、その本文を読めなかった。実行されたかは状態による
                Some(status) => format!(
                    "The site answered {status}, but mcp-rs could not read the rest of the answer: {}. {}",
                    truncate(&e.message, MAX_MESSAGE_CHARS),
                    match status {
                        200..=299 if changes => format!("The fields were changed: {check}."),
                        _ if changes => format!("They may have been changed: {check}."),
                        _ => "Try again.".to_string(),
                    }
                ),
                None if changes => format!(
                    "The request did not go through: {}. If it reached the site, the fields may have been changed: {check}.",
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
        let hint = match (status, code) {
            (404, "rest_no_route") => " The site has no such type in its REST API: check type (the REST base, such as posts, pages or book).".to_string(),
            (404, _) => " Check the ID and type.".to_string(),
            (400, "rest_invalid_param") => " Check the values with get_fields (format light shows the form to give).".to_string(),
            (401 | 403, _) => " The WordPress user of the site in mcp-rs may not be allowed to edit this item.".to_string(),
            (500..=599, _) if changes => format!(" The fields may have been changed: {check}."),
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

    /// The `acf` of the item, from an answer of WordPress
    fn fields_of(&self, body: &Value) -> Result<Map<String, Value>, ToolError> {
        match body.get("acf") {
            Some(Value::Object(fields)) => Ok(fields.clone()),
            // フィールドが無いと、ACFは空の配列を返す
            Some(Value::Array(items)) if items.is_empty() => Ok(Map::new()),
            _ => Err(ToolError::Failed(
                "The site's answer has no ACF fields (acf): ACF 5.11 or later may not be active, its REST API may be turned off (ACF → Settings), or the item may have no field group with \"Show in REST API\" turned on"
                    .to_string(),
            )),
        }
    }

    fn read(&mut self, kind: &str, id: u64, format: &str) -> Result<Map<String, Value>, ToolError> {
        let body = self.send(
            "GET",
            &format!("/{kind}/{id}"),
            json!({ "context": "edit", "_fields": "id,acf", "acf_format": format }),
            None,
        )?;
        self.fields_of(&body)
    }

    fn get_fields(&mut self) -> Result<Value, ToolError> {
        self.only(&["type", "id", "fields", "format", "site"])?;
        let kind = self.kind()?;
        let id = self.id()?;
        let names = match self.args.get("fields") {
            None | Some(Value::Null) => None,
            Some(Value::Array(names)) if names.len() <= MAX_FIELDS => Some(
                names
                    .iter()
                    .map(|n| n.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| {
                        ToolError::Failed("fields must be an array of field names".to_string())
                    })?,
            ),
            Some(_) => {
                return Err(ToolError::Failed(format!(
                    "fields must be an array of at most {MAX_FIELDS} field names"
                )))
            }
        };
        let format = match self.string("format")? {
            None => "light",
            Some("light") => "light",
            Some("standard") => "standard",
            Some(_) => {
                return Err(ToolError::Failed(
                    "format must be light or standard".to_string(),
                ))
            }
        };
        let all = self.read(&kind, id, format)?;
        let mut result = json!({ "type": kind, "id": id, "format": format });
        match names {
            None => {
                if all.is_empty() {
                    result["note"] = json!(no_fields_note());
                }
                result["fields"] = Value::Object(all);
            }
            Some(names) => {
                let mut fields = Map::new();
                let mut missing = Vec::new();
                for name in names {
                    match all.get(&name) {
                        Some(value) => {
                            fields.insert(name, value.clone());
                        }
                        None => missing.push(name),
                    }
                }
                result["fields"] = Value::Object(fields);
                if !missing.is_empty() {
                    result["missing"] = json!(missing);
                    result["note"] = json!(format!(
                        "Some fields are not on this item in the REST API. Its fields: {}",
                        list_names(&all)
                    ));
                }
            }
        }
        Ok(result)
    }

    fn update_fields(&mut self) -> Result<Value, ToolError> {
        self.only(&["type", "id", "fields", "site"])?;
        let kind = self.kind()?;
        let id = self.id()?;
        let fields = match self.args.get("fields") {
            Some(Value::Object(fields)) if !fields.is_empty() => fields.clone(),
            None | Some(Value::Null) => {
                return Err(ToolError::Failed(
                    "fields is required: { \"<field name>\": <new value>, ... }".to_string(),
                ))
            }
            Some(_) => {
                return Err(ToolError::Failed(
                    "fields must be an object of at least one field name and its new value"
                        .to_string(),
                ))
            }
        };
        if fields.len() > MAX_FIELDS {
            return Err(ToolError::Failed(format!(
                "fields can have at most {MAX_FIELDS} fields at a time"
            )));
        }
        if let Some(name) = fields
            .keys()
            .find(|name| name.trim().is_empty() || name.chars().count() > MAX_NAME_CHARS)
        {
            return Err(ToolError::Failed(format!(
                "the field name '{}' is empty or too long",
                truncate(name, 64)
            )));
        }
        if Value::Object(fields.clone()).to_string().len() > MAX_VALUES_BYTES {
            return Err(ToolError::Failed(format!(
                "the new values are larger than {MAX_VALUES_BYTES} bytes as JSON: change fewer fields at a time"
            )));
        }

        // ACFは知らない名前を黙って捨てるので、今あるフィールドだけを受け付ける
        let current = self.read(&kind, id, "light")?;
        let unknown: Vec<&String> = fields
            .keys()
            .filter(|n| !current.contains_key(*n))
            .collect();
        if !unknown.is_empty() {
            return Err(ToolError::Failed(format!(
                "{} {} not on this item in the REST API (check the names with get_fields, and that \"Show in REST API\" is turned on for the field group). Its fields: {}",
                unknown
                    .iter()
                    .map(|n| format!("'{}'", truncate(n, 64)))
                    .collect::<Vec<_>>()
                    .join(", "),
                if unknown.len() == 1 { "is" } else { "are" },
                list_names(&current)
            )));
        }
        let before: Map<String, Value> = fields
            .keys()
            .map(|n| (n.clone(), current.get(n).cloned().unwrap_or(Value::Null)))
            .collect();

        let answer = self.send(
            "POST",
            &format!("/{kind}/{id}"),
            json!({ "_fields": "id,acf", "acf_format": "light" }),
            Some(json!({ "acf": fields })),
        )?;
        let mut result = json!({ "type": kind, "id": id, "before": before });
        match self.fields_of(&answer) {
            Ok(saved) => {
                // 答えに無い名前を null（空にした）と取り違えない
                let after: Map<String, Value> = fields
                    .keys()
                    .filter_map(|n| saved.get(n).map(|v| (n.clone(), v.clone())))
                    .collect();
                let unconfirmed: Vec<&String> =
                    fields.keys().filter(|n| !saved.contains_key(*n)).collect();
                result["after"] = Value::Object(after);
                if !unconfirmed.is_empty() {
                    result["unconfirmed"] = json!(unconfirmed);
                    result["note"] = json!(format!(
                        "WordPress answered that the item was saved, but its answer does not have {}: their values after the change are not known (the field group may no longer be shown in the REST API). Check with get_fields",
                        unconfirmed
                            .iter()
                            .map(|n| format!("'{}'", truncate(n, 64)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            Err(_) => {
                result["after"] = json!({});
                result["unconfirmed"] = json!(fields.keys().collect::<Vec<_>>());
                result["note"] = json!(
                    "WordPress answered that the item was saved, but its answer has no fields to check: their values after the change are not known. Check with get_fields"
                );
            }
        }
        Ok(result)
    }
}

fn no_fields_note() -> &'static str {
    "No ACF fields are shown for this item: in ACF, turn on \"Show in REST API\" in the field group's settings, and check that the group's location rules include this item"
}

/// The names of the fields, for a message
fn list_names(fields: &Map<String, Value>) -> String {
    if fields.is_empty() {
        return format!("none. {}", no_fields_note());
    }
    let mut names: Vec<&str> = fields
        .keys()
        .take(MAX_LISTED_NAMES)
        .map(String::as_str)
        .collect();
    if fields.len() > MAX_LISTED_NAMES {
        names.push("…");
    }
    names.join(", ")
}

/// The message of an error answer of the site (WordPress's `message`, and
/// for invalid values, which values and why)
fn site_message(body: &Value) -> String {
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let params = body
        .get("data")
        .and_then(|d| d.get("params"))
        .and_then(Value::as_object)
        .map(|params| {
            params
                .iter()
                .map(|(name, why)| match why.as_str() {
                    Some(why) => format!("{name}: {why}"),
                    None => format!("{name}: {why}"),
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default();
    let message = match (message.is_empty(), params.is_empty()) {
        (_, true) => message,
        (true, false) => params,
        (false, false) => format!("{message} ({params})"),
    };
    truncate(&message, MAX_MESSAGE_CHARS)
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

    fn post(acf: Value) -> Result<Value, RelayError> {
        ok(json!({ "id": 5, "acf": acf }))
    }

    fn run(name: &str, args: Value, relay: &mut FakeRelay) -> Result<Value, ToolError> {
        call(name, &args, relay)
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
        assert_eq!(names, ["get_fields", "update_fields"]);
        for tool in &tools {
            assert_eq!(
                tool["inputSchema"]["properties"]["site"]["enum"],
                json!(["blog", "shop"])
            );
            let read_only = tool["annotations"]["readOnlyHint"].as_bool().unwrap();
            assert_eq!(read_only, tool["name"] == "get_fields");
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
    fn test_get_fields() {
        let mut relay = FakeRelay::new(vec![post(
            json!({ "subtitle": "Hello", "hero": 12, "rating": 4 }),
        )]);
        let result = run(
            "get_fields",
            json!({ "type": "book", "id": 5, "format": "standard", "site": "blog" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[0],
            json!({ "method": "GET", "path": "/wp-json/wp/v2/book/5", "site": "blog",
                    "query": { "context": "edit", "_fields": "id,acf", "acf_format": "standard" } })
        );
        assert_eq!(result["fields"]["hero"], 12);
        assert!(result.get("note").is_none());

        // 名前で絞る。無い名前は missing に
        let mut relay = FakeRelay::new(vec![post(json!({ "subtitle": "Hello", "hero": 12 }))]);
        let result = run(
            "get_fields",
            json!({ "id": 5, "fields": ["hero", "hero_image"] }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["fields"], json!({ "hero": 12 }));
        assert_eq!(result["missing"], json!(["hero_image"]));
        assert!(result["note"].as_str().unwrap().contains("hero, subtitle"));
        assert_eq!(relay.requests[0]["path"], "/wp-json/wp/v2/posts/5");

        // フィールドが無い（ACFは空の配列を返す）
        let mut relay = FakeRelay::new(vec![post(json!([]))]);
        let result = run("get_fields", json!({ "id": 5 }), &mut relay).unwrap();
        assert_eq!(result["fields"], json!({}));
        assert!(result["note"]
            .as_str()
            .unwrap()
            .contains("Show in REST API"));

        // acf が無い（ACFが無効など）
        let mut relay = FakeRelay::new(vec![ok(json!({ "id": 5 }))]);
        let message = failed(run("get_fields", json!({ "id": 5 }), &mut relay));
        assert!(message.contains("no ACF fields"), "{message}");
    }

    #[test]
    fn test_arguments() {
        let mut relay = FakeRelay::new(vec![]);
        for (args, expected) in [
            (json!({}), "id is required"),
            (json!({ "id": 0 }), "id must be"),
            (json!({ "id": 5, "type": "../users" }), "type must be"),
            (json!({ "id": 5, "type": "Posts" }), "type must be"),
            (json!({ "id": 5, "type": "users" }), "fields of users"),
            (json!({ "id": 5, "format": "raw" }), "format must be"),
            (json!({ "id": 5, "fields": "hero" }), "fields must be"),
            (json!({ "id": 5, "feilds": ["hero"] }), "unknown argument"),
        ] {
            let message = failed(run("get_fields", args.clone(), &mut relay));
            assert!(message.contains(expected), "{args} -> {message}");
        }
        for (args, expected) in [
            (json!({ "id": 5 }), "fields is required"),
            (json!({ "id": 5, "fields": {} }), "at least one"),
            (json!({ "id": 5, "fields": [1] }), "must be an object"),
            (
                json!({ "id": 5, "fields": { " ": 1 } }),
                "empty or too long",
            ),
            (
                json!({ "id": 5, "fields": { "body": "x".repeat(MAX_VALUES_BYTES) } }),
                "larger than",
            ),
        ] {
            let message = failed(run("update_fields", args.clone(), &mut relay));
            assert!(message.contains(expected), "{args} -> {message}");
        }
        let many: Map<String, Value> = (0..51).map(|n| (format!("f{n}"), json!(n))).collect();
        let message = failed(run(
            "update_fields",
            json!({ "id": 5, "fields": many }),
            &mut relay,
        ));
        assert!(message.contains("at most 50"), "{message}");
        assert!(relay.requests.is_empty());
    }

    #[test]
    fn test_update_fields() {
        let mut relay = FakeRelay::new(vec![
            post(json!({ "subtitle": "Old", "hero": 12, "rating": 4 })),
            post(json!({ "subtitle": "New", "hero": null, "rating": 4 })),
        ]);
        let result = run(
            "update_fields",
            json!({ "type": "pages", "id": 5, "fields": { "subtitle": "New", "hero": null } }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[0]["query"],
            json!({ "context": "edit", "_fields": "id,acf", "acf_format": "light" })
        );
        // 変える名前だけを送る
        assert_eq!(
            relay.requests[1],
            json!({ "method": "POST", "path": "/wp-json/wp/v2/pages/5",
                    "query": { "_fields": "id,acf", "acf_format": "light" },
                    "body": { "acf": { "subtitle": "New", "hero": null } } })
        );
        assert_eq!(result["before"], json!({ "subtitle": "Old", "hero": 12 }));
        assert_eq!(result["after"], json!({ "subtitle": "New", "hero": null }));

        // 無い名前は送らない
        let mut relay = FakeRelay::new(vec![post(json!({ "subtitle": "Old" }))]);
        let message = failed(run(
            "update_fields",
            json!({ "id": 5, "fields": { "subtitel": "New" } }),
            &mut relay,
        ));
        assert!(
            message.contains("'subtitel' is not on this item") && message.contains("subtitle"),
            "{message}"
        );
        assert_eq!(relay.requests.len(), 1);

        // 保存の答えに acf が無い
        let mut relay = FakeRelay::new(vec![
            post(json!({ "subtitle": "Old" })),
            ok(json!({ "id": 5 })),
        ]);
        let result = run(
            "update_fields",
            json!({ "id": 5, "fields": { "subtitle": "New" } }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["after"], json!({}));
        assert_eq!(result["unconfirmed"], json!(["subtitle"]));
        assert!(result["note"].as_str().unwrap().contains("get_fields"));

        // 保存の答えに変えた名前が無い：null とせず、確かめられないと言う
        let mut relay = FakeRelay::new(vec![
            post(json!({ "subtitle": "Old", "hero": 12 })),
            post(json!({ "hero": null })),
        ]);
        let result = run(
            "update_fields",
            json!({ "id": 5, "fields": { "subtitle": "New", "hero": null } }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["after"], json!({ "hero": null }));
        assert_eq!(result["unconfirmed"], json!(["subtitle"]));
        let note = result["note"].as_str().unwrap();
        assert!(
            note.contains("'subtitle'") && note.contains("get_fields"),
            "{note}"
        );
    }

    #[test]
    fn test_errors_of_the_site() {
        let mut relay = FakeRelay::new(vec![
            post(json!({ "email": "a@example.com" })),
            Ok(json!({ "status": 400, "body": {
                "code": "rest_invalid_param", "message": "Invalid parameter(s): acf",
                "data": { "status": 400, "params": { "acf": "acf[email] is not a valid email address." } }
            } })),
        ]);
        let message = failed(run(
            "update_fields",
            json!({ "id": 5, "fields": { "email": "nope" } }),
            &mut relay,
        ));
        assert!(
            message.contains("400") && message.contains("not a valid email"),
            "{message}"
        );

        let mut relay = FakeRelay::new(vec![
            Ok(
                json!({ "status": 404, "body": { "code": "rest_no_route", "message": "No route" } }),
            ),
            Ok(
                json!({ "status": 404, "body": { "code": "rest_post_invalid_id", "message": "Invalid post ID." } }),
            ),
            Ok(
                json!({ "status": 403, "body": { "code": "rest_forbidden_context", "message": "Sorry" } }),
            ),
        ]);
        let message = failed(run(
            "get_fields",
            json!({ "id": 5, "type": "bok" }),
            &mut relay,
        ));
        assert!(message.contains("no such type"), "{message}");
        let message = failed(run("get_fields", json!({ "id": 5 }), &mut relay));
        assert!(message.contains("Check the ID"), "{message}");
        let message = failed(run("get_fields", json!({ "id": 5 }), &mut relay));
        assert!(message.contains("may not be allowed"), "{message}");

        // 保存の要求が、答えを読めずに終わった
        let mut relay = FakeRelay::new(vec![
            post(json!({ "subtitle": "Old" })),
            Err(RelayError {
                message: "could not read the answer".to_string(),
                status: Some(200),
            }),
        ]);
        let message = failed(run(
            "update_fields",
            json!({ "id": 5, "fields": { "subtitle": "New" } }),
            &mut relay,
        ));
        assert!(
            message.contains("The fields were changed") && message.contains("get_fields"),
            "{message}"
        );
    }

    #[test]
    fn test_unknown_tool() {
        let mut relay = FakeRelay::new(vec![]);
        assert!(matches!(
            run("delete_fields", json!({}), &mut relay),
            Err(ToolError::Unknown(_))
        ));
    }
}
