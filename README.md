# <img src="website/assets/favicon.svg" alt="" width="36" height="36"> mcp-rs

Run your WordPress site by asking an AI. mcp-rs is an MCP (Model Context Protocol) server that lets Claude, GitHub Copilot and other AI clients work on your site, and read your database if you want.

> 📖 **[English](README.md)** | **[日本語](README.ja.md)**

[![Version](https://img.shields.io/badge/Version-v0.37.0-blue)](https://github.com/n-takatsu/mcp-rs/releases/tag/v0.37.0)
![Implementation](https://img.shields.io/badge/WordPress_Tools-37_Available-green)
![License](https://img.shields.io/badge/License-MIT%2FApache--2.0-green)

For example, you can ask:

- "Draft a post about our new opening hours and schedule it for Monday at 9:00"
- "Replace the old product name in every post. Show me what will change first"
- "Check this draft for broken links and images without alt text before I publish it"

## 🚀 Quick Start

You need a WordPress site served over HTTPS, and an [Application Password](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#setting-up-application-passwords) for it (Users > Profile). To use only a database, no site is needed.

**1. Install** on Windows (x64), macOS (Apple Silicon) or Linux (x64):

```powershell
# Windows (Scoop)
scoop bucket add n-takatsu https://github.com/n-takatsu/scoop-bucket
scoop install n-takatsu/mcp-rs
```

```bash
# macOS and Linux (Homebrew)
brew install n-takatsu/tap/mcp-rs
```

No package manager? Use the [install script](https://n-takatsu.github.io/mcp-rs/docs/guides/#install-script), the [Claude Desktop extension](https://n-takatsu.github.io/mcp-rs/docs/guides/#claude-desktop-extension), or [another way](https://n-takatsu.github.io/mcp-rs/docs/guides/#install).

**2. Set up.** Answer a few questions. It checks the connection, and registers mcp-rs with Claude Desktop, Claude Code and GitHub Copilot (VS Code), asking before each change:

```bash
mcp-rs init
```

**3. Try it.** Restart the AI client, and ask it to list your latest posts. If something does not work, see [Check](https://n-takatsu.github.io/mcp-rs/docs/guides/#check). To remove what `init` set up, run `mcp-rs uninstall`.

## ✨ Why mcp-rs

It covers the everyday work on a WordPress site: posts, pages, media, comments, categories and tags ([all tools](https://n-takatsu.github.io/mcp-rs/docs/wordpress/)). Beyond that:

- **Small, safe edits**: change [one block](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#blocks) without sending the whole post, and preview a [replacement across many posts](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#replace) before applying it
- **Checks before publishing**: [headings, links and alt text](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#post-structure), and [how the post will look on social media](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#before-publishing)
- **Passwords stay out of files**: `mcp-rs init` keeps them in the credential store of your OS ([other ways](https://n-takatsu.github.io/mcp-rs/docs/guides/#credentials))
- **Only the tools you need**: 23 tools by default, so that the AI chooses well. [Turn on more](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#tool-groups) for menus, site settings, page speed and others
- **More than one site, and more than WordPress**: use [several sites](https://n-takatsu.github.io/mcp-rs/docs/wordpress/#sites), a [database](https://n-takatsu.github.io/mcp-rs/docs/database/) (PostgreSQL, MySQL, MariaDB, SQLite, Redis or MongoDB; read-only unless you allow writes), and [other MCP servers](https://n-takatsu.github.io/mcp-rs/docs/plugins/) from one place
- **Ready for a server**: HTTP mode with [API keys or OAuth 2.1, tool limits for each caller, TLS, and an audit log](https://n-takatsu.github.io/mcp-rs/docs/security/)

See it in use: the demo site [redring.jp](https://redring.jp/) (Japanese) is built and updated with mcp-rs.

![mcp-rs architecture: AI clients connect over STDIO or HTTP; mcp-rs checks each call and offers tools for WordPress sites, one database, and plugins](https://raw.githubusercontent.com/n-takatsu/mcp-rs/develop/website/assets/architecture.svg)

## 📚 Documentation

- [Getting Started](https://n-takatsu.github.io/mcp-rs/docs/guides/): installing, the config file, each client, log files
- [WordPress](https://n-takatsu.github.io/mcp-rs/docs/wordpress/), [Database](https://n-takatsu.github.io/mcp-rs/docs/database/), [Plugins](https://n-takatsu.github.io/mcp-rs/docs/plugins/)
- [Security](https://n-takatsu.github.io/mcp-rs/docs/security/), [API Reference](https://n-takatsu.github.io/mcp-rs/docs/api/), [Architecture](https://n-takatsu.github.io/mcp-rs/docs/architecture/)
- [Docker Guide](./docs/DOCKER_GUIDE.md)

## 🤝 Contributing

Bug reports and ideas are welcome in [Issues](https://github.com/n-takatsu/mcp-rs/issues). To build mcp-rs or send a change, see [CONTRIBUTING.md](CONTRIBUTING.md).

## 📄 License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option.
