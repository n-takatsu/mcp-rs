---
layout: page
title: Privacy Policy
permalink: /docs/privacy/
---

# Privacy Policy

**[Home]({{ site.baseurl }}/) > [Documentation]({{ site.baseurl }}/docs/) > Privacy Policy**

Last updated: January 2, 2027

This policy covers mcp-rs, the program published at [github.com/n-takatsu/mcp-rs](https://github.com/n-takatsu/mcp-rs), however you install it (winget, Scoop, Homebrew, the install script, the Claude Desktop extension, the Docker image, or from source).

## Summary

- mcp-rs runs on your own computer or server. Its developer runs no server that receives your data, and does not collect, see, sell or share it
- mcp-rs has no telemetry, usage statistics, advertising or automatic crash reports
- mcp-rs connects to the sites and services you set up, and to the few others listed below

## What mcp-rs stores on your machine

| Data | Where | How to remove it |
|---|---|---|
| WordPress user names and Application Passwords, database passwords, and API keys for plugins and services, when you choose to keep them in the OS credential store | Windows Credential Manager, macOS Keychain, or the Secret Service on Linux and other Unix | `mcp-rs uninstall`, or the `delete` command of each kind of entry |
| Settings, such as the addresses of your sites. Passwords are in this file only if you write them there | The config file (by default `~/.config/mcp-rs/config.toml`), and the backups mcp-rs makes when it changes the file | Delete the files |
| The log: when mcp-rs started, connections, warnings and errors. It can contain the addresses of your sites and, in HTTP mode, the IP addresses of clients | The `logs` folder. Kept until you delete them, unless you set `log_retention` in `[server]` | Delete the files |
| The audit log: which tool was called, when, on which site or database, by whom (`local`, or the name of the API key or OAuth client), the result, and in HTTP mode the client's IP address. For database tools it includes the SQL statement. Passwords, API keys, access tokens and post content are not recorded, unless they are written in the SQL statement itself | The `audit` folder. By default, up to 100 MB in the current file and 5 older ones | Delete the files, or turn it off with `enabled = false` in `[audit]` |

These files stay on your machine. mcp-rs does not send them anywhere. See [Security]({{ site.baseurl }}/docs/security/) for how they are protected, and [Log files]({{ site.baseurl }}/docs/guides/#log-files) for the folders.

## What mcp-rs sends, and to whom

| To | What | When |
|---|---|---|
| Your WordPress sites | Your user name and Application Password, and the content of the request (such as a post or an image) | When you set up or check mcp-rs, when it starts, and when a tool is called |
| Your databases | Your user name and password, and the query | The same |
| The AI client you connect (such as Claude Desktop) | The results of the tools, such as posts, comments, user names of your site, or rows of your database | When the AI client calls a tool |
| GitHub (`api.github.com`) | A request for the latest version number, with the version of mcp-rs you use | With `mcp-rs check`, and once with `mcp_rs_status` in STDIO mode. Turn it off with `check_updates = false` in `[server]` |
| Google PageSpeed Insights (`www.googleapis.com`) | The address of the page to measure, and your Google API key if you set one | Only when `measure_page_speed` is called. It is off by default |
| Sites that your posts link to | A request for the link, without signing in | Only when `check_external_links` is called. It is off by default |
| The MCP Registry (`registry.modelcontextprotocol.io`, or the one you give) | The words you search for, or the name of the server to add | Only with `mcp-rs plugin search` and `mcp-rs plugin add`, or the same actions on the `mcp-rs plugin ui` page |
| Your OAuth authorization server | Requests for its public settings and keys | Only in HTTP mode, when you set up OAuth |
| Other services you register in `[api_sites]` (such as microCMS or Mastodon) | The API key you registered, and the requests of the plugin | Only when a plugin you added uses them |

As with any connection, the other side can see your IP address. What it does with the data is up to its own privacy policy. In particular, the AI client usually sends the results of the tools to its AI provider: check the client's policy, for example [Anthropic's](https://www.anthropic.com/legal/privacy).

## Plugins

Plugins are separate programs that you choose to add. mcp-rs limits what they can do (see [Plugins]({{ site.baseurl }}/docs/plugins/)), but a plugin made by someone else can send data to other places. Check its own policy before adding it.

## Other people's data

If your site or database holds data about other people, such as comments or customers, you decide what the AI client may read, and you are responsible for handling it under the laws that apply to you.

## Downloads and this website

Downloads come from GitHub, or from the package manager you use, and this website is hosted on GitHub Pages. They may record your IP address, as described in the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) and the package manager's own policy. This website uses no analytics or advertising.

## Changes and contact

Changes to this policy are published on this page, with a new date at the top. The [history of this page](https://github.com/n-takatsu/mcp-rs/commits/main/website/docs/privacy.md) is public.

For questions, open an issue on [GitHub Issues](https://github.com/n-takatsu/mcp-rs/issues). Issues are public, so do not write personal data in them. Report security problems privately, as described in [Security]({{ site.baseurl }}/docs/security/#reporting-a-vulnerability).
