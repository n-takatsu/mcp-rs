//! The tools: read and change the products, prices and stock of the WordPress
//! plugin WooCommerce (#789).
//!
//! WooCommerce has its own REST API (`/wp-json/wc/v3`). The plugin uses only
//! its products, their variations and the product categories: orders and
//! customers are personal data, and the plugin does not read or change them.
//! Each request goes to mcp-rs through [`Relay`].

use std::cmp::Ordering;

use serde_json::{json, Map, Value};

/// The environment variable in which mcp-rs passes the names of the sites
/// this plugin may use (`wordpress_sites` of the plugin), separated by commas
pub const SITES_ENV_VAR: &str = "MCP_RS_WORDPRESS_SITES";

/// WooCommerce's REST API
const NAMESPACE: &str = "/wp-json/wc/v3";
/// What a list of products shows of each
const LIST_FIELDS: &str = "id,name,sku,type,status,price,regular_price,sale_price,on_sale,manage_stock,stock_quantity,stock_status,categories";
/// What get_product shows
const PRODUCT_FIELDS: &str = "id,name,slug,permalink,sku,type,status,price,regular_price,sale_price,on_sale,date_on_sale_from,date_on_sale_to,manage_stock,stock_quantity,stock_status,backorders,categories,short_description,description,parent_id,variations,attributes,images,date_modified";
/// What get_variations shows of each
const VARIATION_FIELDS: &str = "id,sku,status,price,regular_price,sale_price,on_sale,date_on_sale_from,date_on_sale_to,manage_stock,stock_quantity,stock_status,backorders,attributes";
/// What get_product_categories shows of each
const CATEGORY_FIELDS: &str = "id,name,slug,parent,count";
/// The fields a product's change may have
const PRODUCT_CHANGES: &[&str] = &[
    "name",
    "sku",
    "status",
    "regular_price",
    "sale_price",
    "date_on_sale_from",
    "date_on_sale_to",
    "manage_stock",
    "stock_quantity",
    "stock_status",
    "backorders",
    "short_description",
    "description",
    "categories",
];
/// The fields a variation's change may have
const VARIATION_CHANGES: &[&str] = &[
    "sku",
    "status",
    "regular_price",
    "sale_price",
    "date_on_sale_from",
    "date_on_sale_to",
    "manage_stock",
    "stock_quantity",
    "stock_status",
    "backorders",
];
/// The fields WooCommerce empties on variable and grouped products (their
/// prices are those of the variations or of the grouped products)
const SALE_FIELDS: &[&str] = &[
    "regular_price",
    "sale_price",
    "date_on_sale_from",
    "date_on_sale_to",
];
/// WooCommerce's largest page
const MAX_PER_PAGE: u64 = 100;
const DEFAULT_PER_PAGE: u64 = 20;
/// The longest name and SKU accepted
const MAX_NAME_CHARS: usize = 400;
const MAX_SKU_CHARS: usize = 100;
/// The longest description accepted, in bytes
const MAX_TEXT_BYTES: usize = 100_000;
/// The longest search text accepted
const MAX_SEARCH_CHARS: usize = 200;
/// The most categories of a product
const MAX_CATEGORIES: usize = 50;
/// The largest stock quantity accepted (either way)
const MAX_STOCK: i64 = 1_000_000_000;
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

fn failed<T>(message: impl Into<String>) -> Result<T, ToolError> {
    Err(ToolError::Failed(message.into()))
}

