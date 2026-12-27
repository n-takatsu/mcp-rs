# <img src="website/assets/favicon.svg" alt="" width="36" height="36"> mcp-rs

A Rust implementation of a Model Context Protocol (MCP) server that gives AI clients tools for WordPress, databases (PostgreSQL, MySQL, MariaDB, SQLite, Redis, MongoDB), and external MCP plugins.

Ask Claude to draft, schedule, and publish WordPress posts, upload media, or moderate comments. Install it with Scoop or Homebrew, answer a few questions in `mcp-rs init`, and it is registered with Claude Desktop, Claude Code, and GitHub Copilot.

> 📖 **[English](README.md)** | **[日本語](README.ja.md)**

[![Version](https://img.shields.io/badge/Version-v0.35.0-blue)](https://github.com/n-takatsu/mcp-rs/releases/tag/v0.35.0)
[![Rust](https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2FRedRing2020%2FRedRing%2Fdevelop%2Frust-toolchain.toml&query=%24.toolchain.channel&label=rust&logo=rust&color=orange)](rust-toolchain.toml)
![Implementation](https://img.shields.io/badge/WordPress_Tools-37_Available-green)
![License](https://img.shields.io/badge/License-MIT%2FApache--2.0-green)

## Overview

`mcp-rs` is an MCP server written in Rust. MCP clients such as Claude Desktop and Claude Code connect to it over STDIO, and other clients over HTTP. It offers:

- 23 tools by default: 22 for WordPress, through its REST API (posts, pages, custom post types, media, categories, tags and other taxonomies, comments, revisions, site information), and `mcp_rs_status`
- 15 more WordPress tools that you turn on in the config, so that the AI has fewer tools to choose from (menus, reusable blocks and patterns, abilities, plugin REST APIs, links to other sites, page speed, site settings)
- Read-only tools for one PostgreSQL, MySQL, MariaDB, SQLite, Redis, or MongoDB database (writes only when allowed)
- The tools of external MCP servers, started as plugins (child process, Docker container, or Kubernetes Job)
- For HTTP mode: API key or OAuth 2.1 authentication, per-caller tool limits, TLS/mTLS, rate limiting, and an audit log

## 🚀 Key Features

## **Core Capabilities**

- **MCP over JSON-RPC 2.0**: Protocol versions up to 2025-11-25 (with `initialize`), and 2026-07-28 (`server/discover` and per-request `_meta`, over STDIO and HTTP `/mcp`)
- **Transports**: STDIO, and HTTP (with optional WebSocket on `/ws`)
- **Plugins**: Add the tools of any MCP server that speaks STDIO, run as a child process, in a Docker container, or as a Kubernetes Job. See [Plugins](https://n-takatsu.github.io/mcp-rs/docs/plugins/)
- **Configuration**: One TOML file, with `${VAR}` for values from environment variables
- **Status Tool**: `mcp_rs_status` shows the version, config file, log files, and what failed to start

## **WordPress Integration (22 Tools by Default)**

The tools marked with a group name below are not listed by default (from v0.35.0). Add the groups you use to the config, for example `tool_groups = ["menus", "settings"]`, or `["all"]` ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tool-groups)).

- **Posts & Pages Management**: Create, read (full editable source), update, and delete posts and pages, with SEO metadata and scheduling; list revisions and restore one
- **Blocks and Markdown**: Read a post as editor blocks and change one block without sending the whole body; write posts in Markdown, converted to editor blocks
- **Bulk Replace**: Replace a text (an old URL, a product name) in many posts at once, after a dry run that lists the posts to change with up to three places each (applying it also replaces the places not shown)
- **Checking Before Publishing**: Get a draft's preview URL, check the title, description and image that social media will show (`check_post` with `check` `social_preview`), and draft announcements for each platform (the `announce_post` prompt)
- **Abilities API** (group `abilities`, or `abilities` in the config): List and run the abilities that WordPress 6.9 and its plugins offer (`get_abilities`, `get_ability_result`, `run_ability`), such as reading and writing a post's SEO title, meta description and noindex with Yoast SEO, or Rank Math's SEO data. Abilities that change data run only when allowed in `abilities` in the config ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#abilities))
- **Plugin REST APIs** (listed with `rest_namespaces` in the config): Read and change data through the REST API routes that plugins add (`get_rest_data`, `run_rest_request`), such as Redirection's redirects or Rank Math's SEO values. Only the namespaces and methods allowed in `rest_namespaces` in the config are used; by default none ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#plugin-rest-api))
- **Site Search, Plugins and Themes**: Search the published posts, pages and other post types at once (`search_site`), for example to find posts to link to; list the plugins and themes, to know which features the site has (`get_site_info` with `type` `plugins` or `themes`; read-only)
- **Reusable Blocks and Patterns** (group `blocks`): List and read the reusable blocks (synced and unsynced patterns), create one from block markup or Markdown (`get_reusable_blocks`, `create_reusable_block`), and read the block patterns that the theme and plugins offer (`get_block_patterns`)
- **Navigation Menus** (group `menus`): List the menus and their items, and add, rename, move and remove items, for example to put a new page in the header menu (`get_menus`, `create_menu_item`, `update_menu_item`, `delete_item` with `type` `menu_item`)
- **SEO Checks**: Check a post's headings, internal links (broken and redirected ones, and the post each goes to) and images without alt text (`check_post` with `check` `structure`); list the images without alt text (`get_media` with `missing_alt`) and the posts not updated for a long time (`get_posts` with `modified_before`)
- **Links to Other Sites** (group `links_and_speed`): Find the broken and redirected links to other sites in the published posts, post by post (`check_external_links`; only public addresses are requested) ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#external-links))
- **Page Speed** (group `links_and_speed`): Measure how fast a published page of the site loads with Google PageSpeed Insights, and get only the key points: the performance score, Core Web Vitals (lab and real-user data) and the largest opportunities (`measure_page_speed`; an API key is optional) ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#page-speed))
- **Media Management**: Upload with base64 (type, extension, and content validation), list, update metadata, delete, and set featured images. Shrink images and convert them to WebP before upload (`max_width`, `convert_to`)
- **Categories & Tags Management**: Create, update, and delete, with hierarchical categories
- **Comments**: List by status (awaiting moderation, spam and others), approve, mark as spam, reply, and delete; sort many comments awaiting moderation into approved, spam and trash at once (`update_comments`)
- **Site Maintenance**: Run the WordPress Site Health checks (`check_site` with `check` `site_health`), list media that no post seems to use (`get_media` with `unused`; deletes nothing), list the authors with their IDs (`get_site_info` with `type` `users`; no email addresses), and export a post as Markdown with front matter (`get_post` with `format` `markdown`)
- **YouTube & Social Embeds**: Rich media integration with security validation
- **Site Settings** (group `settings`): Read and update site settings and the front page configuration
- **Health Check**: Verify connectivity, authentication, permissions, and media upload capability
- **Custom Post Types**: Products, events and other post types that the site exposes in the REST API, when allowed in `post_types`, with their own taxonomies ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#custom-post-types))
- **Prompts**: Ready-made requests in the client's menu: draft a post, review a post's SEO, moderate comments (and summarize a database table)
- **Claude Desktop Extension**: Install `mcp-rs-<version>.mcpb` from a release and enter the site in Claude Desktop's settings ([docs](https://n-takatsu.github.io/mcp-rs/docs/guides/#claude-desktop-extension)). Listed in the [official MCP Registry](https://registry.modelcontextprotocol.io/v0/servers?search=io.github.n-takatsu/mcp-rs) as `io.github.n-takatsu/mcp-rs`
- **Multiple Sites**: Use several WordPress sites from one mcp-rs; each tool takes a `site` argument ([docs](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#sites))

### Live Demo Site

The `examples/wordpress_site_builder_demo.rs` example builds and updates the public WordPress demo site at [redring.jp](https://redring.jp/). It is a real-world showcase of how mcp-rs can bootstrap a site and organize content in production.

## **Security**

- **Credentials Out of Files**: `mcp-rs init` keeps the WordPress Application Password and the database password in the OS credential store. The WordPress credentials can also be stored encrypted with AES-GCM-256 (PBKDF2 key derivation). Either password can also be read from an environment variable
- **HTTP Mode Authentication**: API keys, or OAuth 2.1 access tokens (JWT) issued by an external authorization server
- **Per-Caller Tool Limits**: Allow each API key or token only the tools it needs (for example `@read_only`)
- **TLS/mTLS**: HTTPS with a minimum TLS version, and optional client certificates
- **Network Policy, Anti-Replay and Intrusion Detection** for the HTTP/WebSocket listener
- **Rate Limiting** of tool calls
- **Audit Logging**: Who called which tool, and the result

## **Database Integration (PostgreSQL, MySQL, MariaDB, SQLite, Redis, MongoDB)**

- **One Section to Connect**: Add `[database]` to the configuration file (`engine = "postgresql"`, or `"mysql"` or `"mariadb"` (v0.25.0 and later), host, database, user, and `password = "${VAR}"`; for SQLite (v0.31.0 and later), `engine = "sqlite"` and the path of the database file; for Redis and MongoDB (v0.31.0 and later), `engine = "redis"` or `"mongodb"`, each with its own read-only tools)
- **Read-Only by Default**: `execute_query` (one SELECT, run in a read-only transaction that is rolled back), `explain_query` (the plan of a SELECT, without running it; v0.31.0 and later), and `get_schema`
- **Writes Only When Allowed**: `execute_command` (one INSERT, UPDATE, or DELETE) is offered only with `allow_write = true`
- **Bound Parameters**: `$1`, `$2`, … (PostgreSQL) or `?` (MySQL, MariaDB, SQLite) are bound, never inserted into the SQL text, and strings are converted to the column's type
- **Limits**: Rows per result (1,000), time per statement (30 s), and connections (5) by default
- **Audit Logging**: Each call is recorded with its SQL; parameter values are not

Connect with a read-only database role. See the [Database Integration Guide](https://n-takatsu.github.io/mcp-rs/docs/database/).

## 🚀 Quick Start

To use WordPress, you need a site with Application Passwords (Users > Profile > Application Passwords) that mcp-rs can reach over HTTPS. To use only a database (PostgreSQL, MySQL or MariaDB), no WordPress site is needed: answer 2, "A database", to the first question of `mcp-rs init`. Rust is not needed: each release from v0.25.0 has ready-built mcp-rs for Windows (x64), macOS (Apple Silicon), and Linux (x64).

**1. Install** with a package manager (from v0.29.0). It installs the release's ready-built mcp-rs, and updates it with your other packages (`scoop update`, `brew upgrade`):

```powershell
# Windows (Scoop)
scoop bucket add n-takatsu https://github.com/n-takatsu/scoop-bucket
scoop install n-takatsu/mcp-rs
```

```bash
# macOS (Apple Silicon) and Linux (x64) (Homebrew)
brew install n-takatsu/tap/mcp-rs
```

Or with the install script (from v0.26.0). It downloads the latest release, checks its SHA256, and puts mcp-rs in `~/.mcp-rs/bin` (`%USERPROFILE%\.mcp-rs\bin` on Windows), without administrator rights or changing anything else. Run it again to update:

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/n-takatsu/mcp-rs/main/install/install.ps1 | iex
```

```bash
# macOS (Apple Silicon) and Linux (x64)
curl -fsSL https://raw.githubusercontent.com/n-takatsu/mcp-rs/main/install/install.sh | sh
```

**2. Set up.** Run `mcp-rs init` (the install script offers to run it). It asks for the site URL, the username and the Application Password (kept in the OS credential store, not in a file; it can also set up a database, with or without WordPress; for a database only, it skips the WordPress questions), writes the config file (`~/.config/mcp-rs/config.toml`), checks the connection and sign-in, and registers mcp-rs with Claude Desktop, Claude Code and GitHub Copilot (VS Code), asking before each change:

```bash
mcp-rs init
# Installed with the script: ~/.mcp-rs/bin/mcp-rs init
# (Windows: & "$env:USERPROFILE\.mcp-rs\bin\mcp-rs.exe" init)
```

**3. Check.** Restart the client as `init` shows, then ask it to call the `mcp_rs_status` tool. It shows the version, the config file in use, where the logs are written, anything that failed to start, and whether a newer version is out. `mcp-rs check --config <path>` checks a config file without a client.

To remove what `init` set up (the client registrations, the credential store entries, and optionally the config file), run `mcp-rs uninstall`. It asks before each change, and shows how to remove mcp-rs itself for the way you installed it.

The [Getting Started guide](https://n-takatsu.github.io/mcp-rs/docs/guides/) covers the rest: reading the install script before running it, installing by hand or from source, setting up each client by hand, the config file, where the logs are, and what to check when a client cannot find the tools.

## 🏗️ Architecture

![mcp-rs architecture: AI clients connect over STDIO or HTTP; mcp-rs checks each call and offers tools for WordPress sites, one database, and plugins](https://raw.githubusercontent.com/n-takatsu/mcp-rs/develop/website/assets/architecture.svg)

## 📚 Documentation

The documentation site is at [n-takatsu.github.io/mcp-rs](https://n-takatsu.github.io/mcp-rs/docs/):

- [Getting Started](https://n-takatsu.github.io/mcp-rs/docs/guides/) (installing, setting up each client, log files)
- [WordPress](https://n-takatsu.github.io/mcp-rs/docs/wordpress/)
- [Database (PostgreSQL, MySQL, MariaDB, SQLite, Redis, MongoDB)](https://n-takatsu.github.io/mcp-rs/docs/database/)
- [Plugins](https://n-takatsu.github.io/mcp-rs/docs/plugins/)
- [Security](https://n-takatsu.github.io/mcp-rs/docs/security/) (HTTP authentication, tool limits, TLS, audit log)
- [API Reference](https://n-takatsu.github.io/mcp-rs/docs/api/) (`mcp_rs_status` and the MCP methods)
- [Architecture](https://n-takatsu.github.io/mcp-rs/docs/architecture/)
- [Claude Desktop Integration](./project-docs/CLAUDE_DESKTOP_INTEGRATION.md) (Japanese)
- [Claude Code Integration](./project-docs/CLAUDE_CODE_INTEGRATION.md) (Japanese)
- [Docker Guide](./docs/DOCKER_GUIDE.md)

## 🛠️ Development

## Building from Source

```bash

## Development build

cargo build

## Production build with optimizations

cargo build --release

## Run tests

cargo test

## Run with specific configuration

cargo run -- --config configs/development/http-transport.toml
```

## Code Examples

Examples are in the `examples/` directory. For example, `cargo run --example wordpress_api_test` checks the connection to the WordPress site given by `WORDPRESS_URL`. When `WORDPRESS_USERNAME` and `WORDPRESS_PASSWORD` are also set, it checks the login and creates a draft post.

## Testing

```bash

## Run all tests

cargo test

## Run with output

cargo test -- --nocapture  # Show test output (no-capture flag) # cSpell:ignore nocapture

## Run specific test module

cargo test wordpress_api
```

## 🤝 Contributing

We welcome contributions! Please see [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

1. Fork the repository
2. Create a feature branch (`git checkout -b feature/amazing-feature`)
3. Commit your changes (`git commit -m 'Add some amazing feature'`)
4. Push to the branch (`git push origin feature/amazing-feature`)
5. Open a Pull Request

## 📄 License

This project is dual-licensed under:

- [MIT License](LICENSE-MIT)
- [Apache License 2.0](LICENSE-APACHE)

You may choose either license at your option.

## 🙏 Acknowledgments

- [Model Context Protocol](https://modelcontextprotocol.io/) by Anthropic
- [WordPress REST API](https://developer.wordpress.org/rest-api/)
- The Rust community for excellent tooling and libraries

## 📞 Support

- 📖 [Documentation](./docs/)
- 🐛 [Issue Tracker](https://github.com/n-takatsu/mcp-rs/issues)

---

Built with ❤️ in Rust 🦀
