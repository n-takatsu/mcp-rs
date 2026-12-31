---
layout: page
title: API Reference
permalink: /docs/api/
---

## API Reference

Complete API documentation for MCP-RS v0.16.0+ - Multi-database support with MySQL and PostgreSQL.

---

## 📚 API Documentation Sections

### 1. Database Engine API

Comprehensive reference for database engine implementations:

- [📄 Database Engine API]({{ site.baseurl }}/docs/api/database/)
  - Core types (Value, DatabaseError, QueryResult, ExecuteResult)
  - DatabaseEngine trait
  - DatabaseConnection trait
  - PreparedStatement trait
  - Transaction trait with ACID support
  - Isolation levels
  - Error handling

### 2. MCP Protocol API

Standard JSON-RPC 2.0 protocol methods:

- Initialization
- Tools (list, call)
- Resources (list, read)
- Prompts (list, get)
- Error codes

### 3. Integration Guides

Step-by-step guides for each database:

- [PostgreSQL Integration Guide]({{ site.baseurl }}/docs/guides/postgres-integration/)
- MySQL Integration Guide (coming soon)

---

## 🗄️ Supported Database Engines

| Database | Status | Features | Driver | Version |
|----------|--------|----------|--------|---------|
| **MySQL** | ✅ Phase 1 Complete | Transactions, Prepared Statements, JSON | sqlx 0.8 | 5.7+ |
| **PostgreSQL** | ✅ Phase 2 Complete | Transactions, Prepared Statements, JSON, UUID | sqlx 0.8 | 12+ |

---

## Core Data Types Quick Reference

### Value Enum

```rust
pub enum Value {
    Null,                                    // SQL NULL
    Bool(bool),                              // Boolean
    Int(i64),                                // 64-bit integer
    Float(f64),                              // 64-bit float
    String(String),                          // UTF-8 text
    Binary(Vec<u8>),                         // Raw binary
    Json(serde_json::Value),                 // JSON objects/arrays
    DateTime(chrono::DateTime<Utc>),         // UTC timestamp
}

```

### DatabaseError Enum

```rust
pub enum DatabaseError {
    ConnectionFailed(String),
    QueryFailed(String),
    TransactionFailed(String),
    SecurityViolation(String),
    ConfigurationError(String),
    ConfigValidationError(String),
    PoolError(String),
    TimeoutError(String),
    UnsupportedOperation(String),
    ValidationError(String),
}

```

### IsolationLevel Enum

```rust
pub enum IsolationLevel {
    Serializable,       // Highest isolation
    RepeatableRead,     // Prevents dirty/non-repeatable reads
    ReadCommitted,      // Prevents dirty reads
    ReadUncommitted,    // Lowest isolation, fastest
}

```

---

## MCP Protocol Methods

### Initialization

#### `initialize`

Establishes connection and negotiates the protocol version and capabilities.

mcp-rs supports MCP protocol versions `2025-11-25`, `2025-06-18`, and `2024-11-05`. If the client asks for one of them, mcp-rs answers with that version. Otherwise, it answers with `2025-11-25` (the client may then disconnect if it does not support that version). Up to version 0.18.4, mcp-rs always answered with `2024-11-05`, and up to version 0.21.0, it did not support `2025-11-25` (it answered clients asking for it, such as Claude Desktop, with `2025-06-18`).

The version decides which fields mcp-rs sends:

| Field | `2025-11-25` | `2025-06-18` | `2024-11-05` |
|-------|--------------|--------------|--------------|
| `serverInfo` `description`, `websiteUrl`, `icons` (`initialize`) | Sent | Not sent | Not sent |
| Tool `title`, `outputSchema`, `annotations` (`tools/list`) | Sent | Sent | Removed |
| `structuredContent` (`tools/call`) | Sent | Sent | Removed (the same information is in `content`) |
| Resource links and audio in `content` (`tools/call`) | Sent | Sent | Replaced with text |

`icons` (v0.28.0 and later) is the mcp-rs logo as `data:` URIs (PNG 32×32 and 180×180, and SVG), so clients do not fetch it from another site. mcp-rs does not use the other optional features added in `2025-11-25` (tasks, elicitation, sampling with tools). When a tool fails, including when its arguments are invalid, mcp-rs returns a result with `isError: true` and the reason in `content`, as `2025-11-25` recommends, so the model can correct the arguments and try again.