/// The properties of a change, for `inputSchema`
fn change_properties(names: &[&str], variation: bool) -> Map<String, Value> {
    let all = json!({
        "name": { "type": "string", "minLength": 1, "maxLength": MAX_NAME_CHARS, "description": "The product's name" },
        "sku": { "type": "string", "maxLength": MAX_SKU_CHARS, "description": "The SKU (unique in the shop; \"\" removes it)" },
        "status": if variation {
            json!({ "type": "string", "enum": ["publish", "private"], "description": "publish: the variation can be bought. private: it is turned off" })
        } else {
            json!({ "type": "string", "enum": ["draft", "pending", "private", "publish"], "description": "publish shows the product in the shop at once" })
        },
        "regular_price": { "type": ["string", "number"], "description": "The regular price, such as \"1980\" or \"19.99\" (in the shop's currency, without the symbol)" },
        "sale_price": { "type": ["string", "number"], "description": "The sale price, lower than the regular price (\"\" ends the sale)" },
        "date_on_sale_from": { "type": ["string", "null"], "description": "When the sale starts, in the site's time zone: 2026-12-24 (the start of the day) or 2026-12-24T09:00:00. \"\" or null removes it" },
        "date_on_sale_to": { "type": ["string", "null"], "description": "When the sale ends, in the site's time zone: 2026-12-31 (the end of the day) or 2026-12-31T23:59:59. \"\" or null removes it" },
        "manage_stock": { "type": "boolean", "description": "Whether WooCommerce counts the stock" },
        "stock_quantity": { "type": "integer", "minimum": -MAX_STOCK, "maximum": MAX_STOCK, "description": "How many are in stock (manage_stock needs to be on). It is set to this number, not added to" },
        "stock_status": { "type": "string", "enum": ["instock", "outofstock", "onbackorder"], "description": "In stock, out of stock or on backorder, when manage_stock is off (when it is on, WooCommerce sets it from stock_quantity)" },
        "backorders": { "type": "string", "enum": ["no", "notify", "yes"], "description": "Whether it can be ordered when out of stock (manage_stock needs to be on)" },
        "short_description": { "type": "string", "description": "The short description (HTML)" },
        "description": { "type": "string", "description": "The description (HTML)" },
        "categories": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "maxItems": MAX_CATEGORIES, "description": "The IDs of the product's categories (get_product_categories). They replace the current ones" }
    });
    names
        .iter()
        .map(|name| (name.to_string(), all[*name].clone()))
        .collect()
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
    let page = json!({ "type": "integer", "minimum": 1, "description": "The page (from 1)" });
    let per_page = json!({ "type": "integer", "minimum": 1, "maximum": MAX_PER_PAGE, "description": format!("How many on a page ({DEFAULT_PER_PAGE} by default)") });
    let product_id = json!({ "type": "integer", "minimum": 1, "description": "The product's ID (get_products)" });
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });

    let mut create = change_properties(PRODUCT_CHANGES, false);
    create.insert("site".to_string(), site.clone());
    let mut update = change_properties(PRODUCT_CHANGES, false);
    update.insert("id".to_string(), product_id.clone());
    update.insert("site".to_string(), site.clone());
    let mut variation = change_properties(VARIATION_CHANGES, true);
    variation.insert("product_id".to_string(), product_id.clone());
    variation.insert(
        "id".to_string(),
        json!({ "type": "integer", "minimum": 1, "description": "The variation's ID (get_variations)" }),
    );
    variation.insert("site".to_string(), site.clone());

    vec![
        json!({
            "name": "get_products",
            "title": "List the products",
            "description": "List WooCommerce products with their prices and stock: ID, name, SKU, type, status, prices, stock and categories. Narrow it with search, sku, category, status, stock_status, type or on_sale. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "search": { "type": "string", "maxLength": MAX_SEARCH_CHARS, "description": "Words in the name or description" },
                    "sku": { "type": "string", "maxLength": MAX_SKU_CHARS, "description": "The SKU, exactly" },
                    "category": { "type": "integer", "minimum": 1, "description": "A category's ID (get_product_categories)" },
                    "status": { "type": "string", "enum": ["any", "draft", "pending", "private", "publish"], "description": "any (the default) or one status" },
                    "stock_status": { "type": "string", "enum": ["instock", "outofstock", "onbackorder"] },
                    "type": { "type": "string", "enum": ["simple", "variable", "grouped", "external"] },
                    "on_sale": { "type": "boolean", "description": "true: only products on sale" },
                    "orderby": { "type": "string", "enum": ["date", "id", "title", "slug", "modified", "price", "popularity", "rating"], "description": "date (the default)" },
                    "order": { "type": "string", "enum": ["asc", "desc"], "description": "desc (the default)" },
                    "page": page,
                    "per_page": per_page,
                    "site": site
                }
            },
            "annotations": read_only
        }),
        json!({
            "name": "get_product",
            "title": "Read a product",
            "description": "Read one WooCommerce product: its prices, sale dates, stock, categories, descriptions, attributes, images and, for a variable product, the IDs of its variations. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": product_id, "site": site },
                "required": ["id"]
            },
            "annotations": read_only
        }),
        json!({
            "name": "get_variations",
            "title": "List the variations of a product",
            "description": "List the variations of a variable WooCommerce product (such as sizes or colours), with their attributes, prices and stock. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": { "product_id": product_id, "page": page, "per_page": per_page, "site": site },
                "required": ["product_id"]
            },
            "annotations": read_only
        }),
        json!({
            "name": "get_product_categories",
            "title": "List the product categories",
            "description": "List WooCommerce's product categories: ID, name, slug, parent and how many products each has. Use the IDs for category in get_products and for categories in create_product and update_product. Changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "search": { "type": "string", "maxLength": MAX_SEARCH_CHARS, "description": "Words in the name" },
                    "page": page,
                    "per_page": per_page,
                    "site": site
                }
            },
            "annotations": read_only
        }),
        json!({
            "name": "create_product",
            "title": "Add a product",
            "description": "Add a simple WooCommerce product. It is a draft unless status is given, so it does not show in the shop until it is published (update_product with status publish). Prices are text or numbers in the shop's currency, such as \"1980\". Products with variations are not added by this tool.",
            "inputSchema": {
                "type": "object",
                "properties": create,
                "required": ["name"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false }
        }),
        json!({
            "name": "update_product",
            "title": "Change a product",
            "description": "Change some of a WooCommerce product's fields, such as its price, sale, stock, status or descriptions; the others are left as they are. The prices of a variable product are those of its variations: change them with update_variation. On a published product, the change shows in the shop at once. The result has the values before and after, so a change can be put back (before is read just before the change: if someone else, or an order, changes the same fields in between, it is not what was overwritten).",
            "inputSchema": {
                "type": "object",
                "properties": update,
                "required": ["id"]
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
        }),
        json!({
            "name": "update_variation",
            "title": "Change a variation",
            "description": "Change some of the fields of a variation of a variable WooCommerce product, such as its price, sale or stock; the others are left as they are. The result has the values before and after, so a change can be put back (before is read just before the change: if someone else, or an order, changes the same fields in between, it is not what was overwritten).",
            "inputSchema": {
                "type": "object",
                "properties": variation,
                "required": ["product_id", "id"]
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
        _ => return failed("arguments must be an object"),
    };
    let mut tool = Tool { args, relay };
    match name {
        "get_products" => tool.get_products(),
        "get_product" => tool.get_product(),
        "get_variations" => tool.get_variations(),
        "get_product_categories" => tool.get_product_categories(),
        "create_product" => tool.create_product(),
        "update_product" => tool.update_product(),
        "update_variation" => tool.update_variation(),
        _ => Err(ToolError::Unknown(
            "unknown tool (use get_products, get_product, get_variations, get_product_categories, create_product, update_product or update_variation)".to_string(),
        )),
    }
}

/// What to check after a change may have been made
enum Check {
    /// A read: nothing to check
    None,
    /// `check` is how to see whether it was carried out
    Change(&'static str),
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
            return failed(format!(
                "unknown argument '{}' (this tool takes: {})",
                truncate(key, 64),
                allowed.join(", ")
            ));
        }
        Ok(())
    }

    fn string(&self, key: &str) -> Result<Option<&str>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value)),
            Some(_) => failed(format!("{key} must be a string")),
        }
    }

    /// A string of at most `max` characters
    fn text(&self, key: &str, max: usize) -> Result<Option<String>, ToolError> {
        match self.string(key)?.map(str::trim) {
            Some(text) if text.chars().count() > max => {
                failed(format!("{key} must be at most {max} characters"))
            }
            Some("") | None => Ok(None),
            Some(text) => Ok(Some(text.to_string())),
        }
    }

    /// One of `allowed`
    fn choice(&self, key: &str, allowed: &[&str]) -> Result<Option<String>, ToolError> {
        match self.string(key)? {
            None => Ok(None),
            Some(value) if allowed.contains(&value) => Ok(Some(value.to_string())),
            Some(_) => failed(format!("{key} must be one of: {}", allowed.join(", "))),
        }
    }

    fn boolean(&self, key: &str) -> Result<Option<bool>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(value)) => Ok(Some(*value)),
            Some(_) => failed(format!("{key} must be true or false")),
        }
    }

    /// An ID (1 or more)
    fn id_of(&self, key: &str) -> Result<Option<u64>, ToolError> {
        match self.args.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => match value.as_u64() {
                Some(id) if (1..=u32::MAX as u64).contains(&id) => Ok(Some(id)),
                _ => failed(format!("{key} must be an integer of 1 or more")),
            },
        }
    }

    fn required_id(&self, key: &str) -> Result<u64, ToolError> {
        self.id_of(key)?
            .ok_or_else(|| ToolError::Failed(format!("{key} is required")))
    }

    /// `page` and `per_page`, as a query
    fn paging(&self, query: &mut Map<String, Value>) -> Result<(u64, u64), ToolError> {
        let page = self.id_of("page")?.unwrap_or(1);
        let per_page = match self.id_of("per_page")? {
            Some(n) if n > MAX_PER_PAGE => {
                return failed(format!("per_page must be from 1 to {MAX_PER_PAGE}"))
            }
            Some(n) => n,
            None => DEFAULT_PER_PAGE,
        };
        query.insert("page".to_string(), json!(page));
        query.insert("per_page".to_string(), json!(per_page));
        Ok((page, per_page))
    }

    /// Send a request through mcp-rs to `NAMESPACE` + `route`, and return
    /// the answer (status, headers and body). A status of 400 or more is an
    /// error.
    fn send(
        &mut self,
        method: &str,
        route: &str,
        query: Value,
        body: Option<Value>,
        check: Check,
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
        let reply = self.relay.request(params).map_err(|e| {
            let message = truncate(&e.message, MAX_MESSAGE_CHARS);
            ToolError::Failed(match (e.status, &check) {
                // サイトは答えたが、その本文を読めなかった。実行されたかは状態による
                (Some(status @ 200..=299), Check::Change(check)) => format!(
                    "The site answered {status}, but mcp-rs could not read the rest of the answer: {message}. The change was made: {check}."
                ),
                (Some(status), Check::Change(check)) => format!(
                    "The site answered {status}, but mcp-rs could not read the rest of the answer: {message}. The change may have been made: {check}."
                ),
                (Some(status), Check::None) => format!(
                    "The site answered {status}, but mcp-rs could not read the rest of the answer: {message}. Try again."
                ),
                (None, Check::Change(check)) => format!(
                    "The request did not go through: {message}. If it reached the site, the change may have been made: {check}."
                ),
                (None, Check::None) => format!("The request did not go through: {message}"),
            })
        })?;
        let status = reply.get("status").and_then(Value::as_u64).unwrap_or(0);
        if (200..300).contains(&status) {
            return Ok(reply);
        }
        let body = reply.get("body").cloned().unwrap_or(Value::Null);
        let message = site_message(&body);
        let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
        let hint = match (status, code) {
            (404, "rest_no_route") => " WooCommerce may not be active on the site, or its REST API (wc/v3) may be turned off.".to_string(),
            (_, code) if code.ends_with("_invalid_id") => " Check the ID with get_products (or get_variations).".to_string(),
            (404, _) => " Check the ID with get_products (or get_variations).".to_string(),
            (_, "product_invalid_sku") => " The SKU may already be used by another product.".to_string(),
            (401 | 403, _) => " The WordPress user of the site in mcp-rs needs to be allowed to manage products (for example, an Administrator or a Shop manager).".to_string(),
            (500..=599, _) => match check {
                Check::Change(check) => format!(" The change may have been made: {check}."),
                Check::None => String::new(),
            },
            _ => String::new(),
        };
        failed(format!(
            "The site answered {status}{}.{hint}",
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        ))
    }

    /// GET, and return the body
    fn get(&mut self, route: &str, query: Value) -> Result<Value, ToolError> {
        let reply = self.send("GET", route, query, None, Check::None)?;
        Ok(reply.get("body").cloned().unwrap_or(Value::Null))
    }

    /// GET a list, and return it with its total
    fn list(
        &mut self,
        route: &str,
        query: Map<String, Value>,
        name: &str,
        (page, per_page): (u64, u64),
    ) -> Result<Value, ToolError> {
        let reply = self.send("GET", route, Value::Object(query), None, Check::None)?;
        let items =
            match reply.get("body") {
                Some(Value::Array(items)) => items.clone(),
                _ => return failed(
                    "The site's answer is not a list: WooCommerce may not be active on the site",
                ),
            };
        let header = |name: &str| {
            reply
                .get("headers")
                .and_then(|h| h.get(name))
                .and_then(Value::as_str)
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let mut result = json!({ name: items, "page": page, "per_page": per_page });
        if let Some(total) = header("x-wp-total") {
            result["total"] = json!(total);
        }
        if let Some(pages) = header("x-wp-totalpages") {
            result["total_pages"] = json!(pages);
        }
        Ok(result)
    }

    fn get_products(&mut self) -> Result<Value, ToolError> {
        self.only(&[
            "search",
            "sku",
            "category",
            "status",
            "stock_status",
            "type",
            "on_sale",
            "orderby",
            "order",
            "page",
            "per_page",
            "site",
        ])?;
        let mut query = Map::new();
        query.insert("_fields".to_string(), json!(LIST_FIELDS));
        if let Some(search) = self.text("search", MAX_SEARCH_CHARS)? {
            query.insert("search".to_string(), json!(search));
        }
        if let Some(sku) = self.text("sku", MAX_SKU_CHARS)? {
            query.insert("sku".to_string(), json!(sku));
        }
        if let Some(category) = self.id_of("category")? {
            query.insert("category".to_string(), json!(category.to_string()));
        }
        for (key, allowed) in [
            (
                "status",
                &["any", "draft", "pending", "private", "publish"][..],
            ),
            (
                "stock_status",
                &["instock", "outofstock", "onbackorder"][..],
            ),
            ("type", &["simple", "variable", "grouped", "external"][..]),
            (
                "orderby",
                &[
                    "date",
                    "id",
                    "title",
                    "slug",
                    "modified",
                    "price",
                    "popularity",
                    "rating",
                ][..],
            ),
            ("order", &["asc", "desc"][..]),
        ] {
            if let Some(value) = self.choice(key, allowed)? {
                query.insert(key.to_string(), json!(value));
            }
        }
        if let Some(on_sale) = self.boolean("on_sale")? {
            query.insert("on_sale".to_string(), json!(on_sale));
        }
        let paging = self.paging(&mut query)?;
        self.list("/products", query, "products", paging)
    }

    fn get_product(&mut self) -> Result<Value, ToolError> {
        self.only(&["id", "site"])?;
        let id = self.required_id("id")?;
        let mut product = self.get(
            &format!("/products/{id}"),
            json!({ "context": "edit", "_fields": PRODUCT_FIELDS }),
        )?;
        if !product.is_object() {
            return failed(
                "The site's answer is not a product: WooCommerce may not be active on the site",
            );
        }
        if product.get("type").and_then(Value::as_str) == Some("variable") {
            product["note"] = json!(
                "This is a variable product: the prices and stock of each variation are in get_variations"
            );
        }
        Ok(product)
    }

    fn get_variations(&mut self) -> Result<Value, ToolError> {
        self.only(&["product_id", "page", "per_page", "site"])?;
        let product_id = self.required_id("product_id")?;
        let mut query = Map::new();
        query.insert("context".to_string(), json!("edit"));
        query.insert("_fields".to_string(), json!(VARIATION_FIELDS));
        let paging = self.paging(&mut query)?;
        let mut result = self.list(
            &format!("/products/{product_id}/variations"),
            query,
            "variations",
            paging,
        )?;
        result["product_id"] = json!(product_id);
        Ok(result)
    }

    fn get_product_categories(&mut self) -> Result<Value, ToolError> {
        self.only(&["search", "page", "per_page", "site"])?;
        let mut query = Map::new();
        query.insert("_fields".to_string(), json!(CATEGORY_FIELDS));
        if let Some(search) = self.text("search", MAX_SEARCH_CHARS)? {
            query.insert("search".to_string(), json!(search));
        }
        let paging = self.paging(&mut query)?;
        self.list("/products/categories", query, "categories", paging)
    }

    /// The fields to change, checked and in the form WooCommerce takes
    fn changes(&self, names: &[&str], variation: bool) -> Result<Map<String, Value>, ToolError> {
        let mut changes = Map::new();
        for name in names {
            let Some(value) = self.args.get(*name) else {
                continue;
            };
            let value = match *name {
                "name" => match self.text(name, MAX_NAME_CHARS)? {
                    Some(text) => json!(text),
                    None => return failed("name must not be empty"),
                },
                "sku" => match value {
                    Value::String(sku) if sku.trim().chars().count() <= MAX_SKU_CHARS => {
                        json!(sku.trim())
                    }
                    Value::String(_) => {
                        return failed(format!("sku must be at most {MAX_SKU_CHARS} characters"))
                    }
                    _ => return failed("sku must be a string"),
                },
                "status" => {
                    let allowed: &[&str] = if variation {
                        &["publish", "private"]
                    } else {
                        &["draft", "pending", "private", "publish"]
                    };
                    match self.choice(name, allowed)? {
                        Some(status) => json!(status),
                        None => {
                            return failed(format!("status must be one of: {}", allowed.join(", ")))
                        }
                    }
                }
                "regular_price" | "sale_price" => json!(price(name, value)?),
                "date_on_sale_from" => json!(sale_date(name, value, false)?),
                "date_on_sale_to" => json!(sale_date(name, value, true)?),
                "manage_stock" => match value {
                    Value::Bool(manage) => json!(manage),
                    _ => return failed("manage_stock must be true or false"),
                },
                "stock_quantity" => match value.as_i64() {
                    Some(n) if (-MAX_STOCK..=MAX_STOCK).contains(&n) => json!(n),
                    _ => {
                        return failed(format!(
                            "stock_quantity must be an integer from -{MAX_STOCK} to {MAX_STOCK}"
                        ))
                    }
                },
                "stock_status" => {
                    match self.choice(name, &["instock", "outofstock", "onbackorder"])? {
                        Some(status) => json!(status),
                        None => {
                            return failed(
                                "stock_status must be one of: instock, outofstock, onbackorder",
                            )
                        }
                    }
                }
                "backorders" => match self.choice(name, &["no", "notify", "yes"])? {
                    Some(backorders) => json!(backorders),
                    None => return failed("backorders must be one of: no, notify, yes"),
                },
                "short_description" | "description" => match value {
                    Value::String(text) if text.len() <= MAX_TEXT_BYTES => json!(text),
                    Value::String(_) => {
                        return failed(format!("{name} must be at most {MAX_TEXT_BYTES} bytes"))
                    }
                    _ => return failed(format!("{name} must be a string")),
                },
                "categories" => {
                    let ids = value
                        .as_array()
                        .filter(|ids| ids.len() <= MAX_CATEGORIES)
                        .and_then(|ids| {
                            ids.iter()
                                .map(|id| id.as_u64().filter(|id| (1..=u32::MAX as u64).contains(id)))
                                .collect::<Option<Vec<_>>>()
                        })
                        .ok_or_else(|| {
                            ToolError::Failed(format!(
                                "categories must be an array of at most {MAX_CATEGORIES} category IDs"
                            ))
                        })?;
                    json!(ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>())
                }
                _ => unreachable!("not a field of a change: {name}"),
            };
            changes.insert(name.to_string(), value);
        }
        Ok(changes)
    }

    fn create_product(&mut self) -> Result<Value, ToolError> {
        let mut allowed = PRODUCT_CHANGES.to_vec();
        allowed.push("site");
        self.only(&allowed)?;
        let mut product = self.changes(PRODUCT_CHANGES, false)?;
        if !product.contains_key("name") {
            return failed("name is required");
        }
        check_together(&product, &Map::new())?;
        product.insert("type".to_string(), json!("simple"));
        product
            .entry("status".to_string())
            .or_insert_with(|| json!("draft"));
        let reply = self.send(
            "POST",
            "/products",
            json!({ "_fields": LIST_FIELDS.to_string() + ",permalink,date_on_sale_from,date_on_sale_to" }),
            Some(Value::Object(product)),
            Check::Change("check with get_products (search for its name) before trying again, so that it is not added twice"),
        )?;
        let created = reply.get("body").cloned().unwrap_or(Value::Null);
        if created.get("id").and_then(Value::as_u64).is_none() {
            return Ok(json!({
                "created": Value::Null,
                "note": "WordPress answered that the product was added, but its answer has no product: check with get_products (search for its name) before trying again"
            }));
        }
        Ok(json!({ "created": created }))
    }

    fn update_product(&mut self) -> Result<Value, ToolError> {
        let mut allowed = PRODUCT_CHANGES.to_vec();
        allowed.extend(["id", "site"]);
        self.only(&allowed)?;
        let id = self.required_id("id")?;
        let changes = self.changes(PRODUCT_CHANGES, false)?;
        self.update(
            &format!("/products/{id}"),
            changes,
            false,
            "check with get_product before trying again",
        )
        .map(|mut result| {
            result["id"] = json!(id);
            result
        })
    }

    fn update_variation(&mut self) -> Result<Value, ToolError> {
        let mut allowed = VARIATION_CHANGES.to_vec();
        allowed.extend(["product_id", "id", "site"]);
        self.only(&allowed)?;
        let product_id = self.required_id("product_id")?;
        let id = self.required_id("id")?;
        let changes = self.changes(VARIATION_CHANGES, true)?;
        self.update(
            &format!("/products/{product_id}/variations/{id}"),
            changes,
            true,
            "check with get_variations before trying again",
        )
        .map(|mut result| {
            result["product_id"] = json!(product_id);
            result["id"] = json!(id);
            result
        })
    }

    /// Read the item, check the change against it, send it, and return the
    /// values before and after
    fn update(
        &mut self,
        route: &str,
        changes: Map<String, Value>,
        variation: bool,
        check: &'static str,
    ) -> Result<Value, ToolError> {
        if changes.is_empty() {
            return failed(format!(
                "give at least one field to change: {}",
                if variation {
                    VARIATION_CHANGES
                } else {
                    PRODUCT_CHANGES
                }
                .join(", ")
            ));
        }
        // 確かめに使う値と、変える値を読む
        let mut fields: Vec<&str> = vec![
            "id",
            "regular_price",
            "sale_price",
            "date_on_sale_from",
            "date_on_sale_to",
            "manage_stock",
        ];
        if !variation {
            fields.push("type");
        }
        for name in changes.keys() {
            if !fields.contains(&name.as_str()) {
                fields.push(name);
            }
        }
        let current = self.get(
            route,
            json!({ "context": "edit", "_fields": fields.join(",") }),
        )?;
        let Some(current) = current.as_object().filter(|c| c.contains_key("id")) else {
            return failed(
                "The site's answer is not a product: WooCommerce may not be active on the site",
            );
        };
        if let Some(kind @ ("variable" | "grouped")) = current.get("type").and_then(Value::as_str) {
            if let Some(name) = SALE_FIELDS.iter().find(|n| changes.contains_key(**n)) {
                return failed(format!(
                    "This is a {kind} product: WooCommerce does not keep {name} for it. {}",
                    if kind == "variable" {
                        "Change the prices of its variations with update_variation (get_variations lists them)"
                    } else {
                        "Change the prices of the products in the group"
                    }
                ));
            }
        }
        check_together(&changes, current)?;
        let before: Map<String, Value> = changes
            .keys()
            .map(|n| (n.clone(), current.get(n).cloned().unwrap_or(Value::Null)))
            .collect();

        let mut answer_fields = vec!["id"];
        answer_fields.extend(changes.keys().map(String::as_str));
        let answer_fields = answer_fields.join(",");
        let names: Vec<String> = changes.keys().cloned().collect();
        let reply = self.send(
            "PUT",
            route,
            json!({ "_fields": answer_fields }),
            Some(Value::Object(changes)),
            Check::Change(check),
        )?;
        let saved = reply.get("body").and_then(Value::as_object);
        let mut result = json!({ "before": before });
        // 答えに無い名前を、null（空にした）と取り違えない
        let after: Map<String, Value> = names
            .iter()
            .filter_map(|n| saved.and_then(|s| s.get(n)).map(|v| (n.clone(), v.clone())))
            .collect();
        let unconfirmed: Vec<&String> = names.iter().filter(|n| !after.contains_key(*n)).collect();
        if !unconfirmed.is_empty() {
            result["unconfirmed"] = json!(unconfirmed);
            result["note"] = json!(format!(
                "WordPress answered that the change was saved, but its answer does not have {}: their values after the change are not known. Check with {}",
                unconfirmed
                    .iter()
                    .map(|n| format!("'{n}'"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if variation { "get_variations" } else { "get_product" }
            ));
        }
        result["after"] = Value::Object(after);
        Ok(result)
    }
}

/// Check the fields of a change together, with the item's current values
/// (`current`; empty when adding)
fn check_together(
    changes: &Map<String, Value>,
    current: &Map<String, Value>,
) -> Result<(), ToolError> {
    let value = |name: &str| changes.get(name).or_else(|| current.get(name));
    let text = |name: &str| {
        value(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let manage_stock = value("manage_stock")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // A variation whose stock is counted on its product answers "parent"
    let stock_of_parent = value("manage_stock").and_then(Value::as_str) == Some("parent");

    for name in ["stock_quantity", "backorders"] {
        if changes.contains_key(name) && stock_of_parent {
            return failed(format!(
                "{name} is not used for this variation: its stock is counted on its product (manage_stock is \"parent\"). Change the product with update_product, or give manage_stock true to count this variation's stock on its own (that switches it away from the product's stock)"
            ));
        }
        if changes.contains_key(name) && !manage_stock {
            return failed(format!(
                "{name} is used only when WooCommerce counts the stock: give manage_stock true too"
            ));
        }
    }
    if changes.contains_key("stock_status") && manage_stock {
        return failed(
            "WooCommerce sets stock_status from stock_quantity when manage_stock is on: change stock_quantity instead (or give manage_stock false)",
        );
    }

    let regular = text("regular_price");
    let sale = text("sale_price");
    if (changes.contains_key("regular_price") || changes.contains_key("sale_price"))
        && !sale.is_empty()
    {
        match compare_prices(&sale, &regular) {
            Some(Ordering::Less) => {}
            Some(_) => {
                return failed(format!(
                    "the sale price ({sale}) must be lower than the regular price ({regular})"
                ))
            }
            None if regular.is_empty() && changes.contains_key("regular_price") => {
                return failed(
                    "with regular_price empty, the sale price has no regular price: give sale_price \"\" too, or give regular_price a price",
                )
            }
            None if regular.is_empty() => {
                return failed("a sale price needs a regular price: give regular_price too")
            }
            _ => {}
        }
    }

    let from = text("date_on_sale_from");
    let to = text("date_on_sale_to");
    if (changes.contains_key("date_on_sale_from") || changes.contains_key("date_on_sale_to"))
        && !from.is_empty()
        && !to.is_empty()
        && from[..from.len().min(19)] > to[..to.len().min(19)]
    {
        return failed(format!(
            "the sale must start ({from}) before it ends ({to})"
        ));
    }
    Ok(())
}

/// A price in the form WooCommerce keeps it (text such as "19.99"); "" for
/// none
fn price(name: &str, value: &Value) -> Result<String, ToolError> {
    let text = match value {
        Value::String(text) => text.trim().to_string(),
        // serde_json writes small and large numbers with an exponent
        // ("1e-6"): write them out in digits first
        Value::Number(number) => without_exponent(&number.to_string()),
        _ => {
            return failed(format!(
                "{name} must be text or a number, such as \"19.99\""
            ))
        }
    };
    if text.is_empty() {
        return Ok(text);
    }
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text.as_str(), None),
    };
    let digits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_digit())
    };
    if !digits(whole, 12) || fraction.is_some_and(|f| !digits(f, 6)) {
        return failed(format!(
            "{name} must be a price such as \"1980\" or \"19.99\" (digits and one '.', no currency symbol, no separators such as ',', not below 0)"
        ));
    }
    Ok(text)
}

