---
layout: page
title: Plugins
permalink: /docs/plugins/
---

# Plugins

**[Home]({{ site.baseurl }}/) > [Documentation]({{ site.baseurl }}/docs/) > Plugins**

A plugin is a separate MCP server that mcp-rs starts as a child process, inside a Docker container, or as a Kubernetes Job. mcp-rs connects to it as an MCP client and offers its tools alongside the built-in ones. Plugins can be written in any language, as long as they speak MCP over standard input/output.

> **Isolation.** A plugin started as a child process runs with your user's permissions. mcp-rs does not restrict which files or network addresses it can reach, so use child processes only for plugins you trust. To limit what a plugin can reach, [run it in a container](#running-a-plugin-in-a-container) or [on Kubernetes](#running-a-plugin-on-kubernetes) (v0.19.0 and later).

Plugins work in both STDIO mode (for example, Claude Desktop and Claude Code) and HTTP mode (v0.18.4 and later; in v0.18.3, `[[plugins]]` was ignored in HTTP mode). In HTTP mode, everyone who can reach the HTTP listener can call the plugin's tools, so turn on API key authentication when the listener is not limited to your own machine.

## Why add MCP servers through mcp-rs

An MCP client can also start an MCP server on its own (for example, an entry in Claude Desktop's `claude_desktop_config.json`, or an extension). Added as a plugin of mcp-rs instead, the same server gets what mcp-rs does for every tool call (see [What mcp-rs enforces](#what-mcp-rs-enforces)):

- Every call is in the [audit log](../security/#audit-log), with the WordPress and database calls
- Calls are rate limited, time out, and have a size limit on answers
- It can run in a container or on Kubernetes, with no network, or with only [the hosts you allow](#reaching-only-some-hosts)
- In HTTP mode, the same API keys and tokens decide which tools each user may call
- Its API keys can stay in the OS credential store, tied to what the plugin runs ([`keyring`](#keeping-api-keys-in-the-os-credential-store))
- It can use a WordPress site or another site's API (such as a headless CMS) without being given the credentials: mcp-rs adds them ([`wordpress_sites`](#using-a-wordpress-site-registered-in-mcp-rs), [`api_sites`](#using-another-sites-api-without-giving-the-plugin-its-key))

It also means one entry in each MCP client (mcp-rs) instead of one per server.

How it fits with other ways to add MCP servers:

- **Claude Desktop extensions (`.mcpb`)**: mcp-rs itself can be installed as one (each release has an `.mcpb` file). Its plugins are then set in mcp-rs's config file, as on this page. Other extensions run as their own servers in Claude Desktop, outside mcp-rs, so what mcp-rs enforces does not apply to them
- **Docker Desktop's MCP Toolkit**: its gateway (`docker mcp gateway run`) is itself an MCP server over standard input/output, so it can be added as a plugin (as a child process; it starts the Toolkit's servers in Docker). mcp-rs does not pass its own environment variables to plugins, so set `command` to the full path of `docker`, and put the variables it needs in `env` (such as `HOME`, or `USERPROFILE`, `APPDATA` and `LOCALAPPDATA` on Windows). The calls to the gateway's tools are then in mcp-rs's audit log and rate limited, but which servers run and how they are isolated is decided by the Toolkit, not by mcp-rs. To have mcp-rs isolate a server, add the server itself as a plugin with [`[plugins.container]`](#running-a-plugin-in-a-container)
- **The MCP Registry**: [`mcp-rs plugin search` and `add`](#adding-a-server-from-the-registry) (or [the page](#managing-plugins-in-your-browser)) find servers there and add them as plugins

## Plugins you do not know

Anyone can publish an MCP server, and mcp-rs does not review plugins. What a plugin can do:

- **Change what the AI does.** Its tool descriptions and results reach the AI, and can contain instructions (prompt injection, tool poisoning): for example, to call another tool, or to put your data into a request. Limiting the network narrows where the plugin itself can send data: in a container, `network = "none"` leaves it no network, and `"allowlist"` limits the traffic through its proxy to the allowed hosts (which still receive whatever it sends them). For the exceptions, such as services on the Docker host on Docker older than 28, see [Reaching only some hosts](#reaching-only-some-hosts). On Kubernetes, this depends on the cluster enforcing NetworkPolicy (see [Reaching only some hosts on Kubernetes](#reaching-only-some-hosts-on-kubernetes)). Either way, it does not stop the plugin from asking the AI to send your data with other tools
- **Run with your permissions**, when it runs as a child process. Prefer a container (`mcp-rs plugin add` does this when the server has a Docker image)

So:

- Keep a plugin you do not trust out of the conversations where tools that change things are available (WordPress, `[database]` with `allow_write`, other plugins that write). Check what such a tool is about to do before you approve it
- Run it in a container with `network = "none"`, or with only the hosts it needs
- In HTTP mode, give each API key only the tools it needs; a key limited to `@read_only` does not get plugin tools unless you allow them ([`trust_annotations`](#what-mcp-rs-enforces))
- Read its tool descriptions after adding it (the MCP client shows them, or ask it to list the tools)

### Trust levels

From v0.34.0, mcp-rs shows each plugin's trust level: in `mcp-rs plugin list`, on the `mcp-rs plugin ui` page, in `mcp-rs check`, in the log line when the plugin starts, and in `mcp_rs_status`.

| Level | Meaning |
|---|---|
| `official` | Made by mcp-rs |
| `community` | Reviewed |
| `unverified` | Neither: mcp-rs has not checked who made the plugin or what it does |

The level is not something a config file can claim: mcp-rs decides it from a trust list signed with the mcp-rs key, `plugin-trust.json` and its signature `plugin-trust.json.sig` in `~/.config/mcp-rs` (v0.34.0 and later). The list holds the sha256 digests of the official and reviewed plugins, and a plugin gets a level from the list only when what it runs has one of them:

- In a container or on Kubernetes: an image pinned by digest (`...@sha256:<64 hex digits>`). An image with only a tag is `unverified`, because what the tag points to can change. So is one whose `docker_command` is not `docker` or `podman`, or whose `kubectl_command` is not `kubectl` (a path, or the name of another program), because that program could run something other than the image
- As a child process: a `command` that is the path of the program file (a relative path is from the folder of the config file). A name looked up in `PATH`, such as `npx`, is `unverified`, because what it runs is not fixed. So is a plugin whose `env` sets a variable that makes the program load other code (`LD_PRELOAD`, `LD_LIBRARY_PATH`, `LD_AUDIT` or the `DYLD_*` ones). Such a variable cannot be stored with `mcp-rs plugin keyring` for a child process: write it in `env`

mcp-rs reads the list once when it starts (after replacing it, start mcp-rs again). If the list is missing, every plugin is `unverified`. If it cannot be used (its signature does not match, it was changed after signing, or this version of mcp-rs cannot read it), every plugin is `unverified` too, and `mcp-rs check` and the log say why. Without the list, **every plugin is `unverified`**, whatever its `[[plugins]]` says.

From v0.34.0, each [release](https://github.com/n-takatsu/mcp-rs/releases) has the plugins in this repository (`mcp-rs-microcms`, `mcp-rs-mastodon`, `mcp-rs-redirection`, `mcp-rs-acf` and `mcp-rs-woocommerce`, for Windows, macOS (Apple silicon) and Linux) and the trust list for them, signed by the release workflow. To use them as `official`:

1. Download `plugin-trust.json` and `plugin-trust.json.sig` from the release into `.config/mcp-rs` in your home folder, next to `config.toml`. The home folder is `HOME` if it is set and not empty, otherwise `USERPROFILE` (so on Windows it is usually `%USERPROFILE%\.config\mcp-rs`)
2. Download the plugin's file for your OS from the same release (such as `mcp-rs-woocommerce-v0.34.0-x86_64-pc-windows-msvc.zip`), and unpack it
3. In its `[[plugins]]`, write the path of the program as `command`, such as `command = 'C:\Users\you\mcp-rs-plugins\mcp-rs-woocommerce.exe'`
4. Run `mcp-rs check`: it shows the list (`plugin trust list`), and `mcp-rs plugin list` shows the plugin as `official`

The list holds the plugins of its own release. When you update the plugins, download the list of the same release. A program you build yourself from the source is not in the list (its digest differs), so it is `unverified`.

For an unverified plugin:

- `mcp-rs plugin add` (and the page) says so and what it means before adding it, and adds it only if you answer `y` (the default is not to add it)
- `mcp-rs plugin keyring set` asks whether to give the plugin environment variables before asking for any, and stores nothing unless you answer `y`
- When it runs as a child process (not in a container or on Kubernetes), `mcp-rs check` warns, and so does the log each time mcp-rs starts it
- From v0.34.0, it can only read the sites in its `wordpress_sites` and `api_sites`: mcp-rs sends only its `GET` requests to them, unless you write `allow_site_writes = true` in its `[[plugins]]`. With that setting, `mcp-rs check` and the log each time mcp-rs starts it warn that the plugin can create, change and delete what the site's account can (see [Using a WordPress site registered in mcp-rs](#using-a-wordpress-site-registered-in-mcp-rs))

An `official` plugin may send requests other than `GET` without `allow_site_writes`. A `community` plugin may do so only if the list says its review allowed it; otherwise it is treated like an unverified plugin here, and needs `allow_site_writes = true` (with the same warnings).

The log line and `mcp_rs_status` also show the name, version and website the plugin gives for itself (`serverInfo` in its `initialize` answer), such as `it calls itself 'GitHub MCP Server' 1.2.0 (https://github.com/github/github-mcp-server)`. The plugin chooses these, so they help you recognize it but prove nothing: the trust level never comes from them. Control characters are removed, values you gave the plugin (its `env` values, keyring values and `args`, as on its standard error) are shown as `***`, long values are cut, and only `http` and `https` addresses are shown.

## Before you add a plugin

- **Edit the config file your MCP client actually uses.** That is the file passed with `--config` in your client's MCP settings (for Claude Desktop, the `args` of the mcp-rs entry in `claude_desktop_config.json`). If you keep more than one mcp-rs config file, changes to the others have no effect. When a plugin is configured and `[server] log_level` is `info` (the default) or more detailed, the mcp-rs log has one line for each `[[plugins]]` entry: `Plugin '<name>' started with N tools` (from v0.34.0 followed by how it runs, its [trust level](#trust-levels) and the name it gives for itself), `Plugin '<name>' is not available: ...` (it failed to start), `Plugin '<name>' is disabled` (`enabled = false`), or `Plugin '<name>' is not started: another plugin has the same name`. With `warn`, only the second and the last appear, and with `error`, none do, so check `log_level` first. If none of them appears at `info`, mcp-rs did not read your `[[plugins]]`
- **If a plugin stops, read the reason in `mcp_rs_status`.** From v0.33.0, when a plugin's process exits (for example, because a folder or command in its `args` does not exist), mcp-rs adds the exit code and the last 5 lines of the plugin's standard error (with the values described under [Output separation](#what-mcp-rs-enforces) hidden, each line cut at 300 characters) to the warning in its log and to `mcp_rs_status` ("Handlers and plugins that failed to start" if it stopped while starting, or `stopped (...)` in the plugin's state under "Handlers" if it stopped later, whether during a tool call or between calls), so you can see why even with `log_level = "warn"`. `mcp_rs_status` shows these only to callers that may use every tool. The `initialize` response also tells the MCP client which plugins failed to start, in its `instructions` (names only; not to an unauthenticated HTTP caller, and not to a caller limited to some tools), so the client can tell you why their tools are missing. A plugin that stopped is not started again by itself. After fixing the cause: if it failed to start, save the config file again (see [Changing plugins while mcp-rs runs](#changing-plugins-while-mcp-rs-runs)); if it stopped after it started, saving the file unchanged does not restart it, so restart mcp-rs or change the plugin's `[[plugins]]` entry
- **Delete the old `[plugins]` section first.** Config files made from the templates of v0.18.1 and earlier may contain a `[plugins]` section (with keys such as `search_paths`, `auto_load`, and `max_plugins`) and `[plugins.*]` subsections. mcp-rs never used them, and ignores them on their own. But a file cannot contain both `[plugins]` and `[[plugins]]`: mcp-rs fails to start with a `duplicate key` error. Delete the old section, including its subsections, before adding `[[plugins]]`

## Adding a plugin

Add one `[[plugins]]` entry per plugin to the config file:

```toml
[[plugins]]
name = "example"                       # tool names become example__<tool>
command = "C:/tools/example-mcp.exe"   # the program to start
args = ["--stdio"]
env = { EXAMPLE_REGION = "eu" }   # values that are not secret
# keyring = "example"            # if the plugin needs API keys: mcp-rs plugin keyring set example

# Optional:
# enabled = true                 # false: do not start this plugin
# working_dir = "C:/tools"       # default: the folder mcp-rs runs in; a relative path is relative to the config file's folder
# call_timeout_seconds = 30      # startup and each tool call
# max_response_bytes = 1048576   # largest message accepted from the plugin
# trust_annotations = false      # true: @read_only API keys may use the tools the plugin marks read-only
# [plugins.rate_limit]           # same settings as [handlers.wordpress.rate_limit]
```

- `name`: 1 to 64 characters: lowercase letters, digits, `_` and `-` (not `__`, and not starting or ending with `_`, v0.24.0 and later). Each name must be unique
- `command`: The executable to start. For a script, give the interpreter as `command` and the script in `args` (for example, `command = "node"`, `args = ["server.js"]`). A name without a folder (such as `node`) is looked up in `PATH`. A relative path with a folder (such as `./server` or `bin/server.exe`) is relative to the folder of the config file (v0.29.0 and later; up to v0.28.0, to the folder mcp-rs was started in, which in Claude Code is the folder you opened). `working_dir` works the same way. In a container or on Kubernetes, both are paths inside the container and are not changed; `docker_command` and `kubectl_command`, which run on your computer, are relative to the folder of the config file in the same way (v0.32.0 and later)
- `env`: The only environment variables the plugin receives, besides those in `keyring`. Write values that are not secret here. Keep API keys and tokens in the OS credential store with `keyring` instead, not in the config file
  - Values are passed as written. From v0.33.0, a value cannot contain `${...}`: up to v0.32.0, `${VAR}` was replaced with mcp-rs's own environment variable, but MCP clients such as Claude Desktop do not pass your environment variables to mcp-rs, and an unset variable was silently not passed. A plugin with `${...}` in `env` is not started; `mcp_rs_status` and `mcp-rs check` say which variable (not its value). To move an API key, remove it from `env`, then run `mcp-rs plugin keyring set <name>`. For a value that is not secret, write the value itself
  - `mcp-rs check` also warns about a value in `env` that looks like an API key or token (such as one starting with `sk-`, `ghp_`, `github_pat_`, `glpat-`, `xoxb-` or `AKIA`), without showing the value

- `keyring`: The name of an entry in the OS credential store that holds more environment variables for the plugin, such as API keys (v0.32.0 and later). See [Keeping API keys in the OS credential store](#keeping-api-keys-in-the-os-credential-store)

## Keeping API keys in the OS credential store

From v0.32.0, a plugin's API keys and tokens can be kept in the OS credential store (Windows Credential Manager, macOS Keychain, Secret Service on Linux) instead of the config file or environment variables. This also works when the MCP client (such as Claude Desktop) does not pass your environment variables to mcp-rs.

```sh
mcp-rs plugin keyring set example   # asks for the names and values of the variables (values are not shown)
mcp-rs plugin keyring show example  # what the entry is for and the variable names (not the values)
mcp-rs plugin keyring delete example
```

`set` takes the plugin name. For an `unverified` plugin (see [Trust levels](#trust-levels)), it first asks whether to give the plugin environment variables at all, and stores nothing unless you answer `y` (v0.34.0 and later). It stores the variables in the entry named by `keyring` in the plugin's `[[plugins]]`; without `keyring`, the entry is named after the plugin, and `set` offers to add `keyring = "example"` (keeping a backup copy and the comments). Running `set` again keeps the stored variables and adds or replaces the ones you enter. `show` and `delete` take the entry name. `--config <path>` works as for the other `mcp-rs plugin` commands.

```toml
[[plugins]]
name = "example"
keyring = "example"
env = { EXAMPLE_REGION = "eu" }   # variables in env and in the entry are both passed
```

- The entry is tied to the plugin's settings as they were when you ran `set`: everything in its `[[plugins]]` that decides what runs, where, and with what (`command`, `args`, `env`, `working_dir`, and all of `[plugins.container]` or `[plugins.kubernetes]`, such as `mounts`, `network`, `docker_command`, `context` and `namespace`), compared exactly as written. mcp-rs passes the variables only to a plugin whose settings still match, so a config file someone else wrote cannot hand them to another program
- Not tied: `name`, `enabled`, `keyring`, `call_timeout_seconds`, `max_response_bytes`, `rate_limit`, `trust_annotations`, `wordpress_sites`, `api_sites`, `allow_site_writes`, the resource limits (`memory`, `cpus`, `cpu`, `pids_limit`), `start_timeout_seconds`, `image_pull_policy`, and the image's tag and digest (so updating the image needs nothing). After changing anything else, run `set` again
- Without `working_dir`, a child-process plugin with `keyring` runs in the folder of the config file (not the folder mcp-rs was started in, so a relative path in the arguments always means the same file). A plugin on Kubernetes with `keyring` must set both `context` and `namespace`
- `show` and the error messages show the image or the command and the number of arguments, not the arguments or the values of `env`
- A variable may be either in `env` or in the entry, not in both: if both have it, the plugin does not start (on Windows, names that differ only in case are the same variable). In a container or on Kubernetes, the names in the entry follow the same rules as `env` there: in a container, not `PATH` or `DOCKER_*`; on Kubernetes, only letters, digits, `-`, `.` and `_`, and not the proxy variables with `network = "allowlist"`. `set` refuses such a name before asking for its value
- If the entry cannot be read, the plugin does not start, and the message says why. `mcp-rs check` checks the entry, also with `--offline`
- `mcp-rs uninstall` offers to delete the entries named by `keyring` in `[[plugins]]` too. An entry that no `keyring` names (for example when you did not let `set` add `keyring`, or writing the config file failed) is not found this way: delete it with `mcp-rs plugin keyring delete <entry>`
- The entry does not check which Docker daemon or Kubernetes cluster the variables go to. `docker` and `kubectl` choose it from the environment mcp-rs runs in (such as `DOCKER_HOST`, `DOCKER_CONTEXT` and `KUBECONFIG`), so keep that environment under your own control

## Using a WordPress site registered in mcp-rs

From v0.32.0, a plugin can use the WordPress sites that mcp-rs itself uses ([handlers.wordpress]), without being given their passwords. This is for plugins that add tools for WordPress plugins (such as WooCommerce, Redirection or ACF) that mcp-rs does not have.

```toml
[[plugins]]
name = "shop"
wordpress_sites = ["shop"]   # the <name> of [handlers.wordpress.sites.<name>] (even with one site there); when url is written directly in [handlers.wordpress], the name is "default"
# allow_site_writes = true   # let this unverified plugin create, change and delete (v0.34.0 and later; default: only GET)

[plugins.container]
image = "ghcr.io/example/woocommerce-mcp@sha256:..."
# network stays "none": the plugin does not connect to the site itself
```

mcp-rs does not pass the site's URL, user name or application password to the plugin (the site's answers can still show its URL, for example in the `link` header or in the links in the body). Instead, while one of the plugin's tools is being called, the plugin sends mcp-rs a JSON-RPC request over the same connection (its standard input and output), and mcp-rs sends it to the site with the credentials:

```json
{"jsonrpc": "2.0", "id": "1", "method": "mcp-rs/wordpress/request",
 "params": {"requestId": 7, "site": "shop", "method": "GET",
            "path": "/wp-json/wc/v3/products", "query": {"per_page": 10}}}
```

- `requestId`: the `id` of the `tools/call` request that the plugin is handling (as the plugin received it; `7` above). mcp-rs relays the request only when it names the tool call mcp-rs is waiting for, so a request that names a call that was cancelled or answered already is refused, and a request is not sent if the call is cancelled before mcp-rs sends it. mcp-rs cannot check that the plugin names the right call: a plugin that names the current call for work of an earlier one is recorded under the current call
- `site`: one of the plugin's `wordpress_sites` (can be left out when it has only one). `method`: `GET`, `POST`, `PUT`, `PATCH` or `DELETE`. `path`: under `/wp-json/` (the site's REST API), without `?`, `#`, `.` or `..` segments. `query`: an object of strings, numbers, booleans, or arrays of them (an array is sent as `name[]=a&name[]=b`, so that WordPress gets all of the values); not `_method`, `_envelope`, `_jsonp` or `rest_route` (also written as PHP reads them, such as `.method`, ` _method` or `_method[]`; names with control characters are refused too), which make WordPress change how it handles the request (for example, `_method=DELETE` would turn a `GET` into a deletion, and `rest_route` would send the request to another route than `path`). So that a plugin cannot get its own way to sign in to the site without mcp-rs, these are refused too: paths with an `application-passwords` part (they make a new password), the batch API (`/wp-json/batch/v1`, which could carry such requests), and requests other than `GET` to `/wp-json/wp/v2/users` (they can change a user's password) or to WooCommerce's `/wp-json/wc/<version>/customers` (they can change a customer's password; this includes `customers/batch`). mcp-rs compares the path as WordPress reads it (with `%`-encoded characters decoded, in any case). `body`: any JSON, sent as `application/json` (not with `GET`)
- The answer is `{"status": 200, "headers": {...}, "body": ...}`, with the status of the site's answer (also for errors such as 404), the headers `content-type`, `link`, `x-wp-total` and `x-wp-totalpages`, and the body as JSON (or as a string, if it is not JSON). A request that mcp-rs refuses, or that cannot reach the site, gets a JSON-RPC error
- A plugin learns which sites it can use from `initialize` (`capabilities.experimental["mcp-rs/wordpress"].sites`) and from the environment variable `MCP_RS_WORDPRESS_SITES` (the names, separated by `,`)

What mcp-rs enforces:

- **Only the sites you name**, and only sites that mcp-rs uses: a site with `enabled = false`, or any site when `[handlers.wordpress]` is not enabled, cannot be named, and the plugin does not start. `mcp-rs check` reports it, also with `--offline`
- **Only the REST API of that site**, over HTTPS. mcp-rs does not follow redirects, so the credentials are never sent to another address
- **Only during the tool call it belongs to**: a request sent at any other time (for example while the plugin starts), or whose `requestId` is another call (for example one that was cancelled or answered already), is refused. The request belongs to the call: when the call is cancelled or reaches `call_timeout_seconds`, mcp-rs stops waiting for the site, but a request already sent to the site runs to the end and is recorded in the audit log. If the call ends before the plugin gets the answer, mcp-rs stops the plugin, because it would keep waiting for that answer. When the plugin stops (mcp-rs ends, or the plugin is removed or changed), mcp-rs waits up to 10 seconds for requests still being sent, so that they are recorded. A request that takes longer (a site's `timeout_seconds` is 30 seconds by default) may not be recorded; the log then says so
- **Audit log and rate limit**: each request that passes the checks above is recorded in the audit log (plugin, site, method, the status, and who called the tool). A request refused by the checks (for example, a path outside `/wp-json/`) is not sent and not recorded; the plugin gets an error. Of the path, the first three parts after `/wp-json/` (the namespace and the first part of the route, such as `wc/v3/products`) are recorded as they are, and of the parts after them, only the ones that are digits only (such as IDs, for example `123456` in `/wp-json/wc/v3/products/123456`); other parts become `*`. So do not use a plugin that passes a secret value in the first three parts, or a secret number in any part, of the path. When the site answered but its body could not be read (for example, larger than 8 MB), the status is recorded too, and limited by the site's `rate_limit` (counted for each plugin, apart from the WordPress tools of mcp-rs)
- **Only `GET` from an unverified plugin, unless you allow more** (v0.34.0 and later): a plugin that creates, changes or deletes needs `allow_site_writes = true` in its `[[plugins]]` when it is [unverified](#trust-levels) (for example, without the trust list, or when you built it yourself), or `community` without the review's permission to write. Without it, mcp-rs refuses its other requests without sending them, and the plugin gets an error that names the setting. Write it only for a plugin you trust: with it, the next point applies in full
- **Otherwise, what the plugin can do with the site is limited only by the WordPress user**: it can do anything the WordPress user can do through the REST API, including changing and deleting content. Name a site only for a plugin you trust, and use a WordPress user with only the roles the plugin needs. With an API key or token limited to `@read_only` in HTTP mode, a plugin's tools are left out unless you set `trust_annotations = true`; a tool that the plugin marks read-only (`readOnlyHint`) can send only `GET` requests to the site (whether or not `trust_annotations` is set), so a plugin cannot use such a tool to change the site; still check the plugin before setting it, because a `GET` can also read anything the WordPress user can read
- Changes to `[handlers.wordpress]` take effect when mcp-rs restarts, also for plugins

## Using another site's API without giving the plugin its key

From v0.33.0, a plugin can use the API of a site other than WordPress (for example a headless CMS such as microCMS) in the same way: the API key stays in mcp-rs, and mcp-rs adds it to the plugin's requests. The plugin's `network` can stay `"none"`.

Store the key in the OS credential store first. `mcp-rs api-site-keyring set <name>` asks for the API's URL, the name of the header that carries the key, and the key itself (not shown while typing). Without a terminal, it reads the three as lines from standard input:

```bash
mcp-rs api-site-keyring set blog
# API URL: https://example.microcms.io
# Header name (X-MICROCMS-API-KEY for microCMS) [Authorization]: X-MICROCMS-API-KEY
# Header value: (hidden)
```

For a bearer token, use the header `Authorization` and write the value as `Bearer <token>`. `mcp-rs api-site-keyring show blog` prints the URL and the header (not the value), and `delete` removes the entry. `set` and `show` print the header name only for common names (`Authorization`, `X-MICROCMS-API-KEY`, `X-API-KEY`, `API-KEY`, `X-AUTH-TOKEN`, `X-ACCESS-TOKEN`, `X-Goog-Api-Key`); for another name they print only its length, in case a key was entered on the header-name line by mistake. Headers that mcp-rs sets itself or that change how the request is sent (such as `Host`, `Content-Type`, `Content-Length`, `Accept` or `Proxy-Authorization`) cannot be stored. Then write the site in the config file, and name it in the plugin's `api_sites`:

```toml
[api_sites.blog]
url = "https://example.microcms.io"   # https:// only; no query, fragment, user name or password
keyring = "blog"                      # the name given to mcp-rs api-site-keyring set
# Optional:
# path_prefix = "/api/v1/"            # default "/": every path under url
# enabled = true                      # false: plugins cannot use this site
# timeout_seconds = 30                # default
# [api_sites.blog.rate_limit]         # same settings as [handlers.wordpress.rate_limit]

[[plugins]]
name = "cms"
api_sites = ["blog"]

[plugins.container]
image = "ghcr.io/example/cms-mcp@sha256:..."
# network stays "none": the plugin does not connect to the site itself
```

While one of its tools is being called, the plugin sends mcp-rs a JSON-RPC request over its standard input and output, in the same form as for WordPress, with the method `mcp-rs/api/request`:

```json
{"jsonrpc": "2.0", "id": "1", "method": "mcp-rs/api/request",
 "params": {"requestId": 7, "site": "blog", "method": "GET",
            "path": "/api/v1/blogs", "query": {"limit": 10}}}
```

- `requestId`, `site`, `method` and `body` work as for [`mcp-rs/wordpress/request`](#using-a-wordpress-site-registered-in-mcp-rs). `path` must start with `path_prefix` (compared after both are percent-encoded the same way, so `{` and `%7B` are the same), and must not contain `?`, `#`, `\`, `.` or `..` segments, empty segments, or `%2e`, `%2f`, `%5c` or `%00`. `query` is an object of strings, numbers, booleans, or arrays of them; an array is sent as the same name repeated (`ids=a&ids=b`). The plugin cannot set headers: mcp-rs sends only the stored header, `Accept: application/json`, and `Content-Type: application/json` with a body
- The answer is `{"status": 200, "headers": {...}, "body": ...}`, with the headers `content-type`, `link`, `retry-after` and `x-total-count` when the site sends them. A request that mcp-rs refuses, or that cannot reach the site, gets a JSON-RPC error
- A plugin learns which sites it can use from `initialize` (`capabilities.experimental["mcp-rs/api"].sites`) and from the environment variable `MCP_RS_API_SITES` (the names, separated by `,`; a site name in `api_sites` therefore cannot contain `,`). A plugin can have both `wordpress_sites` and `api_sites`

What mcp-rs enforces is the same as for WordPress sites:

- **Only the sites you name**, from `[api_sites]` of the config file, over HTTPS, and only under `path_prefix` of `url`. mcp-rs does not follow redirects. The stored key is tied to the scheme, host and port of the URL given to `api-site-keyring set`: when `url` in the config file has another one, mcp-rs does not send the key, and the plugin does not start. `mcp-rs check` reports a missing or mismatched key, also with `--offline`
- **Only during the tool call it belongs to**, and only `GET` from a tool that the plugin marks read-only
- **Only `GET` from an unverified plugin**, unless its `[[plugins]]` has `allow_site_writes = true`
- **Audit log and rate limit**: each request is recorded in the audit log (plugin, site, method, the status, and who called the tool) and limited by the site's `rate_limit`, counted for each plugin. Of the path, the part after `path_prefix` is recorded with its first three parts as they are (such as `api/v1/blogs` when `path_prefix` is `/`), and of the parts after them, only the ones that are digits only; other parts become `*`
- **Otherwise, what the plugin can do is limited only by the key**: it can do anything the key allows, including changing and deleting content. Use a key with only the permissions the plugin needs (microCMS lets you choose the methods and the APIs for each key)
- Changes to `[api_sites]` and to the stored key take effect when mcp-rs restarts
- The same command also stores the Google PageSpeed Insights API key of the WordPress tool `measure_page_speed` (`[pagespeed]`, not `[api_sites]`; see [Measuring page speed](../wordpress/#page-speed))

### The microCMS plugin

From v0.33.0, the mcp-rs repository has a plugin for [microCMS](https://microcms.io/) that uses this: [`plugins/microcms`](https://github.com/n-takatsu/mcp-rs/tree/develop/plugins/microcms). Its tools have the names of the WordPress tools of mcp-rs. Like every plugin tool, mcp-rs offers them as `<plugin name>__<tool>`: with the config below, `microcms__get_posts`, `microcms__get_post`, `microcms__create_post` and `microcms__update_post`.

| Tool (offered as `microcms__<tool>`) | What it does | Request to microCMS |
|---|---|---|
| `get_posts` | Lists the content of an API, one page at a time (`per_page` up to 100, `page`), with the total. `search`, `filters` (microCMS's filters, such as `category[equals]news`), `orderby` (`date`, `modified`, `created` or `title`) and `order` narrow and sort it. Each item has its ID, title and dates | `GET /api/v1/<endpoint>` |
| `get_post` | Reads one item (`post_id`) with all of its fields. `draft_key` reads a draft | `GET /api/v1/<endpoint>/<post_id>` |
| `create_post` | Creates an item from `title`, `content` and other `fields`, always as a draft (`status` may be given, but only as `draft`) | `POST /api/v1/<endpoint>?status=draft` |
| `update_post` | Changes the fields given, saved as a draft: a published item stays as it is on the site until the change is published. microCMS does not change an item whose publication has ended (closed), but answers that it succeeded, so the tool's result says so | `PATCH /api/v1/<endpoint>/<post_id>?status=draft` |

The plugin never publishes or deletes content: publish it in microCMS's admin screen after checking it. Every tool also takes `site` (one of the plugin's `api_sites`, optional when there is only one) and `endpoint` (the API).

The names are the same as the WordPress tools, but the arguments are not all the same, so a call written for WordPress may need changes. For example, `post_id` is a string (microCMS's content ID), not a number; `get_posts` does not take `status` (which items are listed depends on the API key); and `fields` takes microCMS's field IDs. An argument a tool does not take is refused, not ignored.

Build it from a clone of the repository (Rust is needed, as for mcp-rs itself):

```bash
cargo build --release --manifest-path plugins/microcms/Cargo.toml
# the program: plugins/microcms/target/release/mcp-rs-microcms (.exe on Windows)
```

Store the API key with `mcp-rs api-site-keyring set blog` (URL `https://<service ID>.microcms.io`, header `X-MICROCMS-API-KEY`), then:

```toml
[api_sites.blog]
url = "https://<service ID>.microcms.io"
keyring = "blog"
path_prefix = "/api/v1/"
timeout_seconds = 20     # shorter than the plugin's call_timeout_seconds (30 by default)

[[plugins]]
name = "microcms"
command = "C:/tools/mcp-rs-microcms.exe"   # where you put the program
api_sites = ["blog"]
allow_site_writes = true   # it changes the site; needed while the plugin is unverified (v0.34.0 and later)
# Optional; the defaults match microCMS's blog template:
# env = { MICROCMS_ENDPOINT = "blogs", MICROCMS_TITLE_FIELD = "title", MICROCMS_CONTENT_FIELD = "content" }
```

- `MICROCMS_ENDPOINT` is the API used when a tool is called without `endpoint`. `MICROCMS_TITLE_FIELD` and `MICROCMS_CONTENT_FIELD` are the field IDs of the title and the body in your API's schema (the tools' `title` and `content`). Other fields go in `fields`, by field ID
- Give the API key in microCMS only the permissions you want the plugin to have: `GET` to list and read, `POST` to create drafts, and `PATCH` to change content. To list and read drafts without their draft keys, also allow getting all drafts. The plugin does not need `PUT` or `DELETE`
- `get_posts` and `get_post` are marked read-only, so mcp-rs lets them send only `GET`
- Keep the site's `timeout_seconds` shorter than the plugin's `call_timeout_seconds`, as above. If microCMS answers so slowly that the tool call reaches `call_timeout_seconds` first, mcp-rs stops the plugin, which is waiting for the answer (see [What mcp-rs enforces](#what-mcp-rs-enforces)), and the plugin's tools fail until mcp-rs restarts. With a shorter `timeout_seconds`, the slow request usually fails instead, and the plugin keeps running. This lowers the risk but does not rule it out: `call_timeout_seconds` also counts the time a call waits for the plugin's previous call, so a call that waited and then sends a slow request can still reach it first
- A tool's result is limited by the plugin's `max_response_bytes` (1 MiB by default). An item with a very long body may exceed it in `get_post`; raise `max_response_bytes` in `[[plugins]]` if it does
- When a request that changes content fails after it may have reached microCMS (microCMS answered with success but the rest of the answer could not be read, microCMS answered with a server error (5xx), or the request failed while waiting for the answer), the plugin's error says so: check in microCMS's admin screen before trying again, so that the draft is not created twice. When the tool call itself reaches `call_timeout_seconds`, the error comes from mcp-rs (`did not respond within ... seconds`) and does not say so: check in the admin screen then too
- The plugin does not connect to the internet itself (mcp-rs sends its requests), so it can also run in a container with `network = "none"`; the repository does not publish an image for it

### The Mastodon plugin

From v0.34.0, the mcp-rs repository also has a plugin that announces your articles on [Mastodon](https://joinmastodon.org/): [`plugins/mastodon`](https://github.com/n-takatsu/mcp-rs/tree/develop/plugins/mastodon). It uses `api_sites` like the microCMS plugin, so the plugin never holds your access token. With the config below, mcp-rs offers its tools as `mastodon__<tool>`.

| Tool (offered as `mastodon__<tool>`) | What it does | Request to Mastodon |
|---|---|---|
| `draft_post` | Posts nothing. Shows what `post_status` would send (the text, visibility, and the time in UTC if scheduled), its length as Mastodon counts it (estimated) against the server's limit, and problems to fix (too long, no URL) | `GET /api/v2/instance` (the limit only) |
| `post_status` | Posts the announcement, or schedules it with `scheduled_at` (with the time zone, at least 5 minutes ahead). `visibility` is `public` (default), `unlisted` or `private`; also `spoiler_text` (a content warning) and `language` | `POST /api/v1/statuses` |
| `get_scheduled_posts` | Lists the scheduled posts, with their IDs, times (UTC), visibility and text | `GET /api/v1/scheduled_statuses` |
| `cancel_scheduled_post` | Cancels a scheduled post (`scheduled_id`), so it is never posted | `DELETE /api/v1/scheduled_statuses/<id>` |
| `get_post_reactions` | Reads the favourites, boosts, replies and quotes of posts, with their totals: give the posts' IDs (`status_ids`, up to 20), or an article's URL (`url`) to find your own recent posts that contain it (40 posts a page, `pages` up to 5; replies and boosts are not searched; a post counts when one of its links is the URL, ignoring a `/` at the end). When the call has spent 40 seconds on requests, it sends no more and returns what it read, with `incomplete` (and the IDs not read in `not_read`) | `GET /api/v1/statuses/<id>`, or `GET /api/v1/accounts/verify_credentials` and `GET /api/v1/accounts/<id>/statuses` |

A post is public at once and is hard to take back, so the plugin keeps checking and posting apart:

- `draft_post` is marked read-only, so mcp-rs lets it send only `GET`: it cannot post. Its result tells the AI to show the draft to you and to call `post_status` only after you approve it
- `post_status` is not read-only, so MCP clients that ask before running such tools ask you first. Check that the text is the one you approved before you allow it. The plugin cannot tell whether you saw the draft: keep your MCP client asking before tools that are not read-only, at least for this one
- To announce an article that is scheduled to be published, give `post_status` the article's publication time as `scheduled_at`, so the announcement does not come before the article. Mastodon keeps the scheduled post and posts it at that time, even when mcp-rs is not running. If the article's time changes, cancel the scheduled post and schedule it again
- `direct` (a private message to the people mentioned) is not offered, nor are media and polls
- Mastodon does not tell how many people saw a post or clicked its link, so `get_post_reactions` returns the reactions only. Use them to find which articles people responded to, for example when choosing old articles to update
- The length from `draft_post` follows Mastodon's rules as far as the plugin can tell (each URL counts as the server's `characters_reserved_per_url`, 23 by default; a mention of an account on another server, such as `@name@example.social`, as `@name`; the rest is counted by what is seen as one character, so an emoji with a skin tone is one; the content warning counts too). Mastodon decides: a post that is too long is refused, and nothing is posted

Build it from a clone of the repository:

```bash
cargo build --release --manifest-path plugins/mastodon/Cargo.toml
# the program: plugins/mastodon/target/release/mcp-rs-mastodon (.exe on Windows)
```

Make an access token on your Mastodon server: **Preferences** → **Development** → **New application**. Give it a name (such as `mcp-rs`), and in **Scopes** choose only `write:statuses`, `read:statuses` and `profile` (`profile` is used only to find your posts by URL; on servers older than Mastodon 4.3, choose `read:accounts` instead). Submit, open the application, and copy **Your access token**. Store it with `mcp-rs api-site-keyring set social`: the URL is your server's (such as `https://mastodon.social`), the header `Authorization`, and the value `Bearer <your access token>`. Then:

```toml
[api_sites.social]
url = "https://mastodon.social"   # your server
keyring = "social"
path_prefix = "/api/"
timeout_seconds = 10

[[plugins]]
name = "mastodon"
command = "C:/tools/mcp-rs-mastodon.exe"   # where you put the program
api_sites = ["social"]
allow_site_writes = true   # it changes the site; needed while the plugin is unverified (v0.34.0 and later)
call_timeout_seconds = 60
```

- The token can post as you. Give it only the scopes above: without `write:accounts` or `write:follows`, a plugin cannot change your profile or whom you follow
- Keep `timeout_seconds` and `call_timeout_seconds` as above. `get_post_reactions` may send several requests in one call: it starts no new request after 40 seconds, so with `timeout_seconds = 10` the call ends within about 50 seconds of starting, inside `call_timeout_seconds = 60`. The 50 seconds do not include waiting for an earlier call to the same plugin to finish, which `call_timeout_seconds` counts too: call the tools one at a time. If a tool call reaches `call_timeout_seconds`, mcp-rs stops the plugin, as for microCMS, and its tools fail until mcp-rs restarts
- When posting fails after the request may have reached Mastodon (Mastodon answered with success but the rest of the answer could not be read, answered with a server error (5xx), answered a scheduled post without its time, or the request failed while waiting for the answer), the error says so: check your profile and `get_scheduled_posts` before trying again, so that the announcement is not posted twice. When the tool call itself reaches `call_timeout_seconds`, the error comes from mcp-rs (`did not respond within ... seconds`) and does not say so, but the post may still have been made. mcp-rs has stopped the plugin then, so `get_scheduled_posts` fails until mcp-rs restarts: check your profile and scheduled posts on Mastodon itself, or restart mcp-rs and call `get_scheduled_posts`. A failed call is not a sign that nothing was posted or scheduled
- The plugin does not connect to the internet itself, so it can also run in a container with `network = "none"`; the repository does not publish an image for it

### The Redirection plugin

From v0.34.0, the mcp-rs repository also has a plugin for the WordPress plugin [Redirection](https://redirection.me/): [`plugins/redirection`](https://github.com/n-takatsu/mcp-rs/tree/develop/plugins/redirection). It uses [`wordpress_sites`](#using-a-wordpress-site-registered-in-mcp-rs), so it uses a site registered in mcp-rs without being given its password. Use it, for example, after changing an article's slug with `update_post`: add a 301 from the old URL, so that visitors and search engines reach the new one. With the config below, mcp-rs offers its tools as `redirection__<tool>`.

| Tool (offered as `redirection__<tool>`) | What it does | Request to the site |
|---|---|---|
| `get_redirects` | Lists the redirects, one page at a time (`per_page` from 5 to 200, `page` from 1), with the total. `search` (in the source), `target`, `group_id` and `enabled` narrow it. Each redirect has its ID, source, target, HTTP code, whether it is enabled, hits and last access | `GET /wp-json/redirection/v1/redirect` |
| `get_redirect_groups` | Lists the groups (Redirection keeps each redirect in a group), with their IDs, names and how many redirects they have: all of them, up to 1000 by ID. With more, the result says so; see the rest in Redirection's admin screen | `GET /wp-json/redirection/v1/group`, a page of 200 at a time |
| `create_redirect` | Adds a redirect from `source` (a path on the site, such as `/2024/05/old-slug/`) to `target` (a path on the site, or a URL starting with `https://` or `http://`), with `code` 301 (default), 302, 307 or 308, and an optional `title` (a note, at most 500 bytes in UTF-8: about 160 Japanese characters). It goes in `group_id`, or in the first enabled group of WordPress redirects (usually "Redirections") | `GET` the groups and the redirects of the source and target (and, for a full-URL target, `GET /wp-json/wp/v2/settings` for the site's address), then `POST /wp-json/redirection/v1/redirect` |
| `update_redirect` | Changes a redirect (`redirect_id`): its `target`, `code` or `title` (an empty `title` removes it), or turns it off (`enabled: false`) or on again. Only redirects to a URL, and the target only of redirects matched by URL alone (not, for example, by login status); the source cannot be changed | `GET` the redirect, then `POST /wp-json/redirection/v1/redirect/<id>` for the target, code and title, and `POST /wp-json/redirection/v1/bulk/redirect/disable` (or `enable`) to turn it off or on |

- **Checks before adding**: `create_redirect` refuses a source that already has a redirect (it names the redirect, to change with `update_redirect`), a redirect to itself, and a redirect whose target already sends visitors back to the source (they would be sent back and forth). Sources and targets are compared ignoring case, a `/` at the end and %-encoding (`/%E7%8C%AB/` is the same as `/猫/`, which is how Redirection keeps it), and a full URL of the site itself (such as `https://example.com/new/`) counts as its path; the site's address comes from WordPress's settings, and when it cannot be read, the result says that full-URL targets were not checked. Redirection finds sources by the text they contain, so the plugin reads all the redirects whose source contains the new one, up to 1000; with more, it adds nothing and says so. Redirects with regular expressions are not compared, and the plugin does not add them
- **No deleting**: the plugin does not delete redirects. Turn one off with `update_redirect` (`enabled: false`), and delete it in Redirection's admin screen (**Tools** → **Redirection**) if needed. Redirects added and changed by the plugin work at once on the site
- **Who can use it**: the WordPress user of the site in mcp-rs needs to be allowed to manage Redirection, which usually means an administrator. If the user is not, the tools fail with 401 or 403. If Redirection is not active on the site, they fail with 404
- `get_redirects` and `get_redirect_groups` are marked read-only, so mcp-rs lets them send only `GET`. `create_redirect` and `update_redirect` are not, so MCP clients that ask before running such tools ask you first
- When adding or changing fails after the request may have reached the site (the site answered with success but the rest of the answer could not be read, it answered with a server error (5xx), or the request failed while waiting for the answer), the error says so: check with `get_redirects` before trying again. When the change was made but reading it back failed, or (with `update_redirect`) the target, code or title was changed but turning the redirect off or on failed, the error says that too
- A tool sends several requests in one call (`create_redirect` more than 20 when many redirects contain the source or the target). It starts no new request after 40 seconds and then fails; when it stops before adding, nothing has been changed. Keep the site's `timeout_seconds` (in `[handlers.wordpress.sites.<name>]`, 30 seconds by default) short and the plugin's `call_timeout_seconds` long enough, for example `timeout_seconds = 10` and `call_timeout_seconds = 60` (as below), so that the call ends within about 50 seconds of starting. The 50 seconds do not include waiting for an earlier call to the same plugin to finish, which `call_timeout_seconds` counts too: call the tools one at a time. If a call still reaches `call_timeout_seconds`, the error comes from mcp-rs (`did not respond within ... seconds`), and mcp-rs stops the plugin, so its tools fail until mcp-rs restarts: a redirect may have been added or changed anyway, so check in Redirection's admin screen (or with `get_redirects` after restarting mcp-rs) before trying again

Build it from a clone of the repository:

```bash
cargo build --release --manifest-path plugins/redirection/Cargo.toml
# the program: plugins/redirection/target/release/mcp-rs-redirection (.exe on Windows)
```

Then name the site (`blog` below is the `<name>` of `[handlers.wordpress.sites.<name>]`; `default` when `url` is written directly in `[handlers.wordpress]`):

```toml
[handlers.wordpress.sites.blog]
# url and the credentials, as they are
timeout_seconds = 10

[[plugins]]
name = "redirection"
command = "C:/tools/mcp-rs-redirection.exe"   # where you put the program
wordpress_sites = ["blog"]
allow_site_writes = true   # it changes the site; needed while the plugin is unverified (v0.34.0 and later)
call_timeout_seconds = 60
```

- With more than one site in `wordpress_sites`, every tool takes `site`
- The plugin does not connect to the internet itself (mcp-rs sends its requests), so it can also run in a container with `network = "none"`; the repository does not publish an image for it

### The ACF plugin

From v0.34.0, the mcp-rs repository also has a plugin for the WordPress plugin [Advanced Custom Fields](https://www.advancedcustomfields.com/) (ACF): [`plugins/acf`](https://github.com/n-takatsu/mcp-rs/tree/develop/plugins/acf). Like the Redirection plugin, it uses [`wordpress_sites`](#using-a-wordpress-site-registered-in-mcp-rs), so it uses a site registered in mcp-rs without being given its password. Use it to read and fill in the custom fields of an article, such as a subtitle, a rating or a hero image, which `create_post` and `update_post` cannot set (ACF's fields are not WordPress meta registered in the REST API). With the config below, mcp-rs offers its tools as `acf__<tool>`.

| Tool (offered as `acf__<tool>`) | What it does | Request to the site |
|---|---|---|
| `get_fields` | Reads the fields of an item: `id`, and `type`, the REST base of what the ID is of (`posts`, the default; `pages`, `categories`, `tags`, or a custom post type or taxonomy such as `book`). `fields` narrows it to some field names. `format` is `light` (the default: the values as saved, such as an image's attachment ID, in the form `update_fields` takes) or `standard` (as the theme gets them, such as an image with its URL and sizes) | `GET /wp-json/wp/v2/<type>/<id>?context=edit&_fields=id,acf` |
| `update_fields` | Changes some fields of an item: `fields` is an object of field names and their new values, up to 50 fields and 100,000 bytes of JSON. The other fields are left as they are. The result has the values before and after, so a change can be put back (`before` is read just before the change; if someone else changes the same fields in between, it is not what was overwritten) | `GET` the fields, then `POST /wp-json/wp/v2/<type>/<id>` with `{"acf": {...}}` |

- **Set up ACF first**: ACF 5.11 or later is needed. ACF shows a field group in the REST API only when **Show in REST API** is turned on in the field group's settings (it is off by default), and only on the items its location rules include. In ACF 6.8.12 and later, the REST API can also be turned off for the whole site (**ACF** → **Settings**). Fields that are not shown cannot be read or changed. When an item has no fields, or a name is not one of them, the tools say so and list the item's fields
- **Values**: `update_fields` takes the values in the form `get_fields` returns with `format: light`. For example: text and numbers as they are; an image or file as its attachment ID (upload it first with `upload_media`); a gallery or relationship as an array of IDs; true/false as a boolean; a date as `Ymd` (such as `20261220`); a link as an object with `title`, `url` and `target`; a group as an object of its sub fields; a repeater as an array of rows. A group, repeater or flexible content field is replaced as a whole, so give all of it (each row of flexible content needs `acf_fc_layout`). `null` empties a field (for an image or file field, ACF 6.0.4 or later: older versions may not accept it). ACF checks some values (for example an e-mail field) and the site answers 400; the error says which value and why
- **Only known names**: ACF ignores names that are not its fields, so `update_fields` first reads the item's fields and refuses names that are not among them, sending nothing
- **The change is live**: on a published post, a changed field shows on the site at once. WordPress also counts it as an update of the post (its modified date changes)
- **Who can use it**: the WordPress user of the site in mcp-rs needs to be allowed to edit the item (for example, an Editor for others' posts). The tools read with `context=edit`, so reading needs that too. Users' fields are not read or changed (users are personal data, and mcp-rs does not let plugins change users). ACF's options pages are not in the REST API, so the plugin cannot use them
- `get_fields` is marked read-only, so mcp-rs lets it send only `GET`. `update_fields` is not, so MCP clients that ask before running such tools ask you first
- When changing fails after the request may have reached the site (the site answered with success but the rest of the answer could not be read, it answered with a server error (5xx), or the request failed while waiting for the answer), the error says so: check with `get_fields` before trying again. If the site's answer to the change lacks a field that was changed, or has no fields at all (for example, Show in REST API was turned off in between), the result does not guess their values: they are left out of `after` and listed in `unconfirmed`, and the note asks you to check with `get_fields`
- `update_fields` sends two requests in one call (it reads the fields, then changes them). Keep the site's `timeout_seconds` (in `[handlers.wordpress.sites.<name>]`, 30 seconds by default) short and the plugin's `call_timeout_seconds` long enough, for example `timeout_seconds = 10` and `call_timeout_seconds = 60` (as below). The time also counts waiting for an earlier call to the same plugin to finish: call the tools one at a time. If a call still reaches `call_timeout_seconds`, the error comes from mcp-rs (`did not respond within ... seconds`) and does not say whether the fields were changed, and the change may still be made: check the item in WordPress's editor, or with `get_fields`, before trying again. The request that was sent may still be under way for a while (mcp-rs can also be waiting on its rate limit), so an old value seen soon after does not prove that nothing was changed, and the change may still be saved later, over an edit made in between. Until you see the new values, treat the result as unknown: check again a little later before trying again or editing those fields. When the call ran out while a request to the site was under way, mcp-rs also stops the plugin (see [What mcp-rs enforces](#what-mcp-rs-enforces)), so its tools (`get_fields` too) fail until mcp-rs restarts; check in the editor then, or restart mcp-rs first. A call that ran out while waiting for an earlier call has sent nothing, and the plugin keeps running

Build it from a clone of the repository:

```bash
cargo build --release --manifest-path plugins/acf/Cargo.toml
# the program: plugins/acf/target/release/mcp-rs-acf (.exe on Windows)
```

Then name the site (`blog` below is the `<name>` of `[handlers.wordpress.sites.<name>]`; `default` when `url` is written directly in `[handlers.wordpress]`):

```toml
[handlers.wordpress.sites.blog]
# url and the credentials, as they are
timeout_seconds = 10

[[plugins]]
name = "acf"
command = "C:/tools/mcp-rs-acf.exe"   # where you put the program
wordpress_sites = ["blog"]
allow_site_writes = true   # it changes the site; needed while the plugin is unverified (v0.34.0 and later)
call_timeout_seconds = 60
```

- With more than one site in `wordpress_sites`, every tool takes `site`
- The plugin does not connect to the internet itself (mcp-rs sends its requests), so it can also run in a container with `network = "none"`; the repository does not publish an image for it

### The WooCommerce plugin

From v0.34.0, the mcp-rs repository also has a plugin for the WordPress plugin [WooCommerce](https://woocommerce.com/): [`plugins/woocommerce`](https://github.com/n-takatsu/mcp-rs/tree/develop/plugins/woocommerce). Like the Redirection plugin, it uses [`wordpress_sites`](#using-a-wordpress-site-registered-in-mcp-rs), so it uses a site registered in mcp-rs without being given its password, and WooCommerce's REST API keys (consumer key and secret) are not needed. Use it to read and change the shop's products: their prices, sales and stock. It does not read or change orders or customers (they are personal data). With the config below, mcp-rs offers its tools as `woocommerce__<tool>`.

| Tool (offered as `woocommerce__<tool>`) | What it does | Request to the site |
|---|---|---|
| `get_products` | Lists products with their ID, name, SKU, type, status, prices, stock and categories. Narrow it with `search`, `sku`, `category` (an ID), `status`, `stock_status`, `type` or `on_sale`; sort with `orderby` and `order`. `per_page` is 1 to 100 (20 by default); the result has `total` and `total_pages` | `GET /wp-json/wc/v3/products` |
| `get_product` | Reads one product: also its sale dates, descriptions, attributes, images and, for a variable product, the IDs of its variations | `GET /wp-json/wc/v3/products/<id>?context=edit` |
| `get_variations` | Lists the variations of a variable product (such as sizes or colours), with their attributes, prices and stock | `GET /wp-json/wc/v3/products/<product_id>/variations?context=edit` |
| `get_product_categories` | Lists the product categories (ID, name, slug, parent, number of products), for `category` and `categories` | `GET /wp-json/wc/v3/products/categories` |
| `create_product` | Adds a simple product. It is a **draft** unless `status` is given, so it does not show in the shop until you publish it | `POST /wp-json/wc/v3/products` |
| `update_product` | Changes some fields of a product; the others are left as they are. The result has the values before and after, so a change can be put back | `GET` the product, then `PUT /wp-json/wc/v3/products/<id>` |
| `update_variation` | Changes some fields of a variation, in the same way | `GET` the variation, then `PUT /wp-json/wc/v3/products/<product_id>/variations/<id>` |

- **What can be changed**: `name`, `sku`, `status`, `regular_price`, `sale_price`, `date_on_sale_from`, `date_on_sale_to`, `manage_stock`, `stock_quantity`, `stock_status`, `backorders`, `short_description`, `description` and `categories` (a variation: the same without `name`, the descriptions and `categories`, and its `status` is `publish` or `private`, which turns it off). `categories` is a list of category IDs and replaces the product's categories. Images, attributes, shipping and tax settings are not changed by the plugin
- **Values**: prices are text or numbers in the shop's currency without its symbol, such as `"1980"` or `"19.99"`; `sale_price: ""` ends a sale. Sale dates are in the site's time zone: `2026-12-24` (a date that exists, written `YYYY-MM-DD`) is the start of that day for `date_on_sale_from` and the end of that day for `date_on_sale_to`, and a time can be given as `2026-12-24T09:00:00`; `""` or `null` removes the date. `stock_quantity` sets the number in stock (it is not added to the current number)
- **Checked before sending**: the tools read the product first and refuse, sending nothing, a sale price that is not lower than the regular price (or that has no regular price), a sale that ends before it starts, `stock_quantity` or `backorders` while WooCommerce does not count the stock (give `manage_stock: true` too) or while a variation's stock is counted on its product (`manage_stock` is `"parent"`: change the product with `update_product`), `stock_status` while it does (WooCommerce sets it from `stock_quantity`), and prices of a variable or grouped product, which WooCommerce does not keep (change the variations with `update_variation`)
- **The change is live**: a change to a published product shows in the shop at once, and `status: "publish"` publishes a product. Orders change the stock too: `before` is read just before the change, so if an order (or someone else) changes the same fields in between, it is not what was overwritten. When the answer to a change lacks a changed field, the result does not guess its value: the field is listed in `unconfirmed`
- **Who can use it**: the WordPress user of the site in mcp-rs needs to be allowed to manage products, for example an Administrator or a Shop manager. Reading products with `context=edit` needs that too
- `get_products`, `get_product`, `get_variations` and `get_product_categories` are marked read-only, so mcp-rs lets them send only `GET`. The others are not, so MCP clients that ask before running such tools ask you first
- When a change fails after the request may have reached the site (the site answered with success but the rest of the answer could not be read, it answered with a server error (5xx), or the request failed while waiting for the answer), the error says so: check with `get_product` or `get_variations` before trying again, and for `create_product`, check with `get_products` (search for its name), so that the product is not added twice
- The change tools send two requests in one call (`update_product` and `update_variation` read the item, then change it). Keep the site's `timeout_seconds` short and the plugin's `call_timeout_seconds` long enough, as for [the ACF plugin](#the-acf-plugin) (`timeout_seconds = 10` and `call_timeout_seconds = 60` below); what to check when a call still reaches `call_timeout_seconds` is the same

Build it from a clone of the repository:

```bash
cargo build --release --manifest-path plugins/woocommerce/Cargo.toml
# the program: plugins/woocommerce/target/release/mcp-rs-woocommerce (.exe on Windows)
```

Then name the site (`shop` below is the `<name>` of `[handlers.wordpress.sites.<name>]`; `default` when `url` is written directly in `[handlers.wordpress]`):

```toml
[handlers.wordpress.sites.shop]
# url and the credentials, as they are
timeout_seconds = 10

[[plugins]]
name = "woocommerce"
command = "C:/tools/mcp-rs-woocommerce.exe"   # where you put the program
wordpress_sites = ["shop"]
allow_site_writes = true   # it changes the site; needed while the plugin is unverified (v0.34.0 and later)
call_timeout_seconds = 60
```

- With more than one site in `wordpress_sites`, every tool takes `site`
- The plugin does not connect to the internet itself (mcp-rs sends its requests), so it can also run in a container with `network = "none"`; the repository does not publish an image for it

## Managing plugins from the command line

From v0.32.0, `mcp-rs plugin` lists, disables, enables and removes the plugins in the config file, searches the [MCP Registry](https://registry.modelcontextprotocol.io) for servers to use as plugins, and adds them:

```sh
mcp-rs plugin list                 # name, enabled or not, trust level, how it runs, image or command
mcp-rs plugin disable example      # enabled = false
mcp-rs plugin enable example       # enabled = true
mcp-rs plugin remove example       # removes the [[plugins]] entry, with [plugins.container] and the other tables under it
mcp-rs plugin search filesystem    # --limit <n> (default 10), --registry <url>
mcp-rs plugin add io.github.github/github-mcp-server   # --name <name>, --registry <url>; see Adding a server from the registry
mcp-rs plugin ui                   # a page in your browser to list, enable, disable, remove, search and add; see Managing plugins in your browser
mcp-rs plugin keyring set example  # see Keeping API keys in the OS credential store
```

- `list`, `add`, `enable`, `disable` and `remove` use the config file given with `--config <path>`; without it, the file in `MCP_RS_CONFIG`, or `~/.config/mcp-rs/config.toml`. Use the file your MCP client uses (see [Before you add a plugin](#before-you-add-a-plugin))
- `add`, `enable`, `disable` and `remove` keep the comments in the config file, and keep the previous file as a backup copy next to it (`config.toml.bak-<date>-<time>`), like `mcp-rs init`. They do not write anything when nothing changes. While replacing the file, they lock `.config.toml.mcp-rs-lock` next to it, so two commands run at the same time do not undo each other's change (`mcp-rs init` and `mcp-rs database-keyring set` use the same lock). If another command holds the lock for more than 10 seconds, they stop with an error instead of waiting. The lock file stays; it is empty and safe to leave
- `list` shows a process plugin's command and the number of its arguments, not the arguments themselves, so a token written in `args` does not end up in the terminal or its logs
- A running mcp-rs applies the change within a few seconds (see [Changing plugins while mcp-rs runs](#changing-plugins-while-mcp-rs-runs))
- `search` does not change the config file. For each server, it shows the packages it can be started from (for example `npm`, `pypi`, or a Docker image, which can run in [`[plugins.container]`](#running-a-plugin-in-a-container)) and the environment variables it requires. mcp-rs starts plugins over standard input/output only, so servers offered only over HTTP (remote) cannot be used as plugins. To use one, run `mcp-rs plugin add` with its name, or add `[[plugins]]` by hand as described above
- Anyone can publish to the MCP Registry, and mcp-rs does not check the servers there. A plugin runs someone else's program: prefer running it in a container, with `network = "none"` or [`"allowlist"`](#reaching-only-some-hosts), and read [What mcp-rs enforces](#what-mcp-rs-enforces)

### Managing plugins in your browser

`mcp-rs plugin ui` opens a page in your browser that lists the plugins in the config file (as `list` does) and enables, disables or removes them (as `enable`, `disable` and `remove` do, with the same backup copy and lock). It also searches the MCP Registry and adds servers: choose **Add** on a result, and the page asks the same questions as [`mcp-rs plugin add`](#adding-a-server-from-the-registry), one at a time, shows the `[[plugins]]` entry, and adds it after you confirm. Your answers stay in mcp-rs; secret values (API keys) are not shown again, and go to the OS credential store as with `add`. `--registry <url>` works as for `search` and `add`. If the config file changes after the page shows the list (for example, edited by hand), the page changes nothing and asks you to check the list again. It runs until you press Ctrl+C in its terminal. `--config <path>` works as for the other commands; `--no-open` prints the page's address without opening the browser.

The page can change the config file, so mcp-rs keeps other sites from using it:

- It listens on `127.0.0.1` only, on a free port chosen each time
- The address it prints and opens (`http://127.0.0.1:<port>/ui/<code>/`) works once: only that page gets a session token, which the page keeps for its tab (in `sessionStorage`, which belongs to `127.0.0.1:<port>` only) and the address changes to `/ui/`. Someone who sees the address later (in the terminal, or in the arguments of the program that opens the browser) cannot use it. The token is not kept in a cookie, which the browser would also send to other services on `127.0.0.1`. To open the page in another tab or browser, run `ui` again. The code and the token are made anew each time
- The page sends the token in a header with each request; pages of other sites cannot read it, nor send that header without asking first (a CORS preflight), which mcp-rs does not answer
- Requests with another `Host` than `127.0.0.1:<port>` are refused (against DNS rebinding), and so are changes from another origin
- The page loads nothing from other sites, runs no inline scripts, cannot be shown in another page's frame, and does not send its address to other sites (`Referrer-Policy: no-referrer`)

### Adding a server from the registry

`mcp-rs plugin add <server name>` takes the name as `search` shows it (for example `io.github.github/github-mcp-server`), asks a few questions in the terminal, shows the `[[plugins]]` entry it will add, and adds it after you confirm:

- A server with a Docker image runs in a container (`[plugins.container]`). The image is pinned by its digest (`ghcr.io/github/github-mcp-server:2.3.0@sha256:...`), found with `docker buildx imagetools inspect` without downloading the image. If the digest cannot be found (for example without Docker Buildx), `add` asks whether to write the image with its tag only; the default is not to add the plugin
- For a container, `add` asks whether the server needs to reach the internet. If it does, enter the hosts it may reach (`api.github.com:443`, separated by commas): `add` writes `network = "allowlist"` and `allowed_hosts`. Otherwise it writes `network = "none"`
- Of the arguments the registry gives for `docker run`, only environment variables (`-e NAME=value`) are used. The others (such as `-p` or `-v`) are not, and `add` tells you which: they could weaken the isolation. Add [`mounts`](#running-a-plugin-in-a-container) yourself if the server needs files
- A server with only an npm or PyPI package runs as a process with `npx` or `uvx`, with your permissions and without isolation. `add` says so and adds it only if you answer `y`. The package's version is pinned (`pkg@1.2.3`, `pkg==1.2.3`): a package without an exact version in the registry (none, `latest`, `^1.2`) is refused. So is a package name that is not a plain npm or PyPI name (such as a URL or a git reference), and a package from another package registry than npmjs.org or pypi.org (`npx` and `uvx` would run a package with the same name from the default one). The arguments the registry gives for `npx` or `uvx` themselves are not used (they could make it fetch the package from somewhere else); `add` tells you which. Node.js (`npx`) or uv (`uvx`) must be installed and in `PATH` when you run `add`. Since mcp-rs does not pass its own environment variables to plugins, `add` writes the full path of `npx` or `uvx` as `command`, and in `env` the variables they need, taken from the environment you run `add` in: `PATH` (only the folders of `npx` or `uvx` and, for `npx`, of `node`, which `npx` runs on, and the system folders) and your home folder (`HOME`; on Windows `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `TEMP` and `TMP`). The registry cannot set these, nor `PATH`-like variables
- `add` asks for the environment variables and arguments the registry lists. Secret values (marked `isSecret` in the registry) are not written in the config file: they are stored in the OS credential store and passed with `keyring` (see [Keeping API keys in the OS credential store](#keeping-api-keys-in-the-os-credential-store)). An argument that needs a secret value is not added; `add` tells you which. A value from the registry that contains `${...}` is not written either, since a plugin with `${...}` in `env` is not started (v0.33.0 and later; up to v0.32.0, mcp-rs would have replaced it with its own environment variable). Neither is a variable that changes how the program that starts the plugin runs (such as `LD_PRELOAD`, `HTTPS_PROXY`, `NODE_OPTIONS` or `npm_config_registry`): a container plugin's variables pass through the `docker` process too
- Before asking whether to add the entry, `add` shows the plugin's [trust level](#trust-levels). For an `unverified` plugin, it also says what that means, and the default answer is not to add it (from v0.34.0; before, the default was to add it)
- If the config file writes the plugins as `plugins = [...]`, the new plugin is added to that list
- The plugin is named after the last part of the server name (`github-mcp-server`); use `--name <name>` for another name. If the config file already has a plugin with the name, nothing is written
- `add` checks the new entry as mcp-rs does when it starts before writing it. It writes the config file first, then the credential store, so `mcp-rs uninstall` finds the entry even if storing failed (run `mcp-rs plugin keyring set <name> --config <path>` then, with the same config file)
- To run the plugin on Kubernetes, or with other settings, edit the entry after adding it. After changing the settings of a plugin with `keyring`, run `mcp-rs plugin keyring set <name>` again

## Running a plugin in a container

Add a `[plugins.container]` section after the `[[plugins]]` entry. mcp-rs then starts the plugin with `docker run -i` and talks to it over standard input/output, the same way as a child process.

```toml
[[plugins]]
name = "fs"
args = ["/projects"]                   # passed to the image's ENTRYPOINT

[plugins.container]
image = "mcp/filesystem"
mounts = [
  { source = "C:/Users/me/Documents", target = "/projects" },   # read-only by default
]

# Optional:
# network = "none"          # default. "allowlist" (v0.32.0 and later) reaches only allowed_hosts; "bridge" reaches every address
# memory = "512m"           # default
# pids_limit = 256          # default
# cpus = "1.0"              # default: no limit
# read_only = true          # default: the container's root filesystem is read-only
# user = "1000:1000"        # default: the image's user
# docker_command = "docker" # for example, "podman"
```

- `image`: mcp-rs does not download images (`--pull=never`), so that the first start does not run into `call_timeout_seconds` and the image does not change without notice. Run `docker pull <image>` before starting mcp-rs, and again when you want to update it
- `command` and `args`: In container mode, `command` is the program to run inside the container. Leave it out to use the image's own command; `args` are then passed to the image's `ENTRYPOINT`
- `working_dir`: The folder inside the container (must start with `/`)
- `env`: Passed into the container, the same as for a child process. The values are not put on the `docker` command line, so other users cannot see them in the process list. Names such as `PATH`, `HOME` and `DOCKER_*` cannot be used, because mcp-rs passes those to the `docker` command itself
- `mounts`: The only host folders the plugin can see. `source` must be an absolute path that exists; `target` is the path inside the container. Mounts are read-only unless you set `read_only = false`

By default, mcp-rs starts the container with:

| Option | Effect |
|---|---|
| `--network=none` | No network access, unless you set `network` |
| `--cap-drop=ALL`, `--security-opt=no-new-privileges` | No Linux capabilities, and no way to gain them |
| `--read-only`, `--tmpfs=/tmp:rw,noexec,nosuid,size=64m` | Only `/tmp` (64 MB, in memory) is writable |
| `--memory=512m`, `--pids-limit=256` | Limits on memory and number of processes |
| `--rm`, `--init` | The container is removed when the plugin stops |

When mcp-rs stops the plugin (or exits, in STDIO or HTTP mode, including on Ctrl+C, and on SIGTERM from `docker stop` or `systemctl stop` on Linux and macOS, even while plugins are still starting), it also runs `docker rm -f` on the container and waits up to 10 seconds for it to finish. From v0.32.0, a signal received while a plugin is still starting stops that start at once (the rest of the plugins are not started), instead of waiting for it to finish starting (up to `start_timeout`, 30 seconds by default), and starts the cleanup at once. This makes it much more likely that the cleanup ends within the grace period of `docker stop` (10 seconds by default), but does not guarantee it: the 10 seconds that mcp-rs waits for the cleanup are counted from when it starts stopping the plugins, and a container that was still being created is removed again 3 seconds later. When mcp-rs itself runs in a container, give it more time to stop, for example `docker stop --timeout 30`, or `stop_grace_period: 30s` in Docker Compose; if it takes longer and mcp-rs is still running when those 10 seconds end (it is not killed first, for example by `docker stop` after its grace period), the log warns you to remove the container by hand. Containers are named `mcp-rs-<plugin name>-<random>` and labeled `mcp-rs.plugin=<plugin name>`, so you can list them with `docker ps --filter label=mcp-rs.plugin` (and the networks of `network = "allowlist"` with `docker network ls --filter label=mcp-rs.plugin`).

If the plugin cannot start (for example, Docker is not running or the image has not been pulled), the warning says so, and Docker's own message is in the log lines that start with `[plugin <name>]`.

### Reaching only some hosts

A plugin that calls an outside API needs the network, but with `network = "bridge"` it can send what it receives from the AI client to any address. From v0.32.0, `network = "allowlist"` relays its traffic (through `HTTPS_PROXY`) only to the hosts and ports you list (see below for what this does not cover):

```toml
[plugins.container]
image = "example/search-mcp@sha256:..."   # pin the image by digest
network = "allowlist"
allowed_hosts = ["api.example.com:443"]   # host:port; "*.example.com:443" also allows its subdomains
# egress_proxy_image = "ghcr.io/n-takatsu/mcp-rs:0.34.0"   # default: the image of this mcp-rs version
# allow_unisolated_gateway = true   # only for Docker older than 28 or Podman; see below
```

mcp-rs then:

1. creates an internal Docker network (`docker network create --internal`, named `mcp-rs-<plugin name>-<random>-net`), from which containers cannot reach the outside. On Docker 28 or later, its gateway is also isolated (`com.docker.network.bridge.gateway_mode_ipv4=isolated`), so that the plugin cannot reach services on the Docker host through the gateway address. mcp-rs decides this by the engine version (`docker version`): on an older engine, the plugin does not start unless `allow_unisolated_gateway = true` is set (then mcp-rs creates the network without it and warns in the log), and when the version cannot be read, the plugin does not start
2. creates a second, ordinary network (`mcp-rs-<plugin name>-<random>-out`) and starts an egress proxy in a second container (`mcp-rs-<plugin name>-<random>-egress`), on both networks. The proxy is mcp-rs itself (`mcp-rs egress-proxy`), from the mcp-rs Docker image of the same version, with the same restrictions as the plugin (no capabilities, read-only)
3. starts the plugin on the internal network, with `HTTPS_PROXY` and `HTTP_PROXY` (and the lower-case names) set to the proxy

The proxy relays only `CONNECT host:port` (the way HTTPS goes through a proxy) to a host and port in `allowed_hosts`. After that, it passes the bytes through as a TCP tunnel without decrypting or checking them, so traffic that is not TLS also reaches an allowed host and port: what it limits is the destination. It looks up the name itself and does not connect when the name points to a loopback, private, link-local or other non-public address, so an allowed name that points to such an address does not reach it. An allowed name that points to a public address of the Docker host or of another of your machines is still connected to, on the allowed port. Plain HTTP requests to the proxy (`GET http://...`) and IP addresses are refused. The proxy's messages, including each allowed and refused connection, are in the log lines that start with `[plugin <name>/egress]`. When the plugin stops, mcp-rs removes both containers and both networks.

Before using it:

- Pull the proxy image as well, the same as the plugin image: `docker pull ghcr.io/n-takatsu/mcp-rs:<version>` (the version of your mcp-rs, without the `v`), or set `egress_proxy_image`
- It needs Docker 25 or later (the proxy is started with two `--network` options)
- The plugin's `name` can be at most 36 characters, because the proxy's container name is used as a host name
- The plugin must use the proxy settings in `HTTPS_PROXY`. Most HTTP libraries do; a plugin that ignores them cannot reach the allowed hosts (but may still reach services on the Docker host, see below)
- Pin the plugin image by digest (`image@sha256:...`): an image name such as `:latest` can point to different contents later

What it does not protect:

- A plugin can still send data to the allowed hosts themselves
- On Docker older than 28 (or another engine, such as Podman, that does not support the isolated gateway), the plugin could reach services on the Docker host at the internal network's gateway address without going through the proxy (on Docker 29.9 without the isolated gateway, this was checked to be possible). From v0.32.0, mcp-rs does not start such a plugin, and says why. To start it anyway, set `allow_unisolated_gateway = true` in `[plugins.container]`; mcp-rs then warns in the log, and you should not leave services without authentication listening on all addresses of that host. If the plugin has `keyring`, run `mcp-rs plugin keyring set` again after adding it, because the setting is tied to the entry
- A tunnel through which nothing passes in either direction for 5 minutes is closed, so that connections left open do not use up the proxy (it relays up to 256 at a time). A connection that keeps passing data is not closed
- Name lookups of the plugin are answered by Docker's own DNS server. On Docker 29.9, it does not look up outside names for an internal network (checked); other versions may differ, and then a plugin may be able to send small amounts of data in DNS queries
- It applies to container and Kubernetes plugins only (for Kubernetes, see [Reaching only some hosts on Kubernetes](#reaching-only-some-hosts-on-kubernetes)). A child-process plugin has no isolation
- Limiting the network does not stop prompt injection: a plugin can still write instructions for the AI in its tool descriptions and results. Do not use a plugin you do not trust in the same conversation as tools that change things (WordPress, `[database]` with `allow_write`); check what such tools are about to do before you approve them; and in HTTP mode, give separate API keys the tools they need

## Running a plugin on Kubernetes

Add a `[plugins.kubernetes]` section after the `[[plugins]]` entry. mcp-rs then uses `kubectl` to start the plugin as a Kubernetes Job, and connects to it with `kubectl attach -i`. This works both when mcp-rs runs on your own computer and when mcp-rs itself runs in the cluster (in HTTP mode, with a ServiceAccount). `kubectl` must be installed where mcp-rs runs.

```toml
[[plugins]]
name = "search"
command = "python"
args = ["-m", "my_mcp_server"]
# keyring = "search"   # API keys. Needs context and namespace below; then run mcp-rs plugin keyring set search

[plugins.kubernetes]
image = "registry.example.com/my-mcp-server:1.0"

# Optional:
# namespace = "mcp-plugins"          # default: the current namespace of your kubeconfig
# context = "my-cluster"             # default: the current context of your kubeconfig
# network = "none"                   # default. "allowlist" (v0.32.0 and later) reaches only allowed_hosts; "allow" lets the plugin use the network
# memory = "512Mi"                   # default
# cpu = "500m"                       # default
# run_as_user = 65532                # default. 0 (root) is not allowed
# read_only = true                   # default: the root filesystem is read-only
# image_pull_policy = "IfNotPresent" # Always, IfNotPresent or Never
# start_timeout_seconds = 120        # default. Waiting for the pod (including the image pull) and for the plugin to start
# kubectl_command = "kubectl"
```

- `command` and `args`: The same as in a container. They replace the image's command (`CMD`); the image's `ENTRYPOINT` is kept. Leave both out to use the image's own command
- `env`: The values are stored in a Secret that belongs to the Job, and deleted with it. They are sent to `kubectl` on its standard input, never on its command line. Names may contain only letters, digits, `-`, `.` and `_`
- `kubectl` runs with mcp-rs's own environment variables (for `KUBECONFIG` and the credential plugins of your cluster). They do not reach the plugin
- `[plugins.container]` and `[plugins.kubernetes]` cannot be used together. Host folders cannot be mounted

What mcp-rs creates:

| Resource | Details |
|---|---|
| NetworkPolicy `mcp-rs-plugin-deny-all` | Created once per namespace when `network = "none"` or `"allowlist"`. Blocks all traffic to and from pods labeled `mcp-rs.network=none` |
| Job `mcp-rs-<plugin name>-<random>` | `backoffLimit: 0` (never restarted), deleted by Kubernetes 60 seconds after it finishes |
| Secret (same name as the Job) | Only when `env` is set (or `network = "allowlist"`). Owned by the Job from the moment it is created: mcp-rs creates the Job suspended, then the Secret, then resumes the Job. If the Job is gone, Kubernetes deletes the Secret |
| Pod `<Job name>-egress` and NetworkPolicies `<Job name>` and `<Job name>-egress` | Only when `network = "allowlist"` (see below). Owned by the Job, like the Secret |

The plugin's pod runs with:

| Setting | Effect |
|---|---|
| `runAsNonRoot`, `runAsUser`/`runAsGroup: 65532` | Not root, even if the image's user is root |
| `capabilities.drop: [ALL]`, `allowPrivilegeEscalation: false`, `seccompProfile: RuntimeDefault` | No Linux capabilities, no way to gain them, and the runtime's system call filter |
| `readOnlyRootFilesystem`, `/tmp` as a 64 Mi in-memory `emptyDir` | Only `/tmp` is writable |
| `resources.limits` | Memory 512Mi and CPU 500m |
| `automountServiceAccountToken: false`, `enableServiceLinks: false` | No access token for the Kubernetes API, and no environment variables describing the cluster's services (Kubernetes still sets the API server's address, such as `KUBERNETES_SERVICE_HOST`) |
| Label `mcp-rs.network=none` | Covered by the NetworkPolicy above (unless `network = "allow"`) |

When mcp-rs stops the plugin (or exits, in STDIO or HTTP mode), it runs `kubectl delete` on the Job and the Secret (and, with `network = "allowlist"`, the proxy's pod and both NetworkPolicies) and waits up to 10 seconds for it to finish. A tool call still in progress when mcp-rs exits ends with an error. If mcp-rs is killed, the plugin's standard input closes, the plugin exits, and Kubernetes deletes the Job 60 seconds later.

If mcp-rs is killed while it is starting a plugin with `env` or `network = "allowlist"` (before it resumes the suspended Job), the Job stays suspended and is not deleted, and neither are its Secret and, with `network = "allowlist"`, the proxy's pod and both NetworkPolicies. The proxy's pod keeps running and counts toward the namespace's quotas, but accepts connections only from the plugin's pod, which never starts. Look for such Jobs (`SUSPENDED` is `true`), and delete them: Kubernetes then deletes what it owns. Listing Jobs needs `list` on `jobs`, which the Role below does not grant (mcp-rs does not need it), so run these as a user who has it, such as the namespace's administrator. Add `-n` and `--context` with the `namespace` and `context` of `[plugins.kubernetes]` if you set them:

```sh
kubectl get jobs -l mcp-rs.plugin -n mcp-plugins --context my-cluster \
  -o custom-columns=NAME:.metadata.name,SUSPENDED:.spec.suspend
kubectl delete job <Job name> -n mcp-plugins --context my-cluster
```

> **NetworkPolicy needs a network plugin that enforces it.** Most clusters do (for example, Calico and Cilium; also kind's default network, kindnet, from kind v0.24.0; v0.23.0 and earlier do not enforce it). On a cluster whose network plugin ignores NetworkPolicy, `network = "none"` and `network = "allowlist"` have no effect. Check with your cluster administrator.
>
> NetworkPolicies add up: a pod may receive or send whatever any policy that selects it allows. If another NetworkPolicy in the namespace selects the plugin's pod (for example, one with an empty `podSelector` that allows all outgoing traffic), the plugin can also send that traffic, and `network = "none"` and `network = "allowlist"` no longer limit it. Use a namespace for plugins in which no other policy allows their pods to send traffic.
>
> A NetworkPolicy takes effect only after the network plugin has applied it, and the Kubernetes API does not tell when that has happened. Right after `mcp-rs-plugin-deny-all` (and, with `network = "allowlist"`, the plugin's own policy) is first created, a plugin pod that starts before the policy is in effect on its node may be able to send traffic for that short time. Creating `mcp-rs-plugin-deny-all` in the namespace in advance (for example, by starting a plugin with `network = "none"` once, and waiting a while before using other plugins) reduces this risk, but does not guarantee it: Kubernetes guarantees isolation only for pods created after the network plugin has processed the policy, which cannot be observed.
>
> Even where it is enforced, traffic between a pod and the node it runs on may still be allowed: Kubernetes leaves this to the network plugin. For example, on a single-node kind cluster, the plugin can still open a connection to the API server, which runs on the same node. The plugin has no service account token, so the API server treats it as an anonymous user.

The user or ServiceAccount that `kubectl` runs as needs these permissions in the namespace:

```yaml
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: mcp-rs-plugins
  namespace: mcp-plugins
rules:
  - apiGroups: ["batch"]
    resources: ["jobs"]
    verbs: ["get", "create", "patch", "delete"]
  - apiGroups: [""]
    resources: ["secrets"]
    verbs: ["create", "delete"]
  - apiGroups: ["networking.k8s.io"]
    resources: ["networkpolicies"]
    verbs: ["get", "create", "patch", "delete"]
  - apiGroups: [""]
    resources: ["pods"]
    verbs: ["get", "list", "watch", "create", "delete"]
  - apiGroups: [""]
    resources: ["pods/attach"]
    verbs: ["create"]
```

Until v0.29.0, mcp-rs needed `patch` on `secrets` instead of `get` and `patch` on `jobs`. `get` and `patch` on `jobs` are used only for plugins with `env` or `network = "allowlist"` (`kubectl patch` reads the Job before changing it). `create` and `delete` on `pods`, and `delete` on `networkpolicies`, are used only with `network = "allowlist"` (from v0.32.0).

A Role cannot limit `create` and `delete` to the names mcp-rs uses, so these permissions apply to every Job, Secret, pod and NetworkPolicy in the namespace. Whoever can use them (or takes over mcp-rs's credentials) can delete other workloads there, and NetworkPolicies that protect them, including `mcp-rs-plugin-deny-all`. Give mcp-rs a namespace of its own for plugins, without other workloads, and do not grant these permissions in a shared namespace.

Plugins with `env` or `network = "allowlist"` need Kubernetes 1.22 or later (the Job's `spec.suspend`, on by default since 1.22). Other plugins do not use it.

### Reaching only some hosts on Kubernetes

From v0.32.0, `network = "allowlist"` works on Kubernetes as well, with the same `allowed_hosts` and `egress_proxy_image` as [in a container](#reaching-only-some-hosts):

```toml
[plugins.kubernetes]
image = "registry.example.com/search-mcp@sha256:..."   # pin the image by digest
network = "allowlist"
allowed_hosts = ["api.example.com:443"]
# egress_proxy_image = "ghcr.io/n-takatsu/mcp-rs:0.34.0"   # default: the image of this mcp-rs version
```

mcp-rs then, before the plugin's pod starts (the Job is created suspended):

1. starts the egress proxy (`mcp-rs egress-proxy`) in a pod of its own, `<Job name>-egress`, with the same restrictions as the plugin (not root, no capabilities, read-only, no service account token), and waits until it listens (on IPv6 and IPv4, whichever the node supports)
2. labels the plugin's pod for `mcp-rs-plugin-deny-all` (as with `network = "none"`), and creates a NetworkPolicy for it that allows outgoing traffic only to the proxy's pod on port 3128. Unless another policy allows more (see above), the plugin cannot reach anything else, not even the cluster's DNS server. Because `mcp-rs-plugin-deny-all` stays, the plugin's traffic stays blocked even if this policy is deleted before the pod has stopped
3. creates a NetworkPolicy for the proxy's pod that accepts connections only from this plugin's pod. mcp-rs does not limit the proxy's own outgoing traffic: the proxy decides where to connect, and does not connect to non-public addresses (such as other pods, services and nodes). If a policy in the namespace blocks outgoing traffic of all pods, allow the proxy's pod (label `mcp-rs.egress-proxy`) to send to the cluster's DNS server (port 53) and to the ports in `allowed_hosts`; otherwise the plugin's requests fail
4. sets `HTTPS_PROXY` and `HTTP_PROXY` (and the lower-case names) of the plugin to the proxy's pod IP address (in the Job's Secret, with `env`), and resumes the Job

The proxy runs in a separate pod, not in the plugin's pod, because a NetworkPolicy applies to a whole pod and cannot tell its containers apart. The proxy's pod and both NetworkPolicies are owned by the Job, so Kubernetes deletes them with it. The proxy's messages, including each allowed and refused connection, are in its pod's log: `kubectl logs <Job name>-egress`.

On a kind cluster with Calico, a test plugin reached an allowed host, was refused (403) for another host and for plain HTTP (405), and could not connect directly to an outside address, to the cluster's DNS server, to the API server's service address or to the node.

Before using it:

- Make the proxy image available to the cluster, the same as the plugin image: `ghcr.io/n-takatsu/mcp-rs:<version>` (the version of your mcp-rs, without the `v`), or a copy in your own registry with `egress_proxy_image`
- The plugin must use the proxy settings in `HTTPS_PROXY`, and must not need to look up the allowed host's name itself: most HTTP libraries send the name to the proxy (`CONNECT api.example.com:443`) without looking it up
- The proxy's pod counts toward the namespace's quotas (memory limit 64Mi, CPU 250m)

What it does not protect: the same as [in a container](#reaching-only-some-hosts) (data sent to the allowed hosts themselves, and prompt injection). In addition, it has no effect where the network plugin does not enforce NetworkPolicy (see above), and where the network plugin allows traffic between a pod and its node.

If the plugin cannot start (for example, the image cannot be pulled, or the pod does not start within `start_timeout_seconds`), the warning says why, and `kubectl`'s own message is in the log lines that start with `[plugin <name>]`.

## Changing plugins while mcp-rs runs

From v0.32.0, mcp-rs checks the config file every few seconds while it runs. When `[[plugins]]` changes, it starts the plugins that were added or enabled, stops the ones that were removed or disabled, and restarts the ones whose settings changed. The other plugins keep running. This covers changes made with `mcp-rs plugin add`, `enable`, `disable`, `remove` and `ui`, and changes made by hand.

- In STDIO mode, mcp-rs then tells the MCP client that the tools changed (`notifications/tools/list_changed`), and clients that support it (such as Claude Desktop and Claude Code) read the list again. In HTTP mode, mcp-rs cannot send this notification; clients read the list again when it expires (`ttlMs`, one minute for MCP 2026-07-28 clients), or when they reconnect
- A plugin that cannot start is shown by `mcp_rs_status`, as at startup. It is tried again each time the config file is saved (even with the same content), so after fixing what it needs (for example, installing its command), save the config file again. Once it starts, it is no longer shown as failed. A config file that cannot be read (for example, with a TOML error while you edit it) is ignored until it can be read again, and the plugins keep running as they were; the log says so
- A plugin that is restarted, or added again, gets a new connection: a call to it that was running is stopped
- Only `[[plugins]]` is applied this way. Other changes (WordPress, `[database]`, `[server]`, HTTP mode) take effect when mcp-rs restarts
- Storing new values with `mcp-rs plugin keyring set` does not change the config file when the plugin already has `keyring`: restart mcp-rs, or change the plugin's `[[plugins]]`, to use them
- Changing the config file can start programs. mcp-rs reads the file only from where it was started with (`--config`, `MCP_RS_CONFIG` or the default place), but anyone who can write that file can now start a plugin without a restart. Keep it writable only by you
- mcp-rs watches the config file it started with. When it started without one (STDIO mode, with no config file yet), a config file made later, and its `[[plugins]]`, are used only after mcp-rs restarts
- To turn this off, set `reload_plugins = false` in `[server]`. Then mcp-rs reads the plugins once, when it starts

## How tools appear

Each tool is offered as `<plugin name>__<tool name>`, and its description starts with `[plugin: <name>]`. For example, the plugin `example` with a tool `search` becomes `example__search`. If a plugin tool has the same name as a built-in tool or another plugin's tool, the one registered first is used and a warning is logged. Built-in handlers are registered before plugins.

A tool whose name is not a valid MCP tool name is left out with a warning (v0.29.0 and later): `<plugin name>__<tool name>` may have only letters, digits, `_`, `-` and `.`, and at most 128 characters. Names with spaces, control characters or `*` would otherwise reach the log, the audit log, and the tool names allowed for API keys.

**Tool descriptions are written by the plugin.** The AI client reads them to decide when to use a tool, so a plugin can put instructions in them, for example to call another tool or to send data somewhere (tool poisoning). mcp-rs passes descriptions on as they are and does not check them. Add only plugins you trust, read their tool descriptions (the client shows them, or ask it to list the tools), and limit API keys to the tools they need.

Only tools are relayed. A plugin's resources, prompts, and notifications (such as `notifications/tools/list_changed`) are not. mcp-rs reads the tool list of a plugin once, when the plugin starts (or restarts, see [Changing plugins while mcp-rs runs](#changing-plugins-while-mcp-rs-runs)).

mcp-rs asks plugins for MCP protocol version 2025-11-25, and also works with plugins that answer with an older version (2025-06-18, 2025-03-26, or 2024-11-05). A plugin that answers with any other version fails to start. Tool definitions are passed on with `title`, `outputSchema`, and `annotations`, and tool results with `content`, `structuredContent`, and `isError`. Other fields of a plugin's tool definitions (such as `icons` and `execution`, added in 2025-11-25) are not passed on. The newer fields are passed on only to clients that use version 2025-06-18 or later. For clients that use version 2024-11-05, mcp-rs removes them, and replaces content types that version does not have (resource links and audio) with text. The same information is in `content`. For those clients, if a result has an empty `content` and only `structuredContent`, mcp-rs puts `structuredContent` into `content` as JSON text. A plugin result without `content` is refused as invalid, as before (`content` is required by the protocol). Up to version 0.18.4, mcp-rs used version 2024-11-05 with every client, and did not pass on these fields.

## What mcp-rs enforces

- **Isolation (container and Kubernetes only)**: See [Running a plugin in a container](#running-a-plugin-in-a-container) and [Running a plugin on Kubernetes](#running-a-plugin-on-kubernetes)
- **Environment**: mcp-rs does not pass its own environment variables to the plugin. WordPress credentials and `WORDPRESS_MASTER_PASSWORD` stay in mcp-rs (also with `wordpress_sites`), and so do the keys of `api_sites`. Only the variables in `env` and in its `keyring` entry are passed (on Windows, `SystemRoot` too, because some programs cannot start without it)
- **Rate limiting**: Tool calls to each plugin are rate limited, with the same defaults as WordPress
- **Read-only marks**: A plugin marks its own tools as read-only (`readOnlyHint`). In HTTP mode, an API key or token limited to `@read_only` does not get the plugin's tools, because mcp-rs cannot check the marks (v0.27.0 and later). Set `trust_annotations = true` after checking the plugin's tools, or allow them by name. MCP clients still see the marks as the plugin sent them
- **Audit log**: Every plugin tool call is recorded, whether it succeeds or fails, in the same audit log file as WordPress tool calls (see [Audit Log](../security/#audit-log))
- **Timeout**: If the plugin does not answer within `call_timeout_seconds`, the call fails. A late answer is discarded
- **Cancellation**: When an MCP client cancels a plugin tool call in STDIO mode (`notifications/cancelled`), mcp-rs does not send the answer to the client. From v0.32.0, it also tells the plugin: when the request was already sent, mcp-rs sends the plugin `notifications/cancelled` with the id that mcp-rs gave the request, and stops waiting for the answer, so the next request does not wait for it; an answer that comes later is skipped. When the request was not sent yet (it was waiting for an earlier call to the same plugin), mcp-rs does not send it. The call is recorded in the audit log with the result `CANCELLED`. mcp-rs never stops in the middle of sending a request, which would cut the connection to the plugin. A plugin that does not handle `notifications/cancelled` keeps working on the call. Other tools that are not marked read-only (`readOnlyHint: true`, from a handler whose marks mcp-rs trusts), such as WordPress tools that change content, run to the end, so that a change is never left out of the audit log; read-only tools are stopped right away. While such a call runs, `ping` is still answered at once (as long as the client keeps reading mcp-rs's output); other requests wait until the call ends (v0.30.0 and later)
- **Response size**: A message larger than `max_response_bytes` is discarded and the call fails
- **Output separation**: The plugin's standard error is written to the mcp-rs log (at the `info` level). From v0.32.0, values that mcp-rs passed to the plugin (`env` and its `keyring` entry, 6 characters or longer; not `MCP_RS_WORDPRESS_SITES` or `MCP_RS_API_SITES`, whose site names are not secret) are replaced with `***` there, in case the plugin writes them in an error message. From v0.33.0, every non-empty value of the `keyring` entry is hidden whatever its length, and so are values in the plugin's `args` that are 6 characters or longer: the part after the first `=` of an argument (such as `--token=...`), and the argument right after an option whose name contains `token`, `key`, `secret`, `password`, `passwd`, `auth` or `credential` (such as `--api-key <value>`; the whole argument, even if it contains `=`). A value with line breaks is also hidden line by line, as below. Other arguments, such as a folder or package name, are not hidden. A line longer than 8 KB is not logged (only a note that it was left out), because a value cut at the limit could not be replaced. A value with line breaks is also hidden line by line (but, as with other values, a line shorter than 6 characters is not hidden, because hiding it would also hide unrelated text). This hides only the values as they were passed: a plugin that changes or encodes a value before writing it is not covered, so check the log before sharing it. Anything on its standard output that is not JSON-RPC is logged and ignored, so it never reaches your MCP client

## When something goes wrong

- **The plugin cannot start** (the command is not found, or it does not answer `initialize` and `tools/list` within `call_timeout_seconds`): mcp-rs logs a warning and starts without that plugin
- **The plugin exits or stops responding later**: mcp-rs keeps running. Calls to that plugin's tools return an error that says the plugin is not running. Restart mcp-rs to start the plugin again. mcp-rs does not restart plugins automatically
- **Requests from the plugin** (such as sampling): mcp-rs answers that they are not supported, except `mcp-rs/wordpress/request` from a plugin with `wordpress_sites` (see [Using a WordPress site registered in mcp-rs](#using-a-wordpress-site-registered-in-mcp-rs)) and `mcp-rs/api/request` from a plugin with `api_sites` (see [Using another site's API without giving the plugin its key](#using-another-sites-api-without-giving-the-plugin-its-key))

## Notes

- Claude Desktop may start mcp-rs twice. Each mcp-rs starts its own plugin processes (or containers), so you may see two of each. Each mcp-rs stops its plugins when it exits
- For a plugin that runs on Node.js, set `command` to `node.exe` (or `node`) and put the server's script in `args`. `npx` does not work as `command` without `PATH` and other variables, which mcp-rs does not pass (`mcp-rs plugin add` writes them for you)