Before `initialize`, mcp-rs uses `2024-11-05`. In STDIO mode, the version applies to the connection. In HTTP mode, a client sends the negotiated version in the `MCP-Protocol-Version` header of each request after `initialize` (Streamable HTTP), and mcp-rs answers that request with the version in the header. If the version is not one mcp-rs supports, it answers with HTTP 400 and a JSON-RPC error with code `-32022` and `data` `{ "supported": [...], "requested": "..." }` (up to v0.27.0, code `-32600`). mcp-rs ignores the header on `initialize` itself, where the version is negotiated in the body. On `/mcp`, requests without the header get `2024-11-05`; on `/ws`, each connection uses the version from its own `initialize`. Up to v0.27.0, an `initialize` from any client changed the version for requests without the header and for every `/ws` connection. Up to version 0.21.0, mcp-rs did not read the header.

In the legacy versions, mcp-rs answers `ping` with an empty result (v0.28.0 and later; up to v0.27.0, `-32601`). When a resource does not exist, `resources/read` returns code `-32002` with `data` `{ "uri": "..." }` (up to v0.27.0, `-32603`).

#### Version 2026-07-28 (without `initialize`)

mcp-rs v0.28.0 and later also accept version `2026-07-28`, which has no `initialize` and no sessions. They accept both forms in the same process (dual-era): a request with the version in `params._meta` is answered statelessly in `2026-07-28`, and an `initialize` starts the legacy form above. Clients that send `initialize` first, such as Claude Desktop, work as before.

- `server/discover` returns the supported versions (`["2026-07-28"]`), the capabilities, and the server information (with `icons`) in `_meta["io.modelcontextprotocol/serverInfo"]`
- Each request carries `io.modelcontextprotocol/protocolVersion` and `io.modelcontextprotocol/clientCapabilities` (an object) in `params._meta`. Without them, mcp-rs answers `-32602`; with a version it does not support, `-32022` with `data.supported` (which also lists the `initialize` versions) and `data.requested`
- Results have `resultType: "complete"` and the server information in `_meta`. `tools/list`, `resources/list`, `resources/templates/list` and `prompts/list` have `ttlMs: 60000` and `cacheScope: "private"` (the lists depend on the API key or token), and `resources/read` and `prompts/get` have `ttlMs: 0`
- `ping` is not part of `2026-07-28` (`-32601`). A missing resource is `-32602`
- HTTP (`/mcp`): send `MCP-Protocol-Version: 2026-07-28`, `Mcp-Method`, and, for `tools/call`, `prompts/get` and `resources/read`, `Mcp-Name` (the tool or prompt name, or the URI; `=?base64?…?=` for values that are not plain ASCII). If a header is missing or does not match the body, mcp-rs answers HTTP 400 with `-32020`. Unknown methods get HTTP 404 with `-32601`, and version or `_meta` errors get HTTP 400. API keys, OAuth scopes and the audit log apply to each request. `/ws` uses only the legacy form

```json
{
  "jsonrpc": "2.0",
  "method": "server/discover",
  "params": {
    "_meta": {
      "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientCapabilities": {}
    }
  },
  "id": 1
}
```

**Request (`initialize`):**

```json
{
  "jsonrpc": "2.0",
  "method": "initialize",
  "params": {
    "protocolVersion": "2025-11-25",
    "capabilities": {
      "roots": { "listChanged": true },
      "sampling": {}
    },
    "clientInfo": {
      "name": "client-name",
      "version": "1.0.0"
    }
  },
  "id": 1
}
```

**Response (`icons` shortened):**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "protocolVersion": "2025-11-25",
    "capabilities": {
      "tools": { "listChanged": true },
      "resources": { "subscribe": false, "listChanged": false }
    },
    "serverInfo": {
      "name": "mcp-rs",
      "version": "0.37.0",
      "description": "Rust implementation of the Model Context Protocol (MCP) server for WordPress and other tools",
      "websiteUrl": "https://n-takatsu.github.io/mcp-rs/",
      "icons": [
        { "src": "data:image/png;base64,...", "mimeType": "image/png", "sizes": ["32x32"] },
        { "src": "data:image/png;base64,...", "mimeType": "image/png", "sizes": ["180x180"] },
        { "src": "data:image/svg+xml;base64,...", "mimeType": "image/svg+xml", "sizes": ["any"] }
      ]
    }
  },
  "id": 1
}
```

---

### Tools

#### `tools/list`

Lists available tools.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "tools/list",
  "id": 2
}
```