/// A number as serde_json writes it ("1.5e-6", "1e21"), written out in
/// digits ("0.0000015", "1000000000000000000000"); a number without an
/// exponent as it is
fn without_exponent(number: &str) -> String {
    let Some((mantissa, exponent)) = number.split_once(['e', 'E']) else {
        return number.to_string();
    };
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let Ok(exponent) = exponent.trim_start_matches('+').parse::<i64>() else {
        return number.to_string();
    };
    // Far outside what a price can be: leave it to be refused
    if exponent.abs() > 64 {
        return number.to_string();
    }
    let digits = format!("{whole}{fraction}");
    let point = whole.len() as i64 + exponent;
    let (whole, fraction) = if point <= 0 {
        (
            "0".to_string(),
            format!("{}{digits}", "0".repeat(point.unsigned_abs() as usize)),
        )
    } else if point as usize >= digits.len() {
        (
            format!("{digits}{}", "0".repeat(point as usize - digits.len())),
            String::new(),
        )
    } else {
        let (w, f) = digits.split_at(point as usize);
        (w.to_string(), f.to_string())
    };
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        trimmed => trimmed,
    };
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

/// Compare two prices exactly, as decimals (`None` if either is not a price
/// in digits, such as "")
fn compare_prices(a: &str, b: &str) -> Option<Ordering> {
    let parts = |price: &str| -> Option<(String, String)> {
        let (whole, fraction) = price.split_once('.').unwrap_or((price, ""));
        let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(fraction) {
            return None;
        }
        let whole = whole.trim_start_matches('0').to_string();
        Some((whole, fraction.trim_end_matches('0').to_string()))
    };
    let (a_whole, a_fraction) = parts(a)?;
    let (b_whole, b_fraction) = parts(b)?;
    let width = a_fraction.len().max(b_fraction.len());
    Some(
        a_whole
            .len()
            .cmp(&b_whole.len())
            .then_with(|| a_whole.cmp(&b_whole))
            .then_with(|| format!("{a_fraction:0<width$}").cmp(&format!("{b_fraction:0<width$}"))),
    )
}