**Response:**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "tools": [
      {
        "name": "get_posts",
        "title": "List posts",
        "description": "List WordPress posts (or the posts of an allowed custom post type), published ones by default. ...",
        "inputSchema": {
          "type": "object",
          "properties": {},
          "required": []
        },
        "annotations": {
          "readOnlyHint": true,
          "openWorldHint": false
        }
      }
    ]
  },
  "id": 2
}
```

`annotations` are hints for the client, such as whether to ask before running the tool (versions `2025-06-18` and later). The WordPress tools have them:

- `get_*`, `check_*` and `search_site`: `readOnlyHint: true`
- `create_*` and `upload_media`: `readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: false` (they add new items, and each call adds another one)
- `update_*` (except `update_post_block`), `set_*`, `delete_*`, and `restore_revision`: `readOnlyHint: false`, `destructiveHint: true`, `idempotentHint: true` (they change or delete existing items)
- `update_post_block` and `replace_in_posts`: `readOnlyHint: false`, `destructiveHint: true`, `idempotentHint: false` (calling again can insert the block again, or replace the new text again)
- All WordPress tools: `openWorldHint: false` (they work only with the configured WordPress site)

#### `mcp_rs_status`

mcp-rs always provides the read-only tool `mcp_rs_status` (first in `tools/list`), with or without WordPress and plugins. It returns text such as:

```text
mcp-rs 0.37.0
Mode: stdio
Protocol version: 2025-11-25 (legacy)
Supported protocol versions: 2026-07-28, 2025-11-25, 2025-06-18, 2024-11-05
Update check: 0.37.0 is the latest release
OS: windows (x86_64)
Process ID: 12345
Instance: 12345-20261109T093000
Uptime: 1h 2m 3s
Config file: C:\Users\me\AppData\Roaming\Claude\mcp-rs\mcp-config.toml
Log: C:\Users\me\.mcp-rs\logs\mcp-rs.log.2026-11-09 (exists, 38.2 KB, last write ...)
Audit log: C:\Users\me\AppData\Roaming\Claude\mcp-rs\audit.log
Handlers:
- wordpress: WordPress site https://example.com
- plugin:fs: plugin 'fs' (process, unverified): running, 16 tools; it calls itself 'secure-filesystem-server' 0.2.0
Handlers and plugins that failed to start:
- broken: could not start '...': ...
```

- `Log` is the log file in use. mcp-rs writes the log to `logs` in the folder of the executable, or, when it cannot write there (for example, when installed in `C:\Program Files\MCP-rs`), to the user folder (`%USERPROFILE%\.mcp-rs\logs` on Windows, `$XDG_STATE_HOME/mcp-rs/logs` or `~/.local/state/mcp-rs/logs` elsewhere). `fallback: <reason>` is added only when it could write to neither and used another folder
- The date in the log file name is the local date, and a new file starts at midnight local time (older versions used the UTC date). The times inside the log are also in local time. When a running mcp-rs moves to the next day's file, the new file starts with a `=== mcp-rs … continued at … / pid … / instance … ===` line
- Claude Desktop may start two mcp-rs processes for one entry in `claude_desktop_config.json`. This is how Claude Desktop works, not a problem with your mcp-rs settings. Both processes write to the same log file; each line has `[pid …]` (Windows reuses process IDs, so read it together with the latest `=== mcp-rs … started … / pid … ===` or `continued` line above it with the same `pid`; with two processes, the latest such line of any `pid` may belong to the other one), and startup messages such as the WordPress connection check appear once per process. This is normal
- When the config file still has settings in an old form, `Config file note` lists them and shows the `mcp-rs config migrate` command to update them (v0.37.0 and later; see [Update an older config file]({{ site.baseurl }}/docs/guides/#config-migrate)). Like the other details, it is shown only to callers that may use every tool
- When mcp-rs started without a config file (STDIO mode, v0.30.0 and later), `Config file` says so and how to create one, for example ``none. no config file: run `mcp-rs init` to create C:\Users\me\.config\mcp-rs\config.toml, or pass one with --config <absolute path>, then restart mcp-rs (or the client). Until then, only mcp_rs_status is available``
- Passwords, API keys, tokens, and environment variable values are not included
- In HTTP mode, a caller who is not authenticated (no `auth_enabled` and no `[transport.http.oauth]`) gets the version only, so that file paths are not shown to everyone on the network. Authenticated callers also see `Caller: api_key:<name>` (or `oauth:<client>`)
- It is read-only (`@read_only` allows it when [limiting tools](../security/#limiting-tools-per-api-key-or-token)), and calls are recorded in the audit log

#### `tools/call`

Executes a tool.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "tools/call",
  "params": {
    "name": "create_post",
    "arguments": {
      "title": "My New Post",
      "content": "This is the post content."
    }
  },
  "id": 3
}
```

**Response:**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "content": [
      {
        "type": "text",
        "text": "Created post with ID: 123"
      }
    ],
    "isError": false
  },
  "id": 3
}
```

---

## Resources (MCP)

### `resources/list`

Lists available resources.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "resources/list",
  "id": 4
}
```

**Response:**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "resources": [
      {
        "uri": "wordpress://posts",
        "name": "WordPress Posts",
        "description": "All published WordPress posts",
        "mimeType": "application/json"
      },
      {
        "uri": "wordpress://pages",
        "name": "WordPress Pages",
        "description": "All published WordPress pages",
        "mimeType": "application/json"
      }
    ]
  },
  "id": 4
}
```

#### `resources/templates/list`

Lists resource templates (v0.30.0 and later): URIs with a part to fill in, such as `{id}`. Read the filled-in URI with `resources/read`. Templates follow the same limits as resources.

```json
{
  "jsonrpc": "2.0",
  "result": {
    "resourceTemplates": [
      {
        "uriTemplate": "wordpress://post/{id}",
        "name": "WordPress Post",
        "description": "One post by ID, with its editable source when the credentials allow",
        "mimeType": "application/json"
      }
    ]
  },
  "id": 5
}
```

#### `resources/read`

Reads a resource.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "resources/read",
  "params": {
    "uri": "wordpress://posts"
  },
  "id": 5
}
```

**Response:**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "contents": [
      {
        "uri": "wordpress://posts",
        "mimeType": "application/json",
        "text": "[{\"id\":1,\"title\":\"Sample Post\",\"content\":\"...\"}]"
      }
    ]
  },
  "id": 5
}
```

---

### Prompts

Prompts are ready-made requests that the user picks in the client (for example from the "+" menu in Claude Desktop), v0.30.0 and later. Each one returns a request to the AI as one `user` message; it calls no tools by itself. They ask the AI to confirm with the user before changing anything. The capability is `"prompts": { "listChanged": false }`.

| Prompt | Arguments | Shown when |
|---|---|---|
| `draft_post` | `topic` (required), `notes` | WordPress is configured. Creates the post as a draft only |
| `review_post_seo` | `post_id` (required) | WordPress is configured. Changes the post only after you approve |
| `moderate_comments` | `post_id` | WordPress is configured. Changes comments only after you decide |
| `summarize_table` | `table` (required) | `[database]` is configured. Only reads |

With more than one WordPress site, the WordPress prompts also take `site`. In HTTP mode, a prompt is listed and returned only when the API key or access token may use all the tools it asks the AI to use (for example, `draft_post` needs `create_post`); a denied `prompts/get` is recorded in the audit log. Plugins' prompts are not relayed.

#### `prompts/list`

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "prompts/list",
  "id": 6
}
```