/// The number of days in a month of a year (`month` is 1 to 12)
fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A sale date in the form WooCommerce takes (`YYYY-MM-DDTHH:MM:SS`, in the
/// site's time zone); "" to remove it. A date alone is the start of the day,
/// or the end of the day for when the sale ends.
fn sale_date(name: &str, value: &Value, end: bool) -> Result<String, ToolError> {
    let text = match value {
        Value::Null => return Ok(String::new()),
        Value::String(text) => text.trim(),
        _ => return failed(format!("{name} must be a date such as 2026-12-24, or null")),
    };
    if text.is_empty() {
        return Ok(String::new());
    }
    let invalid = || {
        ToolError::Failed(format!(
            "{name} must be a date such as 2026-12-24 or a time such as 2026-12-24T09:00:00 (in the site's time zone, without a zone)"
        ))
    };
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let numbers = |s: &str, sep: char, count: usize| -> Option<Vec<u32>> {
        let parts: Vec<&str> = s.split(sep).collect();
        (parts.len() == count
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 4 && p.chars().all(|c| c.is_ascii_digit())))
        .then(|| parts.iter().map(|p| p.parse().unwrap_or(0)).collect())
    };
    let ymd = numbers(date, '-', 3).ok_or_else(invalid)?;
    let widths: Vec<usize> = date.split('-').map(str::len).collect();
    let valid_date = widths == [4, 2, 2]
        && (1970..=2200).contains(&ymd[0])
        && (1..=12).contains(&ymd[1])
        && (1..=days_in_month(ymd[0], ymd[1])).contains(&ymd[2]);
    if !valid_date {
        return Err(invalid());
    }
    let time = match time {
        None if end => "23:59:59".to_string(),
        None => "00:00:00".to_string(),
        Some(time) => {
            let hms = numbers(time, ':', 3)
                .or_else(|| {
                    numbers(time, ':', 2).map(|mut hm| {
                        hm.push(0);
                        hm
                    })
                })
                .ok_or_else(invalid)?;
            let width_ok = time.split(':').all(|p| p.len() == 2);
            if !width_ok || hms[0] > 23 || hms[1] > 59 || hms[2] > 59 {
                return Err(invalid());
            }
            format!("{:02}:{:02}:{:02}", hms[0], hms[1], hms[2])
        }
    };
    Ok(format!("{date}T{time}"))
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

    fn answer(status: u64, body: Value) -> Result<Value, RelayError> {
        Ok(json!({ "status": status, "headers": {}, "body": body }))
    }

    fn run(name: &str, args: Value, relay: &mut FakeRelay) -> Result<Value, ToolError> {
        call(name, &args, relay)
    }

    fn failure(result: Result<Value, ToolError>) -> String {
        match result {
            Err(ToolError::Failed(message)) => message,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn simple(extra: Value) -> Value {
        let mut product = json!({
            "id": 5, "type": "simple", "regular_price": "2000", "sale_price": "",
            "date_on_sale_from": null, "date_on_sale_to": null, "manage_stock": false
        });
        for (k, v) in extra.as_object().unwrap() {
            product[k] = v.clone();
        }
        product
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
                "get_products",
                "get_product",
                "get_variations",
                "get_product_categories",
                "create_product",
                "update_product",
                "update_variation"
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
        // バリエーションは公開・無効だけ
        assert_eq!(
            tools[6]["inputSchema"]["properties"]["status"]["enum"],
            json!(["publish", "private"])
        );
    }

    #[test]
    fn test_sites_from_initialize() {
        let params = json!({ "capabilities": { "experimental": { "mcp-rs/wordpress": { "sites": ["shop"] } } } });
        assert_eq!(
            sites_from_initialize(&params),
            Some(vec!["shop".to_string()])
        );
        assert_eq!(sites_from_initialize(&json!({})), None);
    }

    #[test]
    fn test_get_products() {
        let mut relay = FakeRelay::new(vec![Ok(json!({
            "status": 200,
            "headers": { "x-wp-total": "41", "x-wp-totalpages": "3" },
            "body": [{ "id": 5, "name": "Mug" }]
        }))]);
        let result = run(
            "get_products",
            json!({ "search": " mug ", "category": 9, "stock_status": "instock", "on_sale": true, "per_page": 20, "page": 2, "site": "shop" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[0],
            json!({ "method": "GET", "path": "/wp-json/wc/v3/products", "site": "shop",
                    "query": { "_fields": LIST_FIELDS, "search": "mug", "category": "9",
                               "stock_status": "instock", "on_sale": true, "page": 2, "per_page": 20 } })
        );
        assert_eq!(result["products"][0]["name"], "Mug");
        assert_eq!(result["total"], 41);
        assert_eq!(result["total_pages"], 3);

        for (args, expected) in [
            (json!({ "per_page": 101 }), "per_page must be from 1 to 100"),
            (json!({ "status": "trash" }), "status must be one of"),
            (json!({ "customer": 1 }), "unknown argument 'customer'"),
        ] {
            let mut relay = FakeRelay::new(vec![]);
            let message = failure(run("get_products", args, &mut relay));
            assert!(message.contains(expected), "{message}");
            assert!(relay.requests.is_empty());
        }
    }

    #[test]
    fn test_get_product_and_variations() {
        let mut relay = FakeRelay::new(vec![ok(
            json!({ "id": 5, "type": "variable", "variations": [6, 7] }),
        )]);
        let result = run("get_product", json!({ "id": 5 }), &mut relay).unwrap();
        assert_eq!(relay.requests[0]["path"], "/wp-json/wc/v3/products/5");
        assert_eq!(
            relay.requests[0]["query"],
            json!({ "context": "edit", "_fields": PRODUCT_FIELDS })
        );
        assert!(result["note"].as_str().unwrap().contains("get_variations"));

        let mut relay = FakeRelay::new(vec![ok(json!([{ "id": 6, "regular_price": "1000" }]))]);
        let result = run("get_variations", json!({ "product_id": 5 }), &mut relay).unwrap();
        assert_eq!(
            relay.requests[0]["path"],
            "/wp-json/wc/v3/products/5/variations"
        );
        assert_eq!(relay.requests[0]["query"]["per_page"], DEFAULT_PER_PAGE);
        assert_eq!(result["variations"][0]["id"], 6);
        assert_eq!(result["product_id"], 5);

        let mut relay = FakeRelay::new(vec![ok(json!([{ "id": 9, "name": "Cups" }]))]);
        let result = run(
            "get_product_categories",
            json!({ "search": "cup" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[0]["path"],
            "/wp-json/wc/v3/products/categories"
        );
        assert_eq!(relay.requests[0]["query"]["_fields"], CATEGORY_FIELDS);
        assert_eq!(result["categories"][0]["id"], 9);
    }

    #[test]
    fn test_create_product() {
        let mut relay = FakeRelay::new(vec![answer(
            201,
            json!({ "id": 12, "name": "Mug", "status": "draft" }),
        )]);
        let result = run(
            "create_product",
            json!({ "name": "Mug", "regular_price": 1980, "categories": [9], "manage_stock": true, "stock_quantity": 3 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.requests[0]["method"], "POST");
        assert_eq!(relay.requests[0]["path"], "/wp-json/wc/v3/products");
        assert_eq!(
            relay.requests[0]["body"],
            json!({ "name": "Mug", "regular_price": "1980", "categories": [{ "id": 9 }],
                    "manage_stock": true, "stock_quantity": 3, "type": "simple", "status": "draft" })
        );
        assert_eq!(result["created"]["id"], 12);

        for (args, expected) in [
            (json!({ "regular_price": "10" }), "name is required"),
            (
                json!({ "name": "Mug", "regular_price": "1,980" }),
                "must be a price",
            ),
            (
                json!({ "name": "Mug", "regular_price": "-1" }),
                "must be a price",
            ),
            (
                json!({ "name": "Mug", "sale_price": "500" }),
                "needs a regular price",
            ),
            (
                json!({ "name": "Mug", "regular_price": "", "sale_price": "500" }),
                "give sale_price \"\" too",
            ),
            (
                json!({ "name": "Mug", "regular_price": "500", "sale_price": "500" }),
                "must be lower",
            ),
            (
                json!({ "name": "Mug", "stock_quantity": 3 }),
                "give manage_stock true",
            ),
            (
                json!({ "name": "Mug", "type": "variable" }),
                "unknown argument 'type'",
            ),
        ] {
            let mut relay = FakeRelay::new(vec![]);
            let message = failure(run("create_product", args, &mut relay));
            assert!(message.contains(expected), "{message}");
            assert!(relay.requests.is_empty());
        }

        // 送った後に分からなくなった
        let mut relay = FakeRelay::new(vec![Err(RelayError::from("timed out".to_string()))]);
        let message = failure(run("create_product", json!({ "name": "Mug" }), &mut relay));
        assert!(
            message.contains("may have been made") && message.contains("added twice"),
            "{message}"
        );
    }

    #[test]
    fn test_update_product() {
        let mut relay = FakeRelay::new(vec![
            ok(simple(json!({}))),
            ok(
                json!({ "id": 5, "sale_price": "1500", "date_on_sale_from": "2026-12-24T00:00:00", "date_on_sale_to": "2026-12-31T23:59:59" }),
            ),
        ]);
        let result = run(
            "update_product",
            json!({ "id": 5, "sale_price": "1500", "date_on_sale_from": "2026-12-24", "date_on_sale_to": "2026-12-31" }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(relay.requests[0]["method"], "GET");
        assert_eq!(relay.requests[0]["query"]["context"], "edit");
        assert_eq!(
            relay.requests[1],
            json!({ "method": "PUT", "path": "/wp-json/wc/v3/products/5",
                    "query": { "_fields": "id,date_on_sale_from,date_on_sale_to,sale_price" },
                    "body": { "sale_price": "1500", "date_on_sale_from": "2026-12-24T00:00:00", "date_on_sale_to": "2026-12-31T23:59:59" } })
        );
        assert_eq!(
            result["before"],
            json!({ "sale_price": "", "date_on_sale_from": null, "date_on_sale_to": null })
        );
        assert_eq!(result["after"]["sale_price"], "1500");
        assert!(result.get("unconfirmed").is_none());
        assert_eq!(result["id"], 5);

        // 今の値と合わせて確かめ、送らない
        for (current, args, expected) in [
            (
                simple(json!({})),
                json!({ "id": 5, "sale_price": "2000" }),
                "must be lower",
            ),
            (
                simple(json!({ "sale_price": "1500" })),
                json!({ "id": 5, "regular_price": "1000" }),
                "must be lower",
            ),
            (
                simple(json!({ "sale_price": "1500" })),
                json!({ "id": 5, "regular_price": "" }),
                "give sale_price \"\" too",
            ),
            (
                simple(json!({})),
                json!({ "id": 5, "stock_quantity": 4 }),
                "give manage_stock true",
            ),
            (
                simple(json!({ "manage_stock": true })),
                json!({ "id": 5, "stock_status": "outofstock" }),
                "change stock_quantity instead",
            ),
            (
                simple(json!({ "date_on_sale_to": "2026-12-01T23:59:59" })),
                json!({ "id": 5, "date_on_sale_from": "2026-12-24" }),
                "before it ends",
            ),
            (
                simple(json!({ "type": "variable" })),
                json!({ "id": 5, "regular_price": "100" }),
                "update_variation",
            ),
        ] {
            let mut relay = FakeRelay::new(vec![ok(current)]);
            let message = failure(run("update_product", args, &mut relay));
            assert!(message.contains(expected), "{message}");
            assert_eq!(relay.requests.len(), 1, "{message}");
        }

        // 在庫を数えるようにして、数を入れる
        let mut relay = FakeRelay::new(vec![
            ok(simple(json!({ "stock_quantity": null }))),
            ok(json!({ "id": 5, "manage_stock": true })),
        ]);
        let result = run(
            "update_product",
            json!({ "id": 5, "manage_stock": true, "stock_quantity": 10 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(result["after"], json!({ "manage_stock": true }));
        assert_eq!(result["unconfirmed"], json!(["stock_quantity"]));
        assert!(result["note"].as_str().unwrap().contains("get_product"));

        // 変える値が無い
        let mut relay = FakeRelay::new(vec![]);
        let message = failure(run("update_product", json!({ "id": 5 }), &mut relay));
        assert!(message.contains("at least one field"), "{message}");
    }

    #[test]
    fn test_update_variation() {
        let mut relay = FakeRelay::new(vec![
            ok(
                json!({ "id": 6, "regular_price": "1000", "sale_price": "", "manage_stock": true, "stock_quantity": 2, "date_on_sale_from": null, "date_on_sale_to": null }),
            ),
            ok(json!({ "id": 6, "stock_quantity": 8 })),
        ]);
        let result = run(
            "update_variation",
            json!({ "product_id": 5, "id": 6, "stock_quantity": 8 }),
            &mut relay,
        )
        .unwrap();
        assert_eq!(
            relay.requests[1]["path"],
            "/wp-json/wc/v3/products/5/variations/6"
        );
        assert_eq!(relay.requests[1]["body"], json!({ "stock_quantity": 8 }));
        assert_eq!(result["before"], json!({ "stock_quantity": 2 }));
        assert_eq!(result["after"], json!({ "stock_quantity": 8 }));
        assert_eq!(result["product_id"], 5);

        let mut relay = FakeRelay::new(vec![]);
        let message = failure(run(
            "update_variation",
            json!({ "product_id": 5, "id": 6, "status": "draft" }),
            &mut relay,
        ));
        assert!(message.contains("publish, private"), "{message}");
        let message = failure(run(
            "update_variation",
            json!({ "product_id": 5, "id": 6, "name": "x" }),
            &mut relay,
        ));
        assert!(message.contains("unknown argument 'name'"), "{message}");

        // The stock of the variation is counted on its product
        let mut relay = FakeRelay::new(vec![ok(
            json!({ "id": 6, "regular_price": "1000", "sale_price": "", "manage_stock": "parent", "stock_quantity": null }),
        )]);
        let message = failure(run(
            "update_variation",
            json!({ "product_id": 5, "id": 6, "stock_quantity": 8 }),
            &mut relay,
        ));
        assert!(message.contains("\"parent\""), "{message}");
        assert!(message.contains("update_product"), "{message}");
        assert_eq!(relay.requests.len(), 1);
    }

    #[test]
    fn test_values() {
        assert_eq!(price("p", &json!(19.99)).unwrap(), "19.99");
        assert_eq!(price("p", &json!(" 20 ")).unwrap(), "20");
        assert_eq!(price("p", &json!("")).unwrap(), "");
        // serde_json writes these with an exponent
        assert_eq!(price("p", &json!(0.000001)).unwrap(), "0.000001");
        assert!(price("p", &json!(0.0000015)).is_err());
        assert_eq!(price("p", &json!(1e11)).unwrap(), "100000000000.0");
        assert!(price("p", &json!(1e21)).is_err());
        assert!(price("p", &json!(-1e-6)).is_err());
        assert_eq!(without_exponent("1.5e-6"), "0.0000015");
        assert_eq!(without_exponent("1.25e2"), "125");
        assert_eq!(without_exponent("1.25e1"), "12.5");
        assert_eq!(without_exponent("19.99"), "19.99");

        // Exactly, as decimals
        assert_eq!(
            compare_prices("999999999999.000001", "999999999999.000002"),
            Some(Ordering::Less)
        );
        assert_eq!(compare_prices("19.9", "19.90"), Some(Ordering::Equal));
        assert_eq!(compare_prices("020", "3.5"), Some(Ordering::Greater));
        assert_eq!(compare_prices("0.5", "0"), Some(Ordering::Greater));
        assert_eq!(compare_prices("", "1"), None);
        for bad in [
            json!("1e5"),
            json!("1.2.3"),
            json!("¥100"),
            json!(true),
            json!(".5"),
        ] {
            assert!(price("p", &bad).is_err(), "{bad}");
        }
        assert_eq!(sale_date("d", &json!(null), false).unwrap(), "");
        assert_eq!(
            sale_date("d", &json!("2026-12-24T09:00"), false).unwrap(),
            "2026-12-24T09:00:00"
        );
        assert_eq!(
            sale_date("d", &json!("2026-12-24"), true).unwrap(),
            "2026-12-24T23:59:59"
        );
        assert_eq!(
            sale_date("d", &json!("2028-02-29"), false).unwrap(),
            "2028-02-29T00:00:00"
        );
        for bad in [
            "2026-13-01",
            "2026-12-24T25:00:00",
            "2026-12-24T09:00:00+09:00",
            "24/12/2026",
            "2026-1-1",
            "2026-2-001",
            "2026-02-31",
            "2026-02-29",
            "2026-04-31",
        ] {
            assert!(sale_date("d", &json!(bad), false).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_errors_of_the_site() {
        let cases = [
            (
                answer(
                    404,
                    json!({ "code": "rest_no_route", "message": "No route" }),
                ),
                "WooCommerce may not be active",
            ),
            (
                answer(
                    404,
                    json!({ "code": "woocommerce_rest_product_invalid_id", "message": "Invalid ID." }),
                ),
                "Check the ID",
            ),
            (
                answer(
                    403,
                    json!({ "code": "woocommerce_rest_cannot_view", "message": "Sorry" }),
                ),
                "Shop manager",
            ),
        ];
        for (reply, expected) in cases {
            let mut relay = FakeRelay::new(vec![reply]);
            let message = failure(run("get_product", json!({ "id": 5 }), &mut relay));
            assert!(message.contains(expected), "{message}");
        }

        // 変更の送信の後に失敗した
        let mut relay = FakeRelay::new(vec![
            ok(simple(json!({}))),
            answer(500, json!({ "message": "Error" })),
        ]);
        let message = failure(run(
            "update_product",
            json!({ "id": 5, "name": "New" }),
            &mut relay,
        ));
        assert!(
            message.contains("may have been made: check with get_product"),
            "{message}"
        );
        let mut relay = FakeRelay::new(vec![
            ok(simple(json!({}))),
            Err(RelayError {
                message: "too large".to_string(),
                status: Some(200),
            }),
        ]);
        let message = failure(run(
            "update_product",
            json!({ "id": 5, "name": "New" }),
            &mut relay,
        ));
        assert!(message.contains("The change was made"), "{message}");
        let mut relay = FakeRelay::new(vec![
            ok(simple(json!({}))),
            answer(
                400,
                json!({ "code": "product_invalid_sku", "message": "Invalid or duplicated SKU." }),
            ),
        ]);
        let message = failure(run(
            "update_product",
            json!({ "id": 5, "sku": "A-1" }),
            &mut relay,
        ));
        assert!(message.contains("already be used"), "{message}");
    }

    #[test]
    fn test_unknown_tool() {
        let mut relay = FakeRelay::new(vec![]);
        assert!(matches!(
            run("get_orders", json!({}), &mut relay),
            Err(ToolError::Unknown(_))
        ));
    }
}