**Response (excerpt):**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "prompts": [
      {
        "name": "review_post_seo",
        "title": "Review a post's SEO",
        "description": "Check a post's title, slug, excerpt, headings and links, and suggest improvements. The post is changed only after you approve",
        "arguments": [
          { "name": "post_id", "description": "ID of the post to review", "required": true }
        ]
      }
    ]
  },
  "id": 6
}
```

#### `prompts/get`

Argument values are strings. An unknown prompt or a missing required argument returns `-32602`.

**Request:**

```json
{
  "jsonrpc": "2.0",
  "method": "prompts/get",
  "params": {
    "name": "review_post_seo",
    "arguments": { "post_id": "123" }
  },
  "id": 7
}
```

**Response (excerpt):**

```json
{
  "jsonrpc": "2.0",
  "result": {
    "description": "Check a post's title, slug, excerpt, headings and links, and suggest improvements. The post is changed only after you approve",
    "messages": [
      {
        "role": "user",
        "content": {
          "type": "text",
          "text": "Review the SEO of post 123 on my WordPress site.\n\n1. Read it with get_post (format \"raw\"). ..."
        }
      }
    ]
  },
  "id": 7
}
```

---

## Error Codes

| Code | Message | Description |
|------|---------|-------------|
| -32700 | Parse error | Invalid JSON |
| -32600 | Invalid Request | Invalid JSON-RPC request |
| -32601 | Method not found | Method doesn't exist |
| -32602 | Invalid params | Invalid method parameters |
| -32603 | Internal error | Internal JSON-RPC error |
| -32000 | Server error | Generic server error |
| -32001 | Invalid tool | Tool not found or invalid |
| -32002 | Tool execution failed | Tool execution error |
| -32003 | Resource not found | Resource URI not found |
| -32004 | Resource read failed | Resource read error |
| -32005 | Configuration error | Configuration validation error |

---

## WordPress Handler API

### Available Tools

#### `get_posts`

Retrieves WordPress posts (published ones by default; `status` lists scheduled posts, drafts and others). `search`, `categories`, `tags`, `author`, `after`, `before`, `orderby`, `order`, `per_page`, and `page` read one page and show the total. See [WordPress](../wordpress/#get_posts).

#### `create_post`

Creates a new WordPress post.

- `title` (string, required)
- `content` (string, required)

#### `get_comments`

Retrieves WordPress comments (approved ones by default).

- `post_id` (number, optional)
- `status` (string, optional): `approve`, `hold`, `spam`, `trash`, or `all`

`create_comment`, `update_comments`, and `delete_item` (with `type` `comment`) reply to, moderate, and delete comments. See [WordPress](../wordpress/#comments).

### Resources

- `wordpress://posts` - All published posts, with their content
- `wordpress://comments` - Approved comments
- `wordpress://categories` - Post categories
- `wordpress://tags` - Post tags

Resource templates (`resources/templates/list`, v0.30.0 and later) read one item by ID:

- `wordpress://post/{id}` - One post, with its editable source when the credentials allow
- `wordpress://page/{id}` - One page
- `wordpress://media/{id}` - One media item

For example, `resources/read` with `"uri": "wordpress://post/123"`. A missing item returns `-32002`. With more than one site, the resources and templates read the default site.

---

## Version Information

- **Current Version**: v0.37.0
- **Phase 1**: MySQL (Complete)
- **Phase 2**: PostgreSQL (Complete)
- **Last Updated**: 2025-11-23

---

## Quick Start

### Database Connection Example

```rust
use mcp_rs::handlers::database::engines::postgresql::PostgreSqlEngine;
use mcp_rs::handlers::database::types::{DatabaseConfig, DatabaseEngine};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = DatabaseConfig {
        engine_type: "postgresql".to_string(),
        host: "localhost".to_string(),
        port: 5432,
        username: "postgres".to_string(),
        password: "password".to_string(),
        database: "myapp".to_string(),
        ..Default::default()
    };

    let engine = PostgreSqlEngine::new(config)?;
    let conn = engine.connect().await?;

    // Execute query
    let stmt = conn.prepare(
        "SELECT * FROM users WHERE age > $1"
    ).await?;

    let result = stmt.query(&[
        Value::Int(18)
    ]).await?;

    for row in result.rows {
        println!("{:?}", row);
    }

    conn.close().await?;
    Ok(())
}

```

---

For more details, see:

- [📄 Database Engine API]({{ site.baseurl }}/docs/api/database/) - Complete API reference
- [📖 PostgreSQL Integration Guide]({{ site.baseurl }}/docs/guides/postgres-integration/) - Setup and usage
- [📖 Implementation Guides](../guides/) - All guides
