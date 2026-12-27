---
layout: page
title: WordPress Integration
permalink: /docs/wordpress/
nav_order: 4
---

# WordPress Integration

{: .no_toc }

**[Home]({{ site.baseurl }}/) > [Documentation]({{ site.baseurl }}/docs/) > WordPress Integration**

Complete WordPress REST API integration with advanced media management capabilities.
{: .fs-6 .fw-300 }

## Table of contents

{: .no_toc .text-delta }

1. TOC
{:toc}

---

## Overview

MCP-RS provides comprehensive WordPress integration through the WordPress REST API, enabling AI agents to perform content management tasks with full featured image support.

## Features

## 📝 Content Management

- **Advanced Post Creation**: Create posts and pages with comprehensive options
- **Post Type Support**: Both posts (blog articles) and pages (static content)
- **Status Control**: Draft, publish, private, and scheduled posts
- **SEO Integration**: Meta fields for Yoast SEO and other plugins
- **Post Retrieval**: Get all published posts with metadata
- **Complete CRUD**: Create, read, update, and delete operations
- **Blocks and Markdown**: Read a post as editor blocks and change one block (`get_post` with `format` `blocks`, `update_post_block`); write the body in Markdown (`content_format`) (v0.33.0 and later)
- **Bulk Replace**: Replace a text in the content of many posts at once, after a dry run (`replace_in_posts`; v0.33.0 and later)
- **Copying between sites**: Copy a post or page with its images, categories and tags from one registered site to another, as a draft (`copy_post_between_sites`; v0.33.0 and later). See [Copying a post to another site](#copy-between-sites)
- **Comment Management**: List comments by status, approve, mark as spam, reply, and delete (v0.30.0 and later), and sort many comments at once (`update_comments`; v0.33.0 and later)
- **Checking before publishing**: Get a preview URL for a draft, check the title, description and image that social media will show (`check_post` with `check` `social_preview`), and draft posts announcing it (`announce_post`) (v0.33.0 and later). See [Checking a post before publishing](#before-publishing)
- **Abilities API**: List and run the abilities that WordPress and its plugins offer (`get_abilities`, `get_ability_result`, `run_ability`), such as SEO plugin values (v0.33.0 and later). See [Abilities API](#abilities)
- **Plugin REST APIs**: Read and change data through the REST API routes that plugins add (`get_rest_data`, `run_rest_request`), only in the namespaces allowed in the config (v0.33.0 and later). See [Plugin REST APIs](#plugin-rest-api)
- **Site search, plugins and themes**: Search the published content across post types (`search_site`), and list the plugins and themes (`get_site_info`) (v0.33.0 and later). See [Site search, plugins and themes](#site-info)
- **Reusable blocks and patterns**: List, read and create reusable blocks (`get_reusable_blocks`, `create_reusable_block`), and read the block patterns that the theme and plugins offer (`get_block_patterns`) (v0.33.0 and later). See [Reusable blocks and patterns](#patterns)
- **Site maintenance**: Run the Site Health checks (`check_site`), list media that no post seems to use (`get_media` with `unused`), list the authors (`get_site_info`), and export a post as Markdown (`get_post` with `format` `markdown`) (v0.33.0 and later). See [Site maintenance](#maintenance)
- **Navigation menus**: List the menus and their items, and add, change, move and remove items (`get_menus`, `create_menu_item`, `update_menu_item`, `delete_item`) (v0.33.0 and later). See [Navigation menus](#menus)
- **SEO checks**: Check a post's headings, internal links and images without alt text (`check_post` with `check` `structure`), list the images without alt text (`get_media` with `missing_alt`), and find posts not updated for a long time (`get_posts` with `modified_before`) (v0.33.0 and later). See [Checking headings, links and images](#post-structure)
- **Links to other sites**: Find the broken and redirected links to other sites in the published posts, post by post, a part at a time (`check_external_links`; v0.34.0 and later). See [Checking links to other sites](#external-links)
- **Page speed**: Measure how fast a published page of the site loads with Google PageSpeed Insights, and get the performance score, Core Web Vitals and the largest opportunities (`measure_page_speed`) (v0.33.0 and later). See [Measuring page speed](#page-speed)

## 🖼️ Media Management

- **File Upload**: Upload images, documents, and media files
- **Featured Images**: Set and manage post featured images
- **Multiple Formats**: Support for JPEG, PNG, GIF, PDF, and more
- **Base64 or Local Files**: Upload base64-encoded data, or a local file from an allowed folder (`upload_allowed_dirs`)
- **Shrinking and WebP**: Shrink a JPEG, PNG or WebP image and convert it to WebP before it is sent (`max_width`, `max_height`, `convert_to`, `quality`; v0.33.0 and later)

## 🔐 Security

- **Application Passwords**: Secure authentication with WordPress
- **Timeout Handling**: Configurable request timeouts
- **Retry Logic**: Automatic retry for transient failures (up to 3 attempts). Create and delete requests are not resent after a timeout or server error, since WordPress may already have processed them
- **Error Handling**: Comprehensive error reporting

## 🏷️ Category & Tag Management

- **Term Operations**: Create, read, update, and delete categories, tags and the terms of custom taxonomies with one set of tools (`get_terms`, `create_term`, `update_term`; v0.33.0 and later; `delete_item` to delete)
- **Hierarchical Categories**: Support for parent-child category relationships

## ⚙️ Advanced Features

- **Structured API**: Clean parameter structures for maintainable code
- **Flexible Updates**: Partial updates with optional parameters
- **Meta Data Support**: Custom fields and SEO metadata
- **Post Scheduling**: Future publication with ISO8601 timestamps

## Configuration

Add WordPress configuration to your `mcp-config.toml`:

```toml
[handlers.wordpress]
url = "https://your-wordpress-site.com"
username = "your_username"
password = "your_application_password"
enabled = true
timeout_seconds = 30

# Optional: tool calls are rate limited per WordPress site (defaults shown)
[handlers.wordpress.rate_limit]
requests_per_second = 10
burst_size = 20
enabled = true
```

`enabled = true` is required: without it, the WordPress tools are not registered (and `${...}` is not expanded), with no error.

`url` is the site address only. A subdirectory such as `https://example.com/blog` is fine, but a query (`?lang=ja`) or fragment (`#...`) is refused at startup, because mcp-rs appends the REST API path (`/wp-json/wp/v2/...`) to the URL and it would end up inside the query (v0.30.0 and later).

To keep the Application Password out of the config file in plaintext:

- `keyring = "<name>"` instead of `username`/`password`: read them from the OS credential store (Windows Credential Manager, macOS Keychain, Secret Service). This works the same whether Claude Desktop, Claude Code, or a terminal starts mcp-rs. See [OS Credential Store](../security/#os-credential-store)
- `${WORDPRESS_PASSWORD}`: read an environment variable. Claude Desktop passes only the variables in `env` of its JSON config. See [Which environment variables reach mcp-rs](../security/#which-environment-variables-reach-mcp-rs)
- `encrypted_credentials`: see [Encrypted WordPress Credentials](../security/#encrypted-wordpress-credentials)

When `enabled = true`, one of `username`/`password`, `keyring`, or `encrypted_credentials` must be set, otherwise startup fails.

To let `upload_media` read local files with `file_path`, list the folders it may read from. It is disabled when the list is empty (the default). Startup fails if a listed folder does not exist.

```toml
[handlers.wordpress]
upload_allowed_dirs = ["C:/Users/me/Pictures/blog"]
```

### Choosing which tools are listed {#tool-groups}

The more tools a client lists, the harder it is for the AI to choose the right one. From v0.35.0, mcp-rs lists 23 tools by default (22 for WordPress, and `mcp_rs_status`), and lists the others only when the config asks for them. To list more, add their groups to `tool_groups` and restart mcp-rs:

```toml
[handlers.wordpress]
tool_groups = ["menus", "settings"]   # or ["all"]
```

| Group | Tools |
|---|---|
| `abilities` | `get_abilities`, `get_ability_result` (also listed when `abilities` is set): see [Abilities API](#abilities) |
| `menus` | `get_menus`, `create_menu_item`, `update_menu_item`: see [Navigation menus](#menus) |
| `blocks` | `get_reusable_blocks`, `create_reusable_block`, `get_block_patterns`: see [Reusable blocks and patterns](#patterns) |
| `links_and_speed` | `check_external_links`, `measure_page_speed`: see [Checking links to other sites](#external-links) and [Measuring page speed](#page-speed) |
| `settings` | `get_settings`, `update_settings`: see [Site Settings](#site-settings) |
| `all` | All of the groups above |

Three tools do nothing without another setting, so they are listed only with it, not by `tool_groups`:

- `run_ability`: when `abilities` lists at least one ability
- `get_rest_data`: when `rest_namespaces` allows `GET` in a namespace
- `run_rest_request`: when `rest_namespaces` allows another method in a namespace

**Updating from v0.34.0**: if you use any of the tools in the groups, add `tool_groups`. `tool_groups = ["all"]` lists the same tools as before, except the three above when their setting is missing. A call to a tool that is not listed returns an error that names the setting to add. `mcp_rs_status` and `mcp-rs check` show the groups that are not listed, and `mcp-rs check` warns when the `tools` of an API key or the `scope_tools` of an access token name a tool that is not listed.

- `tool_groups` chooses what is listed; it is not a permission. To limit what a caller may do in HTTP mode, use `tools` (see [Security](../security/))
- In the Claude Desktop extension, enter the groups in **More tools**, separated by commas
- `delete_item` can delete a menu item without the `menus` group

### Custom post types {#custom-post-types}

Plugins add post types such as products (WooCommerce) and events, and taxonomies such as product categories. mcp-rs uses a custom post type only when it is listed in `post_types` (v0.30.0 and later), so the AI does not change products or other content by accident:

```toml
[handlers.wordpress]
post_types = ["product"]
```

- `post` and `page` are always allowed. With `sites`, a site without its own `post_types` uses the one in `[handlers.wordpress]`, and a site with `post_types = []` uses only `post` and `page`. The `post_type` argument of the tools lists the types allowed on any of the sites; each site accepts only its own
- `get_site_info` with `type` `post_types` lists the site's post types and taxonomies, and shows which ones mcp-rs may use
- A listed type can be passed as `post_type` to `get_posts`, `get_post`, `create_post`, `update_post`, `delete_item` with `type` `post` and the revision tools. The tools show only the allowed types in `post_type`
- The post type must be in the REST API under `/wp/v2` (the type's `show_in_rest`). Types with their own API, such as WooCommerce products in `wc/v3` on some sites, are refused with the reason
- `get_site_info` with `type` `taxonomies` lists the taxonomies with their `rest_base`, and `get_terms` lists the terms of one. `create_post` and `update_post` take `terms`, such as `{"product_cat": [12, 15]}`, to set the terms of the listed taxonomies. A taxonomy that is not registered for the post type is refused with the valid ones (WordPress would ignore it). A term ID that is not in the taxonomy is refused too, before the post is changed: WordPress would skip it and still remove the other terms (v0.30.0 and later). `get_post` shows them for a custom post type. `get_terms` takes the taxonomy's name or `rest_base`; if a name of one taxonomy is the `rest_base` of another, the one with that `rest_base` is read. `create_term`, `update_term` and `delete_item` with `type` `term` create, change and delete the terms of custom taxonomies too (v0.33.0 and later; see [Categories, tags and other terms](#terms))
- A post type without the editor (no `content`) can be used too. `get_post` then says that the type has no content field instead of showing empty content
- The WordPress user's capabilities still apply: the Application Password user must be allowed to edit the post type

### Using more than one site {#sites}

One mcp-rs can use several WordPress sites (v0.30.0 and later). Write every site in its own `[handlers.wordpress.sites.<site>]` table, and keep only the settings for all sites in `[handlers.wordpress]`:

```toml
[handlers.wordpress]
enabled = true
default_site = "blog"               # the site used when a tool call names none
timeout_seconds = 30                # optional: for every site, unless a site sets its own

[handlers.wordpress.sites.blog]
url = "https://blog.example.com"
keyring = "blog"

[handlers.wordpress.sites.shop]
url = "https://shop.example.com"
keyring = "shop"
```

- **Tools**: the tools stay the same. A tool that only some sites list (see [Choosing which tools are listed](#tool-groups)) is also listed, and its `site` offers only those sites; when the default site is not one of them, `site` is required. Each tool gets a `site` argument: `get_posts` with `site: "shop"` reads the shop's posts. Without `site`, `default_site` is used, so ask the AI to name the site when it is not the default. One tool is added: `copy_post_between_sites` (v0.33.0 and later; see [Copying a post to another site](#copy-between-sites)). `get_debug_log` is listed when a site has `debug_log` (v0.34.0 and later; see [Trying changes on a disposable site](#sandbox))
- **`[handlers.wordpress]`**: `enabled = true` turns on all the sites. `default_site` is required when two or more sites are used. `timeout_seconds`, `rate_limit`, `upload_allowed_dirs`, `post_types`, `abilities`, `rest_namespaces` and `tool_groups` apply to every site that does not set its own. A site with `upload_allowed_dirs = []`, `post_types = []`, `abilities = []`, `rest_namespaces = []` or `tool_groups = []` does not use the ones in `[handlers.wordpress]`: `upload_allowed_dirs = []` turns off `file_path` for that site. Write `url` and the credentials (`keyring`, `username`/`password`, `encrypted_credentials`) only in the sites' tables
- **Each site**: `url` and the credentials, and optionally `timeout_seconds`, `rate_limit`, `upload_allowed_dirs`, `post_types`, `abilities`, `rest_namespaces` and `tool_groups`. Write `enabled = false` to stop using one site; its credentials are then not read. Site names use lowercase letters, digits, `_` and `-`, up to 32 characters
- **Credentials**: each site has its own, preferably a dedicated user with an Application Password on that site. Store them with `mcp-rs wordpress-keyring set <name>` for each site
- **Rate limit and audit log**: each site has its own rate limit. The audit log records the site's URL with each tool call
- `mcp-rs check` checks each site, and `mcp_rs_status` lists them. `mcp-rs uninstall` offers to delete each site's entry in the OS credential store
- Resources (`wordpress://posts` and others) and resource templates (`wordpress://post/{id}` and others) read the default site only
- In HTTP mode, the tool limits of an API key or access token apply to every site: a key allowed `get_posts` can read the posts of all the sites
- `WORDPRESS_URL`, `WORDPRESS_USERNAME` and `WORDPRESS_PASSWORD` do not change a config file with `sites`
- [`mcp-rs init`](../guides/#mcp-rs-init) sets up the first site in the one-site form (`url` and `keyring` directly in `[handlers.wordpress]`), and then asks whether to add another site. From v0.30.0, adding one asks for a name for the site you have (it moves to `[handlers.wordpress.sites.<name>]` and becomes `default_site`, so tool calls without `site` still go to it), and for the new site's URL, credentials (kept in the OS credential store) and name. The rest of the config file and its comments are kept, with a backup copy. When the config file has a password in plain text, `init` asks whether to delete the backup copy, and deletes it unless you answer n: answer n to keep it for going back to the previous file. Run `mcp-rs init` again and keep the config file to add more sites later. To change the default site, edit `default_site`

With one site, `url` and the credentials can still be written directly in `[handlers.wordpress]`, as in the examples above. That site is named `default`, and the tools get no `site` argument.

#### Copying a post to another site {#copy-between-sites}

`copy_post_between_sites` copies a post or page from one site to another, for example a post written on staging to production (v0.33.0 and later; only when two or more sites are used). Name the sites with `from_site` and `to_site`, and the post with `post_id` (and `post_type`: `post` by default, or `page`):

```json
{
  "tool": "copy_post_between_sites",
  "arguments": { "from_site": "staging", "to_site": "production", "post_id": 123 }
}
```

- **What is copied**: the title, content, excerpt and slug (the original text, as the editor has it, when the source site's credentials can edit the post), and the featured image with its alt text. Categories and tags are copied for posts: they are matched by name on the target site. IDs that the source site does not list (for example, a deleted tag) are not set, and the result lists them
- **Password-protected posts are not copied**: the password cannot be copied, so the copy would be readable without it. The call is refused before anything is created on the target site. Remove the password on the source site first if the copy may be read by anyone. A post of a type with neither content nor an excerpt is also refused when mcp-rs cannot read it with edit rights, because then whether it has a password cannot be checked
- **Draft by default**: the copy is a draft. Pass `status` (`pending`, `private` or `publish`) to change it. Scheduling is not available: schedule the copy afterwards with `update_post`
- **Copying the same post twice**: the copy is refused when the target site already has a post (in any status but trash, including statuses that plugins add, except the internal ones that WordPress does not list) with the same slug, and the error names it. Pass `allow_duplicate: true` to copy anyway. A draft without a slug cannot be checked: the result says so. One mcp-rs runs copies one at a time, so two copies of the same post at once do not both pass the check. It accepts up to 4 copies at once (running and waiting together) and refuses more until they finish. `from_site` and `to_site` must be different sites: two site names with the same `url` are refused too
- **Categories and tags the target site does not have** are not created: they are left out, and the result lists them. Pass `create_missing_terms: true` to create them (they are visible on the target site as soon as they are created, even while the copy is a draft). Parent categories are not copied
- **Images in the content**: images stored on the source site (the same scheme, host and port as its `url`) are uploaded again to the target site, and the `src` and `href` values that are exactly those URLs are changed to the new ones. The media ID in the content (`wp-image-N`, and `"id"` in the image block) is changed only when every image with that ID was uploaded again as the same new media; otherwise it is kept. Up to 20 images per call; the others keep the source URL. When the target site answers an upload without the file URL, the content keeps the source URL, but the media is still used as the featured image when it is the same file. Images stored elsewhere (a CDN, another site) are kept as they are. Pass `rehost_images: false` to keep every URL as it is. Over HTTP, when a quarter of the time limit of the request (`response_timeout_seconds`) is left, the images not uploaded yet, and the featured image, are not copied and the content keeps their source URL, so that the post can still be created; the result says so (v0.34.0 and later). An image that cannot be uploaded (not a type `upload_media` accepts, larger than 10 MB, or not found) keeps the source URL, and the result lists it
- **Credentials**: the source site is read with its own credentials, and the target site is written with its own. Images are downloaded with the source site's credentials only from the source site's own address, and redirects are not followed, so the credentials are not sent elsewhere
- **Permissions**: the tool changes the target site, so it is not in `@read_only`. In HTTP mode, allow `copy_post_between_sites` by name in an API key's or access token's `tools`. As with the other tools, the limit applies to every site
- **Rate limit and audit log**: the call counts against the rate limit of both sites, and is recorded in the audit log with each site's URL (the source post's ID, and the new post's ID)
- **When something fails partway**: the error lists the categories, tags and media created on the target site for this copy, and, separately, the categories and tags that may have been created (the target site answered without their IDs: check them with `get_terms`). The post may have been created even when the answer did not arrive. Before copying again or deleting the media with `delete_item` with `type` `media`, look for it on the target site with `get_posts`, giving its `site` and the same `post_type` and `status` as the copy (`draft` by default: without `status`, `get_posts` lists only published posts). If you find it, read it with `get_post` to see which media its content and featured image use, and delete only the media it does not use. The copy keeps running to the end, and is recorded in the audit log, even when the MCP client stops waiting (for example, when an HTTP request times out)

### Trying changes on a disposable site {#sandbox}

Before an AI changes a theme or CSS on the real site, it can try the change on a disposable WordPress on your machine and read the PHP errors it causes (v0.34.0 and later). mcp-rs does not start the disposable site itself: you start it, for example with [wp-env](https://developer.wordpress.org/block-editor/reference-guides/packages/packages-env/) (it needs Docker and Node.js), and add it to mcp-rs as another site.

1. In a folder, write `.wp-env.json`. `themes` puts your theme's folder in the site, `mappings` puts the site's `wp-content/logs` in a folder on your machine, and `config` turns on the log there. `WP_ENVIRONMENT_TYPE = "local"` lets WordPress make Application Passwords without HTTPS:

   ```json
   {
     "themes": ["./my-theme"],
     "mappings": { "wp-content/logs": "./logs" },
     "config": {
       "WP_DEBUG": true,
       "WP_DEBUG_LOG": "/var/www/html/wp-content/logs/debug.log",
       "WP_DEBUG_DISPLAY": false,
       "WP_ENVIRONMENT_TYPE": "local"
     }
   }
   ```

2. Run `npx @wordpress/env start` in that folder. The site is at `http://localhost:8888`
3. Make an Application Password: `npx @wordpress/env run cli wp user application-password create admin mcp-rs --porcelain`, and store it with `mcp-rs wordpress-keyring set sandbox` (the site URL `http://localhost:8888`, the user `admin`, and the password printed)
4. Add the site to the config file, with the full path of the log. If your config has the one-site form (`url` and the credentials directly in `[handlers.wordpress]`), first move your site to its own table under `sites` and set `default_site` (see [Using more than one site](#sites)), or run `mcp-rs init` and add the site there:

   ```toml
   [handlers.wordpress.sites.sandbox]
   url = "http://localhost:8888"
   keyring = "sandbox"
   debug_log = "C:/wp-sandbox/logs/debug.log"
   ```

5. Ask the AI to copy posts from the real site with `copy_post_between_sites` (`to_site: "sandbox"`), to try the change with `site: "sandbox"`, and to read the errors with `get_debug_log`. Run `npx @wordpress/env destroy` to delete the site when you are done

- **`http://` only on this machine**: mcp-rs connects to WordPress over HTTPS, except to `localhost`, `127.x.x.x` and `[::1]`, where nothing sent leaves the machine. Such a site is not redirected anywhere else, and is reached without a proxy (`HTTP_PROXY` and the like are not used). `mcp-rs init` and `mcp-rs wordpress-keyring set` accept these URLs too. Plugins' `wordpress_sites` still need `https://`. `measure_page_speed` cannot measure such a site, because PageSpeed Insights cannot reach your machine
- **`get_debug_log`**: listed only when a site has `debug_log`. With more than one site, `site` must name such a site when the default site has none. It reads only the file at `debug_log`, on the machine mcp-rs runs on: the full path of the file, which may not exist yet (WordPress writes it at the first error). With `sites`, write `debug_log` in the site's table. It returns the last `lines` lines (100 by default, up to 500) from the last 256 KB of the file, only those that contain `contains` (ignoring case) when given, and cuts lines over 1,000 characters. It does not show where the file is
- **Hidden values**: before returning the lines, `get_debug_log` replaces values that look like passwords, tokens, secret keys, Authorization and Cookie values, user names and passwords in URLs, Application Passwords and JWTs with `[REDACTED]`, and email addresses with `[EMAIL]`, and says in how many lines. It cannot find every secret or other personal data (such as names in a copied post), so read the log of a real site only when that is acceptable. Reading the log of a server elsewhere is not available yet ([#924](https://github.com/n-takatsu/mcp-rs/issues/924))
- **Permissions**: `get_debug_log` changes nothing, so it is in `@read_only`, and is recorded in the audit log like the other tools

## Prompts {#prompts}

From v0.30.0, mcp-rs offers prompts: ready-made requests that you pick in the client (for example from the "+" menu in Claude Desktop) instead of typing them. They ask the AI to confirm with you before changing anything.

- **Draft a blog post** (`draft_post`): give a topic and optional notes. The AI picks categories and tags from the site and creates a draft, without publishing it
- **Review a post's SEO** (`review_post_seo`): give a post ID. The AI checks the title, slug, excerpt, headings and links (with `check_post` with `check` `structure` from v0.33.0, when the client may use it; the prompt needs only `get_post`) and suggests changes, and changes the post only after you approve
- **Moderate comments** (`moderate_comments`): optionally a post ID. The AI goes through the comments awaiting moderation and suggests what to do with each
- **Draft social media posts for a post** (`announce_post`): give a post ID, and optionally the platforms (X, Bluesky, Threads and Facebook by default) and notes. The AI reads the post, checks it with `check_post` with `check` `social_preview`, and writes one post for each platform within its length limit. It does not post anything (v0.33.0 and later)

With more than one site, each prompt also takes `site`. The prompts are in English; the AI answers in the language you use.

## Setting up Application Passwords

Create the Application Password for a WordPress user with only the role the AI client needs, preferably a dedicated user:

| Role | What the AI client can do | Use when |
|------|---------------------------|----------|
| Contributor | Write and edit its own drafts. Cannot publish, and cannot upload media | You review and publish every post yourself |
| Author | Also publish its own posts and upload media | You want the AI client to publish |
| Editor, Administrator | Also edit and publish other users' posts and pages. They have `unfiltered_html`, so posts may contain `<script>` | Avoid |

The content the AI client writes comes partly from what it reads: a web page, a comment, or a post can contain instructions that make it write something else (prompt injection). With Editor or Administrator, such content can publish a post with `<script>` that runs in your visitors' browsers at once. With Contributor, nothing is published until you do it, and WordPress removes `<script>` from what a Contributor or an Author saves.

1. Go to **WordPress Admin** → **Users** → **Profile**
2. Scroll to **Application Passwords** section
3. Enter application name (e.g., "MCP-RS Integration")
4. Click **Add New Application Password**
5. Copy the generated password to your config

## Available Tools

Not all of these tools are listed by default: see [Choosing which tools are listed](#tool-groups).

### Tools merged in v0.34.0 {#tools-merged-in-v0340}

v0.34.0 merged the tools that read the same kind of thing, the five tools that delete, and three tools that change something another tool also changes, so that the AI client has fewer tools to choose from: 58 tools became 38 (37 for WordPress, and `mcp_rs_status`). Tools are merged only with tools of the same kind: a tool that only reads is still read-only (`readOnlyHint`), the only merged tool that deletes is `delete_item`, and a tool that changes is merged only into a tool that changes. So `@read_only` in `tools` (see [Limiting tools](../security/)) and the client's confirmation before a change work as before.

| Up to v0.33.0 | From v0.34.0 |
|---------------|--------------|
| `wordpress_health_check` | `check_site` with `check` `connection` |
| `get_site_health` | `check_site` with `check` `site_health` |
| `get_plugins`, `get_themes`, `get_users`, `get_post_types`, `get_taxonomies` | `get_site_info` with `type` `plugins`, `themes`, `users`, `post_types` or `taxonomies` |
| `get_post_markdown` | `get_post` with `format` `markdown` |
| `get_post_blocks` | `get_post` with `format` `blocks` |
| `check_post_structure` | `check_post` with `check` `structure` |
| `check_social_preview` | `check_post` with `check` `social_preview` |
| `get_revision` | `get_revisions` with `revision_id` |
| `compare_revisions` | `get_revisions` with `from_revision_id` (and `to_revision_id`) |
| `get_media_item` | `get_media` with `media_id` |
| `get_unused_media` | `get_media` with `unused` `true` |
| `get_menu_items` | `get_menus` with `menu_id` |
| `delete_post` | `delete_item` with `type` `post`, and `id` in place of `post_id` |
| `delete_comment` | `delete_item` with `type` `comment`, and `id` in place of `comment_id` |
| `delete_media` | `delete_item` with `type` `media`, and `id` in place of `media_id` |
| `delete_term` | `delete_item` with `type` `term`, and `id` in place of `term_id` |
| `delete_menu_item` | `delete_item` with `type` `menu_item`, and `id` in place of `item_id` |
| `set_featured_image` | `update_post` with `featured_media_id` in place of `media_id` |
| `update_comment` | `update_comments` with `comments`: a list of one `{comment_id, status, content}` |
| `set_front_page` | `update_settings` with `show_on_front` in place of `show`, `page_on_front` in place of `page_id`, and `page_for_posts` in place of `posts_page_id` |

The names of v0.33.0 are not in the list of tools any more, but mcp-rs accepts them during v0.34.0 with the arguments they had, runs the new tool, and adds a note to the result that the name will be removed in the next version. Replace them in prompts and scripts.

- **`tools` of an API key or access token** (HTTP mode): a name of v0.33.0 written there still allows that name, and only what that tool could do (`delete_post` deletes posts, not media). The client does not see the tool in the list, so replace the name; `mcp-rs check` lists the ones that are left. A new name allows everything the new tool does: `delete_item` deletes posts, comments, media, terms and menu items; `get_site_info` lists plugins, themes, users, post types and taxonomies; `get_media` also reads one file and lists unused files; `get_revisions` also reads and compares revisions; `get_menus` also lists a menu's items; `get_post` also returns Markdown and the list of blocks; `update_settings` also changes the front page, as it did before; `update_comments` also changes a comment's text. To let a key delete only posts, give the WordPress user a role that may do only that
- **Resources**: `wordpress://media/{id}` now belongs to `get_media` (it was `get_media_item`). A key that names only `get_media_item` can no longer read it: add `get_media`
- **Audit log**: a call is recorded under the name it was called with. For `delete_item`, the entry also has `target_type` (`post`, `comment`, `media`, `term` or `menu_item`) next to `target_id`

### Tools renamed in v0.33.0

v0.33.0 merged tools that do the same thing, so that the AI client does not have to choose between them. This took the WordPress tools from 41 in v0.32.0 to 31; with the tools added in v0.33.0, there are 56:

| Up to v0.32.0 | From v0.33.0 |
|---------------|--------------|
| `create_advanced_post` | `create_post` (same parameters) |
| `create_post_with_categories_tags` | `create_post` |
| `create_post_with_featured_image` | `create_post` with `featured_media_id` |
| `create_post_with_embeds` | `create_post` with `youtube_urls` and `social_urls` |
| `update_post_categories_tags` | `update_post` |
| `get_categories`, `get_tags` | `get_terms` with `taxonomy` `category` or `post_tag` |
| `create_category`, `create_tag` | `create_term` with `taxonomy` |
| `update_category`, `update_tag` | `update_term` with `taxonomy`, and `term_id` in place of `category_id` or `tag_id` |
| `delete_category`, `delete_tag` | `delete_term` with `taxonomy`, and `term_id` in place of `category_id` or `tag_id` (from v0.34.0, `delete_item` with `type` `term`, `taxonomy`, and `id`) |
| `get_pages` | `get_posts` with `post_type` `page` |
| `get_all_content` | `get_posts` with `post_type` `all` |
| `set_front_page_to_posts` | `set_front_page` with `show` `posts` (from v0.34.0, `update_settings` with `show_on_front` `posts`) |

From v0.34.0, the old names no longer work: mcp-rs sends nothing to WordPress and returns an error that names the new tool. v0.33.0 still accepted them, without listing them. Change prompts and scripts that name them.

In HTTP mode, also change the `tools` of API keys and the `scope_tools` of access tokens: a key that lists only old names can no longer use those tools. `mcp-rs check` warns about the old names that are left (v0.34.0 and later). mcp-rs does not replace them by itself, because an API key or access token that lists a new tool can do all of what it does:

- `get_terms` and the other term tools work on every taxonomy, and `get_posts` lists pages too. The resources `wordpress://categories` and `wordpress://tags` belong to `get_terms` (see [Security](../security/))
- `update_post`, which changing only the categories and tags now needs, can also change the content and the status
- `create_post` can create pages and allowed custom post types, schedule posts with `date`, and set `meta`. mcp-rs cannot limit a key to creating posts with a title and content only. To keep the AI client from publishing, scheduling or creating pages, give the WordPress user the Contributor role: WordPress then refuses them, since a Contributor has neither `publish_posts` nor `edit_pages`. An Author can publish and schedule posts (see [Setting up Application Passwords](#setting-up-application-passwords))

## Core Content Management

### `create_post`

Create a WordPress post, page or custom post type item. Only `title` and `content` are required; the other parameters are optional.

From v0.33.0, this one tool replaces `create_advanced_post`, `create_post_with_categories_tags` and `create_post_with_featured_image`, with the parameters of `create_advanced_post`. See [Tools renamed in v0.33.0](#tools-renamed-in-v0330).

**Parameters:**
- `title` (string): Post/page title
- `content` (string): Post/page content (HTML or Gutenberg block markup, or Markdown with `content_format`)
- `content_format` (string, optional): `html` (the default) sends `content` as it is. `markdown` converts Markdown to editor blocks first. See [Markdown](#markdown) (v0.33.0 and later)
- `youtube_urls`, `social_urls` (arrays of strings, optional): Videos and social media posts to embed after the content. See [Embedding videos and social media posts](#embeds) (v0.33.0 and later)
- `post_type` (string, optional): "post" (投稿) or "page" (固定ページ), or a type listed in [`post_types`](#custom-post-types) [default: "post"]
- `status` (string, optional): "publish" (公開), "draft" (下書き), "pending" (レビュー待ち), "private" (非公開), "future" (予約投稿、`date`が必須), or a custom status registered on the site (for example by a plugin) [default: "draft"]
- `date` (string, optional): Publication date (ISO8601 format, required for "future" status)
- `categories` (array of IDs, optional): Category IDs. Refused for a post type without categories on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `tags` (array of IDs, optional): Tag IDs. Refused for a post type without tags on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `featured_media_id` (number, optional): Featured image media ID, from `upload_media` or `get_media`. If WordPress does not set it (for example, the ID does not exist), the item is still created: the result says so and gives the ID. Do not create it again; check the media ID and use `set_featured_image`
- `meta` (object, optional): Meta fields to set. WordPress saves only meta registered in its REST API and silently drops the rest; from v0.33.0 the result lists the meta that are not in the response, which may not have been saved, and says so when the response has no meta to check. Yoast SEO 29 registers its fields (`_yoast_wpseo_metadesc` and others), but older versions and other plugins may not. For SEO plugin values, use the plugin's abilities (see [Abilities API](#abilities)). ACF's fields are not set this way either: use [the ACF plugin of mcp-rs](../plugins/#the-acf-plugin) (v0.34.0 and later)
- `slug` (string, optional): URL slug, for example an English slug for a post with a Japanese title. If omitted, WordPress generates one from the title. See [Slugs](#slugs)
- `excerpt` (string, optional): A short summary of the post, shown in post lists and often used as the meta description. If omitted, WordPress makes one from the content (v0.30.0 and later). Posts and pages keep it. Custom post types without excerpt support do not: WordPress ignores it, and the result says that the excerpt was not saved. The item is still created, so do not create it again

**Example Usage:** a draft post with only a title and content:

```json
{
  "tool": "create_post",
  "arguments": {
    "title": "My New Blog Post",
    "content": "<p>This is the content of my post with <strong>HTML formatting</strong>.</p>"
  }
}

```

With categories, tags, a featured image and SEO fields:

```json
{
  "tool": "create_post",
  "arguments": {
    "title": "SEO-Optimized Post",
    "content": "<p>Content with SEO optimization</p>",
    "post_type": "post",
    "status": "draft",
    "categories": [1, 5],
    "tags": [10, 15, 20],
    "featured_media_id": 123,
    "meta": {
      "_yoast_wpseo_metadesc": "Custom meta description",
      "_yoast_wpseo_meta-robots-noindex": "1"
    }
  }
}

```

### Embedding videos and social media posts {#embeds}

`create_post` adds embedded YouTube videos and social media posts after the content (up to v0.32.0, `create_post_with_embeds`):

- `youtube_urls` (array of strings, optional): YouTube video URLs to embed as video players: `youtube.com/watch?v=…`, `youtu.be/…`, `youtube.com/embed/…`, `youtube.com/shorts/…`, `youtube.com/live/…` or `youtube-nocookie.com/embed/…` (Shorts, live and nocookie URLs from v0.30.0). A `youtube-nocookie.com` URL is embedded with `www.youtube-nocookie.com` (privacy-enhanced mode); the others with `www.youtube.com`. URLs in other forms are not added; the result lists them after `Not embedded (unsupported URL):` (v0.30.0 and later)
- `social_urls` (array of strings, optional): Social media URLs to embed: X/Twitter, Instagram posts (`instagram.com/p/…`), Facebook or TikTok. Other URLs are not added and are listed in the result in the same way. Both lists accept only URLs on the services' own hosts (for example `www.youtube.com` or `x.com`, not a URL on another site that contains these names)

With `content_format` `markdown`, the embeds are added after the converted content. mcp-rs adds each social media URL to the post on its own line, and WordPress decides how to show it. WordPress itself has not embedded Instagram or Facebook since 5.5.2, because Meta requires a developer app and an access token: those URLs stay plain links unless the site has a plugin that embeds them (for example one that takes the app ID and token). A successful result means that the URLs were added to the post, not that WordPress shows them as embeds. Check the post's preview to see how they look.

**Example Usage:**

```json
{
  "tool": "create_post",
  "arguments": {
    "title": "Rust Conference Highlights",
    "content": "<p>Here are the talks we enjoyed most.</p>",
    "youtube_urls": ["https://www.youtube.com/watch?v=dQw4w9WgXcQ"],
    "status": "draft"
  }
}
```

### `update_post`

Update an existing WordPress post.

**Parameters:**
- `post_id` (number): ID of the post to update
- `post_type` (string, optional): `post` (default) or `page`, or a type listed in [`post_types`](#custom-post-types). A page needs `"post_type": "page"`
- `title` (string, optional): New post title
- `content` (string, optional): New post content, replacing the whole body. To change one part of a long post, use [`update_post_block`](#blocks)
- `content_format` (string, optional): `html` (the default) sends `content` as it is. `markdown` converts Markdown to editor blocks first. See [Markdown](#markdown) (v0.33.0 and later)
- `excerpt` (string, optional): New excerpt, the short summary shown in post lists and often used as the meta description. `""` lets WordPress make one from the content again. `get_post` shows the current one. A custom post type without excerpt support does not keep it, and the result says so (v0.30.0 and later)
- `status` (string, optional): New post status: `publish`, `draft`, `pending`, `private`, or `future` (scheduled). `future` needs `date`, unless the post is already scheduled
- `date` (string, optional): Publication date, ISO8601 in the site's time zone (for example `2030-01-01T10:00:00`). See [Scheduling an existing post](#scheduling-an-existing-post) (v0.29.0 and later)
- `categories` (array of IDs, optional): New category IDs. Refused for a post type without categories on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `tags` (array of IDs, optional): New tag IDs. Refused for a post type without tags on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `featured_media_id` (number, optional): New featured image ID, from `upload_media` or `get_media`. See [Setting a featured image](#set-featured-image)
- `meta` (object, optional): New meta fields
- `slug` (string, optional): New URL slug. WordPress does not change the slug when the title changes. See [Slugs](#slugs)

**Example Usage:**

```json
{
  "tool": "update_post",
  "arguments": {
    "post_id": 123,
    "title": "Updated Title",
    "status": "publish",
    "categories": [1, 2, 3]
  }
}

```

### Scheduling an existing post

To check a draft first and schedule it afterwards, update it with `status: "future"` and a future `date` (v0.29.0 and later):

```json
{
  "tool": "update_post",
  "arguments": {
    "post_id": 123,
    "status": "future",
    "date": "2030-01-01T10:00:00"
  }
}
```

- Replace `date` with the time you want, in the future. With a date in the past, WordPress publishes the post immediately instead of scheduling it
- `date` is in the site's time zone (Settings → General). `get_post` shows the date with a `Date:` line, marked `scheduled` for a scheduled post
- `status: "future"` without `date` is refused unless the post is already scheduled: WordPress would publish it immediately. Up to v0.28.0, `update_post` had no `date` and sent `future` as it was
- For an already scheduled post, `status: "future"` without `date` keeps the schedule by not sending `status` at all (v0.30.0 and later). If another editor cancelled the schedule after mcp-rs read the post, sending `future` again would bring it back or publish the post immediately
- To change the time of a scheduled post, send only `date`
- `get_posts` with `status: "future"` lists the scheduled posts

### Blocks {#blocks}

The body of a post written in the block editor is a list of blocks, separated by comments such as `<!-- wp:paragraph -->` and `<!-- /wp:paragraph -->`. These tools read the body block by block and change one block, so a long post does not have to be sent again in full, and the rest of the body is sent unchanged (v0.33.0 and later). They need credentials with permission to edit the post. Posts written in the classic editor have no blocks: use `get_post` and `update_post` for them.

- `get_post` with `format` `blocks`: the blocks of a post or page, in order: block number (nested blocks, such as the items of a list, as `3.1`, `3.2`), block name, attributes and the start of the block's own text, and the post's `version` (its `modified` time and a hash of the content). With `block`, one block's full source. Parameters: `post_id` (required), `post_type`, `block`
- `update_post_block`: replace, insert before or after, or delete one block. Parameters: `post_id`, `block`, `version` (required), `action` (`replace`, the default, `insert_before`, `insert_after` or `delete`), `content` (the new blocks, not needed for `delete`), `content_format`, `post_type`

`update_post_block` changes nothing if the post was changed after `get_post` with `format` `blocks` read it (its `version` differs): read it again. The check is not atomic: WordPress has no save that checks the version, so a save made by someone else between the check and this save can still be overwritten. For the same reason, the save is not sent again after an error, even after a 429 (Too Many Requests). `content` must be block markup (text outside block comments is refused, as the editor would show it as a classic block), or Markdown with `content_format: "markdown"`. It may hold several blocks. Inside a list, give `list-item` blocks, or a Markdown list (its items are put in); list items are refused outside a list. Block numbers after the changed block can shift, so read them again before the next change. The change is saved at once, so on a published post it is shown on the site.

WordPress may adjust the HTML when it saves the post, for example removing HTML the account may not use (`unfiltered_html`). Then the result says that the saved content differs from what was sent: check it with `get_post` with `format` `blocks`.

The block comments are read the same way as WordPress (`parse_blocks`). If they are not balanced (a block opened and not closed, or closed by another name), or blocks are nested more than 64 deep, the block tools refuse the post.

### Markdown {#markdown}

`create_post`, `update_post` and `update_post_block` take `content_format: "markdown"`: `content` is then Markdown, and mcp-rs converts it to the blocks the block editor saves, so that the editor opens it without "This block contains unexpected or invalid content" (v0.33.0 and later).

| Markdown | Block |
|----------|-------|
| Paragraph | `core/paragraph` |
| A paragraph with only an image (`![alt](url)`) | `core/image` (with the media ID if the image is in the media library, see below) |
| `#` to `######` headings | `core/heading` (`level`, except for `##`) |
| `-` and `1.` lists, nested lists | `core/list` and `core/list-item` (`ordered`, `start`) |
| `>` quote | `core/quote`, with the blocks inside |
| Fenced or indented code | `core/code` |
| Table (GitHub style, with a header row) | `core/table` (column alignment as `has-text-align-*`) |
| `---` | `core/separator` |
| An HTML block | `core/html`, as it is |

Within text, `*em*`, `**strong**`, `` `code` ``, `~~strike~~`, links, images and line breaks become the same HTML. HTML within text, and HTML in a list item, is kept as it is. HTML with a comment that looks like a block comment (`<!-- wp:... -->`) is refused, as it would break the blocks. Text after a nested list in the same list item is refused too, as the item cannot keep that order: put the text before the nested list, or in a new item. A horizontal rule (`---`) in a list item is refused as well (from v0.34.0; before, it was dropped). Quotes and lists nested more than 64 deep are refused.

An image in a paragraph of its own is linked to the media library when its URL is on the site's host: mcp-rs searches the media library for the words of its file name (without the size suffix such as `-300x200`), and if a media item's file, or one of its sizes, has exactly that URL, the block gets the media ID and size (`{"id":N,"sizeSlug":"medium"}`, `wp-image-N`), as when the image is picked from the media library in the editor. Then the editor can change its size or replace it. An image on another host, one that is not found, and one that cannot be looked up (for example, the account cannot read the media library) keeps its URL without a media ID. Up to 20 images are looked up for one content, four at a time, without resending a failed lookup. The lookups stop after 10 seconds in all, and the images not looked up by then keep their URLs. An image within text keeps its URL.

### Replacing text in many posts {#replace}

`replace_in_posts` replaces a text in the content of many posts or pages at once, such as an old URL, a product name or an affiliate link (v0.33.0 and later). It works in two steps:

1. **Dry run** (the default, `apply` false): nothing is changed. It reads the posts with their editable source and returns the ones whose content contains `find`, with up to three places each (the text around them, as `[old → new]`), a `plan`, and `targets` (each post's ID and version). Show the places to the user
2. **Apply** (`apply` true): pass the same `find`, `replace`, `case_sensitive` and `post_type`, the `plan`, and the `targets` (remove the posts that should not be changed). Only those posts are changed. A post that was changed after the dry run (its version differs) is skipped and listed, as is a post that could not be read or saved. mcp-rs reads the version just before saving, in a separate request: a change saved by someone else in between is not noticed, and is overwritten

```json
{
  "tool": "replace_in_posts",
  "arguments": {
    "find": "https://old-shop.example/",
    "replace": "https://shop.example/",
    "status": "any"
  }
}
```

**Parameters:**
- `find` (string): The text to find, at most 200 characters. It is plain text, not a regular expression
- `replace` (string): The new text. An empty string removes `find`
- `case_sensitive` (boolean, optional): Match upper and lower case exactly [default: true]
- `post_type` (string, optional): `post` (the default), `page`, or a type listed in [`post_types`](#custom-post-types)
- `status`, `categories`, `tags`, `author`, `after`, `before` (optional, dry run only): Which posts to search, as in [`get_posts`](#get_posts). Without `status`, only published posts
- `apply` (boolean, optional): `true` to replace [default: false]
- `plan`, `targets` (with `apply` true): From the dry run

Notes:

- Only the content is changed, not the title or the excerpt
- One call changes at most 50 posts. When more posts contain `find`, the dry run lists the first 50: apply them, then run the dry run again for the rest. If `replace` contains `find` (such as `x` to `xx`), the changed posts still contain `find`, so the next dry run lists them again, and applying them again would replace the new text again (`xxxx`). Then narrow each dry run (for example with `after` and `before`) to the posts not yet replaced; the dry run warns about this
- A post whose content would become larger than 8 MB is not changed
- A change that would break the editor blocks is not made: for example, replacing text inside a block's settings (the JSON in `<!-- wp:image {...} -->`) so that WordPress could no longer read them. The dry run lists those posts; change them with `get_post` with `format` `blocks` and `update_post_block`
- Each post is saved at once, one after another, so a published post changes on the site. If saving fails in the middle, the posts before it stay changed; the result lists each post, and is an error (`isError`, and a failure in the audit log) when a post could not be saved or may or may not have been saved. The check of the version is not atomic: a save made by someone else between the check and the save can still be overwritten
- Over HTTP, with `apply` true, the tool stops before the time limit of the request (`response_timeout_seconds`, 120 seconds by default). The result then gives the `targets` it did not try: call the tool again with the same arguments and those `targets` (v0.34.0 and later; see [Time limit of a request](../security/#response-timeout)). The dry run (`apply: false`) lists matching posts without stopping early. If fetching that list exceeds the HTTP time limit, the request returns 408 with no preview, so narrow the list with `status`, `categories`, `after` or `before`
- To undo a post, restore its previous revision with `get_revisions` and `restore_revision` (see [Revisions](#revisions)), if the site keeps revisions
- The dry run asks WordPress to search for the longest word of `find` (split at spaces, tabs, `"`, `,` and `+`, as WordPress does; a word starting with `-` is not used, as WordPress would read it as a word to exclude), then checks each post's source itself, so it reads only the posts that may contain it
- The tool changes posts, so it is not in `@read_only`: allow `replace_in_posts` by name in an API key's or access token's `tools`. The dry run needs that permission too

### Revisions {#revisions}

WordPress keeps earlier versions (revisions) of posts and pages when they are saved. If the AI changed a post in a way you do not want, go back to an earlier version (v0.30.0 and later). These tools need credentials with permission to edit the post.

- `get_revisions`: the revisions of a post or page, newest first, with the revision ID, date, author, title, length and the start of the content. Parameters: `post_id` (required), `post_type` (`post`, the default, or `page`)
- `get_revisions` with `revision_id`: one revision's title, excerpt and content. Parameters: `post_id`, `revision_id` (required), `post_type`, `format` (`raw`, the default, `rendered` or `text`, as in `get_post`)
- `get_revisions` with `from_revision_id`: what changed between two versions, as a unified diff of the title, content and excerpt (v0.33.0 and later). The content is compared line by line as editable source (HTML with block comments). Fields that did not change are only named. If WordPress does not return the source of one version, that field is compared as rendered HTML on both sides, and the result says so. A field only one version has (for example, a post type without excerpts in an old revision) is not compared (the result names it). A diff longer than 400 lines or 32 KB is cut, and the result says so; read the full versions with `get_revisions` with `revision_id` and `get_post`. Use it to see the differences before `restore_revision`; the restore itself writes the revision's source as it is then, so a field compared as rendered HTML or not compared may still change. Parameters: `post_id`, `from_revision_id` (required, the older version), `to_revision_id` (the newer version; omit it to compare with the current content), `post_type`
- `restore_revision`: replace the title, content and excerpt of the post with those of the revision. For a post type without some of them (such as no editor), only the ones the revision has are replaced, and the result lists them. The status, publish date, slug, categories and tags are not changed, so a published post stays published with the restored content. Parameters: `post_id`, `revision_id` (required), `post_type`

When revisions are enabled on the site, WordPress saves the content before the restore as a revision, so a restore can usually be undone the same way. The site may turn revisions off or limit how many it keeps (`WP_POST_REVISIONS`); then the content before the restore may not be kept, so read it with `get_post` first if you must keep it. A revision of another post is refused.

### `delete_item` {#delete-item}

Delete one item: a post, page or custom post type item, a comment, a media file, a term (category, tag or a term of a custom taxonomy) or a menu item (v0.34.0 and later; it replaces `delete_post`, `delete_comment`, `delete_media`, `delete_term` and `delete_menu_item`).

**Parameters:**
- `type` (string, required): `post` (also for pages and custom post type items), `comment`, `media`, `term` or `menu_item`
- `id` (number, required): ID of the item to delete
- `post_type` (string, optional): for `type` `post`, the post type (`post`, the default, `page`, or an allowed custom post type)
- `taxonomy` (string): for `type` `term` (required), the taxonomy, as in `get_terms`
- `force` (boolean, optional): Permanently delete (true) or move to trash (false) [default: false]

What `force` does depends on the type:

- `post` and `comment`: moved to the trash by default, where they can be restored in the WordPress admin. With `force: true`, deleted permanently (a post with its revisions)
- `media`: WordPress does not support moving media to the trash unless the site enables it (`MEDIA_TRASH`), so `force: true` is usually required. Without it, WordPress returns `rest_trash_not_supported`
- `term`: WordPress has no trash for terms, so `force` must be `true`; without it, WordPress refuses the request. A deleted term is removed from every post that has it. Posts that were only in a deleted category are moved to the default category, and the default category itself cannot be deleted
- `menu_item`: removed permanently (menu items have no trash); `force` is not used. Its sub-items move up to its place. The linked post or page is not changed

### Slugs

The post creation tools and `update_post` accept an optional `slug`. Without it, WordPress generates the slug from the title, so a Japanese title gives a Japanese slug (percent-encoded in the URL). To use an English slug, pass it when creating the post:

```json
{
  "tool": "create_post",
  "arguments": {
    "title": "はじめての投稿",
    "content": "<p>本文</p>",
    "slug": "my-first-post"
  }
}
```

Or change the slug of an existing post or page. Only the slug is changed:

```json
{
  "tool": "update_post",
  "arguments": {
    "post_id": 123,
    "slug": "my-first-post"
  }
}
```

Changing the slug of a published post or page changes its URL, so links and search results to the old URL may stop working. WordPress itself sends visitors from a post's old slug to the new one in many cases, but not in all (for example, for pages). When the site uses the WordPress plugin Redirection, the AI can add a 301 from the old URL with [the Redirection plugin of mcp-rs](../plugins/#the-redirection-plugin) (v0.34.0 and later)

Notes:

- WordPress may change the slug you pass. It removes characters that cannot be used in a URL, and appends `-2` and so on if another post already uses the slug. The tool result shows the actual slug, for example `Slug: my-first-post-2`
- For a draft, WordPress keeps the slug as given and makes it unique when the post is published
- Changing the slug of a published post changes its URL. Whether the old URL redirects depends on WordPress and your plugins; `update_post` itself does not set up a redirect. With the Redirection plugin of mcp-rs configured, add one separately with its `create_redirect` (offered as `redirection__create_redirect`)
- An empty `slug`, or one with no letters or digits once HTML tags and entities are removed and percent-encoding is decoded (such as `!!!`, `&amp;` or `%c2%a0`, which WordPress would make empty), is rejected. Omit `slug` to leave it unchanged

## Content Retrieval

### `get_posts`

Retrieve WordPress posts, pages or custom post type items. By default, only published posts.

**Parameters:**
- `post_type` (string, optional): `post` (default), `page`, a type listed in [`post_types`](#custom-post-types), or `all` (v0.33.0 and later). `page` lists pages (up to v0.32.0, `get_pages`): pages have no `categories` and `tags`, and `orderby` also takes `menu_order`. `all` lists every published post and page (up to v0.32.0, `get_all_content`) and takes no other parameters
- `status` (string, optional): Which posts to list: `publish` (default), `future` (scheduled), `draft`, `pending`, `private`, or `any`. Several can be given with commas, for example `future,draft` (v0.29.0 and later). Other than `publish`, the credentials must be allowed to edit posts
- `search` (string, optional): Keyword to search for in the title and content
- `categories`, `tags` (arrays of IDs, optional): Only posts in any of these categories, or with any of these tags (`get_terms` lists the IDs). Refused for a custom post type without categories or tags on the site, because WordPress would ignore the filter and return the unfiltered list (v0.30.0 and later)
- `author` (number, optional): Author user ID
- `after`, `before` (string, optional): Only posts published after or before this date or date-time, in the site's time zone (`2026-11-01` or `2026-11-01T09:00:00`)
- `modified_after`, `modified_before` (string, optional): Only posts last modified after or before this date or date-time, in the same form (v0.33.0 and later). Each item of the list also has its `modified` date-time
- `orderby` (optional): `date` (default), `modified`, `title`, `id`, `slug`, `author`, or `relevance` (with `search`)
- `order` (optional): `desc` (default) or `asc`
- `per_page` (1-100), `page` (from 1) (optional)

Without any of `search`, `categories`, `tags`, `author`, `after`, `before`, `modified_after`, `modified_before`, `orderby`, `order`, `per_page`, and `page`, `get_posts` returns all posts, up to 100 pages of 100 (10,000 posts). With more, it returns an error instead of a list that is missing posts: read them one page at a time with `per_page` and `page`, or narrow them down (v0.30.0 and later; up to v0.29.0, it returned the first 10,000 as if they were all). The full list is read 100 posts at a time, not as one snapshot: if posts are added, removed or re-dated while it is read, mcp-rs reads it again when the total changes or a post appears twice, but a post can still be missed in rare cases. With any of them (v0.29.0 and later), it reads only one page (20 posts unless `per_page` is given), and the first line shows the page and the total, for example `Found 3 posts (page 1 of 3, 3 per page; 8 in total)`. Use `page` for the next ones:

```json
{
  "tool": "get_posts",
  "arguments": { "search": "mcp-rs", "after": "2026-11-01", "per_page": 10 }
}
```

To find posts not updated for a long time, list the posts last modified before a date, the oldest first:

```json
{
  "tool": "get_posts",
  "arguments": { "modified_before": "2025-12-01", "orderby": "modified", "order": "asc", "per_page": 50 }
}
```

### `get_post`

Retrieve a single WordPress post or page by ID, with its full content (not truncated).

**Parameters:**
- `post_id` (number): ID of the post or page to retrieve
- `post_type` (string, optional): `post` (default) or `page`
- `format` (string, optional): How to return the title and content
  - `raw` (default): The editable source, including Gutenberg block markup. It can be passed back to `update_post` unchanged. Requires credentials with edit permission. Without it, the rendered HTML is returned instead, and the `Format:` line says so
  - `rendered`: The HTML as displayed on the site
  - `text`: Plain text with tags removed

For a password-protected post read without edit permission, WordPress hides the content, and the output includes a note not to treat the content as empty.

The output has a `Date:` line with the publication date in the site's time zone, marked `scheduled` for a scheduled post, for example `Date: 2026-11-19T10:00:00 (site time, scheduled)` (v0.29.0 and later).

The output has a `Slug:` line with the post's URL slug (a Japanese slug is shown decoded). A draft created without a slug shows `none`, because WordPress generates the slug when the post is published.

The output has an `Excerpt:` line with the post's excerpt, in the same format as the content, or `(none)` for a post type without excerpts (v0.30.0 and later).

The output also has a `Featured Media:` line with the featured image's media ID and URL, for example `Featured Media: 123 (https://example.com/wp-content/uploads/photo.png)`. It shows `none` when no featured image is set. If the media item cannot be fetched, only the ID is shown.

The output has a `Link:` line with the post's URL, or, for a post that is not published, a `Preview:` line (v0.33.0 and later; see [Checking a post before publishing](#before-publishing)).

### Checking a post before publishing {#before-publishing}

From v0.33.0, mcp-rs helps you check a post that the AI wrote, for example on your phone, before you tell it to publish the post.

**Preview URL.** `get_post`, `create_post` and `update_post` return the post's URL. For a post that is not published (a draft, a scheduled or pending post, or a private one), they return WordPress's preview URL instead, for example `Preview: https://example.com/?p=123&preview=true`. Open it in a browser that is signed in to WordPress: a draft cannot be seen without signing in. Its URL changes when it is published. To share a draft with someone who cannot sign in, use a plugin such as Public Post Preview, which makes a link in the editor; mcp-rs cannot make that link, because the plugin makes its key on the server.

**`check_post` with `check` `social_preview`.** Checks the title, description and image that social media (X, Facebook and others) will show when the post is shared, before it is published. It changes nothing.

- `post_id` (number): ID of the post or page
- `post_type` (string, optional): `post` (default), `page`, or an allowed custom post type

The values come from Yoast SEO (`yoast_head_json`) if it is installed. Otherwise they come from the post's title, excerpt and featured image, which themes and SEO plugins usually use. WordPress itself does not output these tags (OGP), so the theme or plugin may use other values; after publishing, check the page with each service's own preview tool. The result warns when:

- the title or the description (excerpt) is empty
- there is no featured image, even when an SEO plugin shows a default image instead
- the image is smaller than 1200x630 pixels, or taller than it is wide (social media crop it to about 1.91:1)

```
Social preview of post 123 (Status: draft), from the post's title, excerpt and featured image:
Title: Building an MCP server in Rust (30 characters)
Description: (empty)
Image: https://example.com/wp-content/uploads/cover.jpg (800x600)
Preview: https://example.com/?p=123&preview=true (open it in a browser signed in to WordPress; ...)
Warnings:
- The description is empty: write an excerpt (excerpt in update_post). ...
- The image is 800x600, smaller than 1200x630: social media may show it small or blurred.
```

**Announcements.** The prompt `announce_post` asks the AI to write posts announcing the post on social media, fitted to each platform's length limit (see [Prompts](#prompts)). It does not post them.

### Checking headings, links and images {#post-structure}

**`check_post` with `check` `structure`** (v0.33.0 and later). Checks the structure of a post, page or custom post type item for SEO, in the HTML that the site shows. It changes nothing.

- `post_id` (number): ID of the post or page
- `post_type` (string, optional): `post` (default), `page`, or an allowed custom post type
- `check_links` (boolean, optional): Request each link to this site (default `true`). `false` only lists the links

The result has:

- **Headings**: the `h1` to `h6` of the content, indented as an outline
- **Internal links**: each link to this site (the site in `url`; `www.` or not, and `http://` or `https://`, count as the same site), with its text and status. mcp-rs requests each page once with `HEAD` (`GET` if the server refuses `HEAD`), without signing in, so a link to a draft shows as broken, as it does for readers. The status is `OK` with the post it goes to (from the `Link` header that WordPress sends, for example `posts 12`), `BROKEN` (404 or 410), a redirect, or another status. A redirect to another site is not followed. At most 50 different links are checked, 4 at a time, each for up to 10 seconds and 60 seconds in all
- **External links**: links to other sites. They are only listed: this tool sends no request to other sites (check them with [`check_external_links`](#external-links))
- **Images**: the images without alt text (no `alt`, or an empty one)

It warns about:

- an `h1` in the content (the theme usually shows the title as the page's `h1`), a first heading below `h2`, a skipped level (`h2` followed by `h4`), and empty headings
- broken links, redirected links, and links to this site with `http://` on an `https://` site
- links without text, and images without alt text

```
Structure of post 123 (Status: publish): Building an MCP server in Rust
Link: https://example.com/mcp-server/
Headings (3):
- h2 Setup
- h2 Writing a tool
    - h4 Testing
Internal links (2):
- https://example.com/rust-intro/ "Rust intro": OK (200), posts 45
- https://example.com/old-page/ "the old guide": BROKEN (404)
External links (1, not checked):
- https://modelcontextprotocol.io/ "MCP"
Images (2, 1 without alt text):
- https://example.com/wp-content/uploads/diagram.png: no alt attribute
Warnings:
- h2 "Writing a tool" is followed by h4 "Testing", skipping a level: use h3 instead, so that the outline has no gaps.
- 1 internal link(s) are broken: fix or remove them (update_post, or replace_in_posts for links in many posts).
- 1 image(s) have no alt text: ...
```

**Images without alt text in the media library.** `get_media` with `missing_alt: true` lists the images whose alt text is empty. Set it with `update_media` (`alt_text`). This does not change images already in posts: the block editor copies the alt text into the post when the image is inserted, so fix those in the post (`check_post` with `check` `structure` lists them).

### Checking links to other sites {#external-links}

> From v0.35.0, this tool is listed only with `tool_groups = ["links_and_speed"]` in the config (see [Choosing which tools are listed](#tool-groups)).

**`check_external_links`** (v0.34.0 and later). Checks the links to other sites in the content, and reports, post by post, the broken ones, the redirected ones and the ones that could not be checked. It changes nothing on the site. Links to this site are not checked here: use `check_post` with `check` `structure`.

- `post_id` (number, optional): check only this post or page (in any status the credentials can read)
- `post_type` (string, optional): `post` (default), `page`, or an allowed custom post type
- `offset` (integer, optional; without `post_id`): how many published items to skip, in order of ID, oldest first (default 0)
- `count` (integer, optional; without `post_id`): how many published items to read, 1 to 100 (default 20)
- `link_offset` (integer, optional): how many links to skip in the first item (default 0). Only the links that are requested count, each URL once: links to this site, links that are not requested (see the limits below) and repeated URLs do not count. Use the value that the previous call gave

Without `post_id`, the tool reads the published items in order of ID and checks their links. When it cannot finish them all in one call, it says which `offset` (with the `post_type`) to use next, so call it again with that offset until it says that all published items were checked. When it stops in the middle of an item (an item with more than 100 links, or many links to one site), it also gives a `link_offset`, so the next call goes on from the first link not yet checked. With `post_id`, it gives a `link_offset` in the same way. A `link_offset` counts the links as they were in that call: if the item's links were changed in the meantime, check that item again from `link_offset` 0 (with `post_id` and the same `post_type`, without `offset` and `count`). The `offset` counts the published items as they are at each call, so if items are published, unpublished or deleted in the meantime, the next call can skip items (an old draft published in the meantime gets its ID from when it was first saved, so it can fall before the offset). In that case, or now and then, start again with `offset` and `link_offset` 0 and the same `post_type`.

Each link is requested once per call, without signing in, with `HEAD` (`GET` if the site refuses `HEAD`; the body is not read). The result for each link is:

- **broken**: the site answered 404 or 410
- **redirected**: the site answered with a redirect, shown with where it goes. Redirects are not followed. A redirect is not always a problem (for example, `http://` to `https://`, or a shortened URL), but the link can be updated to the final address
- **could not tell**: another status, such as 403 or 429 from a site that refuses automated requests, or 500. Open the link in a browser
- **could not check**: the site did not answer in 10 seconds, or the name was not found
- **not checked**: see the limits below

Limits, to keep the requests safe and polite:

- Only `http://` and `https://` links on port 80 or 443 are requested, and only to public addresses. A link to this machine, a private network (such as `192.168.x.x` or `10.x.x.x`), a link-local address (such as a cloud's metadata address `169.254.169.254`) or `localhost` is not requested. mcp-rs checks the address after looking up the name, so a name that points to such an address is not requested either. Links with a user name or password in them are not requested (the result shows them without the user name and password). The proxy settings of the environment (`HTTPS_PROXY`) are not used
- At most 100 different links per call. Requests go to at most 4 sites at a time, one at a time to each site with 1 second between them (also before `GET` when a site refuses `HEAD`), each for up to 10 seconds, and 90 seconds in all. Over HTTP, the tool also stops before the time limit of the request (see [Time limit of a request](../security/#response-timeout))
- The sites that the links point to see requests from the machine that runs mcp-rs, with the User-Agent `mcp-rs/1.0 (link checker)`
- The tool is read-only, so it is in `@read_only`. Its annotations say that it reaches other sites (`openWorldHint`)

```
Checked the links to other sites in published items 1 to 20 of 134 (by ID, oldest first): 57 links checked. Broken: 2. Redirected: 3. Could not tell: 1. Not checked: 0.

Post 12 (Setting up the server):
- broken (404): https://old-docs.example/setup
- redirected (301) to https://docs.example/: http://docs.example/

No problems found in: IDs 3, 5, 8, ...

To go on, call check_external_links again with offset 20
```

### Measuring page speed {#page-speed}

> From v0.35.0, this tool is listed only with `tool_groups = ["links_and_speed"]` in the config (see [Choosing which tools are listed](#tool-groups)).

**`measure_page_speed`** (v0.33.0 and later). Measures how fast a page of the site loads, with [Google PageSpeed Insights](https://pagespeed.web.dev/) (Lighthouse), and returns only the key points. It changes nothing on the site.

- `url` (string, optional): the page to measure. A full URL of a page of this site (such as the `Link:` of `get_post`), or a path relative to the site URL, such as `/about/` (for a site at `https://example.com/blog`, `/about/` is `https://example.com/blog/about/`). Defaults to the site's home page
- `strategy` (string, optional): `mobile` (default; what Google uses for search) or `desktop`

Only pages of the configured WordPress sites can be measured: the URL must have the same scheme, host and port as the site's `url`, and be under its path (such as `/blog/`). mcp-rs refuses any other URL before sending anything. **The page URL is sent to Google**, which loads the page itself, without signing in: only published pages can be measured, not drafts, scheduled or private posts (Google sees what a visitor sees). A measurement takes about 10 to 60 seconds.

The result has:

- **Performance score**: 0 to 100
- **Lab data**: Largest Contentful Paint (LCP), Cumulative Layout Shift (CLS), Total Blocking Time (TBT), First Contentful Paint (FCP) and Speed Index, from one page load by Google
- **Field data**: LCP, Interaction to Next Paint (INP), CLS and FCP from real Chrome users over the last 28 days (the 75th percentile, rated `FAST`, `AVERAGE` or `SLOW`), when the page (or, failing that, the whole site) has enough visits. Otherwise the result says there is no field data. INP is measured only from real users, so it is not in the lab data
- **Opportunities**: up to 5 improvements with the largest estimated savings. From Lighthouse 13, Google reports most of them as insights with the savings for each metric (such as `LCP 1.5 s, FCP 300 ms`); they are ordered by the largest of these

```
PageSpeed Insights for https://example.com/hello/ (mobile)
Performance score: 72/100

Lab data (one page load measured by Google):
- Largest Contentful Paint (LCP): 3.4 s
- Cumulative Layout Shift (CLS): 0.02
- Total Blocking Time (TBT): 210 ms
- First Contentful Paint (FCP): 1.8 s
- Speed Index: 3.9 s

Field data: none (the page does not have enough visits from real Chrome users). INP is measured only from real users, so it is not available.

Opportunities (estimated savings):
- Reduce unused JavaScript: 1.1 s
- Serve images in next-gen formats: 650 ms
```

**API key.** Without an API key, Google allows only a small number of requests, shared by everyone who calls the API without a key, so a measurement often fails with "too many requests (429)". The API is free with a key (25,000 requests a day for each project, without a billing account). To create one in the [Google Cloud console](https://console.cloud.google.com/):

1. Choose or create a project at the top of the page
2. Open **APIs & Services** > **Library**, search for **PageSpeed Insights API**, and choose **Enable**
3. Open **APIs & Services** > **Credentials** in the left menu, choose **+ Create credentials** at the top, and choose **API key** from the list. If a page asks which kind of data you access ("User data" or "Application data"), you are in the wizard instead: cancel it, since both choices create an OAuth client or a service account, not an API key
4. Give the key a name (such as `mcp-rs PageSpeed`). Under **API restrictions**, choose only **PageSpeed Insights API** (if it is not in the list, enable it first, step 2). Leave **Application restrictions** at **None**: mcp-rs sends the requests from your computer, so website restrictions do not apply, and an IP address restriction stops working when your address changes. Choose **Create** and copy the key

Store it in the OS credential store with the same command as the [API keys of plugins](../plugins/#using-another-sites-api-without-giving-the-plugin-its-key). It asks three questions in this order; type the URL and the header name, since pressing Enter alone at the header name uses `Authorization`, which Google does not accept:

```sh
mcp-rs api-site-keyring set pagespeed
# API URL:      https://www.googleapis.com
# Header name:  X-Goog-Api-Key
# Header value: the API key (not shown while typing)
```

Then name the entry in the config file, and restart mcp-rs:

```toml
[pagespeed]
keyring = "pagespeed"   # optional; without it, requests are sent without a key
```

- mcp-rs sends the key only to `https://www.googleapis.com`, in the `X-Goog-Api-Key` header, never in the URL. The entry must have been stored for that URL and that header; otherwise mcp-rs does not send it
- If the key cannot be read when mcp-rs starts (no entry, or one for another URL or header), mcp-rs does not fall back to sending without a key: `measure_page_speed` returns an error that says why, and `mcp_rs_status` shows it. `mcp-rs check` reports a missing or mismatched key, also with `--offline`
- One `[pagespeed]` is shared by all the sites. `mcp-rs uninstall` offers to delete the entry
- mcp-rs connects to Google only when the tool is called, and the WordPress tools work the same when Google cannot be reached

### Abilities API {#abilities}

> From v0.35.0, the two tools that read are listed only with `tool_groups = ["abilities"]` or `abilities` in the config, and `run_ability` only with `abilities` (see [Choosing which tools are listed](#tool-groups)).

From WordPress 6.9, WordPress and its plugins register *abilities*: things they can do, each with a name such as `yoast-seo/get-post-seo-data`, a description, an input and output schema, and whether it only reads, changes data, or is destructive. From v0.33.0, mcp-rs uses them through the REST API (`wp-abilities/v1`), so the AI can use what a plugin offers without a tool written for that plugin. For example, on a site with Yoast SEO 29 and Rank Math:

| Ability | What it does |
|---|---|
| `yoast-seo/get-post-seo-data` | Reads a post's SEO title, meta description, focus keyphrase, canonical, robots (noindex and others), Open Graph and X values, both as stored and as output |
| `yoast-seo/update-post-seo-data` | Changes those values for one post (only the fields given; an empty value clears one) |
| `rank-math/get-post-seo-meta` | Reads a post's Rank Math title, description, focus keyword, robots, canonical, Open Graph and X values, and SEO score |
| `rank-math/audit-site-seo` | Runs Rank Math's site SEO audit |

Which abilities exist depends on the site's WordPress and plugins, and on what the credentials may do.

- **`get_abilities`**: Lists the abilities: name, label, category, kind (`read-only`, `changes data` or `destructive`) and the tool that runs it. `namespace` (for example `yoast-seo`) and `category` narrow the list. With `name`, it returns one ability's description and its input and output schema
- **`get_ability_result`**: Runs a read-only ability and returns its result. Parameters: `name`, and `input` as the ability's input schema says, usually an object such as `{"post_id": 123}`. It refuses abilities that are not read-only
- **`run_ability`**: Runs an ability that changes data, with the same parameters. It runs only the abilities listed in `abilities` in the config, and refuses read-only ones (use `get_ability_result`)

```toml
[handlers.wordpress]
# Abilities that run_ability may run. A name, or a prefix ending with *
abilities = ["yoast-seo/update-post-seo-data"]
# or all the abilities of a plugin:
# abilities = ["yoast-seo/*"]
```

- Without `abilities`, only read-only abilities can be run. mcp-rs treats an ability as read-only only when it says so (`readonly: true`); one that does not say is treated as one that changes data
- `get_ability_result` is read-only, so an API key or access token limited to `@read_only` can use it. `run_ability` is not
- WordPress still checks the credentials: an ability runs only if the WordPress user may do what it does (for example, editing the post)
- Long results are cut at 100,000 characters
- On a site without the Abilities API (WordPress 6.8 and earlier), the tools return an error that says so

```json
{
  "tool": "get_ability_result",
  "arguments": { "name": "yoast-seo/get-post-seo-data", "input": { "post_id": 123 } }
}
```

### Plugin REST APIs {#plugin-rest-api}

> From v0.35.0, each of these tools is listed only when `rest_namespaces` allows a method for it (see [Choosing which tools are listed](#tool-groups)).

Plugins add their own REST API routes under a namespace, such as `redirection/v1` (Redirection) or `rankmath/v1` (Rank Math). From v0.33.0, two tools send requests to them, so the AI can use a plugin without a tool written for that plugin. They use only the namespaces and methods you allow in `rest_namespaces` in the config; without it, they send nothing.

- **`get_rest_data`**: Sends a `GET` request and returns the response. Parameters: `path`, the route after `/wp-json/` (for example `redirection/v1/redirect`), and `query`, an object of query parameters (for example `{"per_page": 10}`). With the namespace alone as `path` (for example `redirection/v1`), WordPress lists the namespace's routes and their parameters
- **`run_rest_request`**: Sends a `POST`, `PUT`, `PATCH` or `DELETE` request. Parameters: `method`, `path`, `query`, and `body`, the JSON body

```toml
[handlers.wordpress]
rest_namespaces = [
  # GET only (methods left out)
  { namespace = "redirection/v1" },
  # GET and POST
  { namespace = "rankmath/v1", methods = ["GET", "POST"] },
]
```

For example, to set a post's Rank Math SEO title and description (Rank Math has no ability for this):

```json
{
  "tool": "run_rest_request",
  "arguments": {
    "method": "POST",
    "path": "rankmath/v1/updateMeta",
    "body": {
      "objectType": "post",
      "objectID": 123,
      "meta": { "rank_math_title": "...", "rank_math_description": "..." }
    }
  }
}
```

- **mcp-rs does not check the values**: unlike the other tools, it sends what the AI gives, and the plugin saves it. Allow only the namespaces you want the AI to use, and write methods other than `GET` only when the AI should change data there
- A namespace allows every route under it (`redirection/v1` allows `redirection/v1/redirect/5`). When two entries match, as `redirection/v1` and `redirection/v1/redirect` do, the longer one decides the methods for the routes under it: with `redirection/v1` (GET) and `redirection/v1/redirect` (POST only), a `GET` of `redirection/v1/redirect/5` is refused, while other routes under `redirection/v1` can still be read. Paths may contain letters, digits, `-`, `_`, `.` and `~` between `/`; `..`, `%`, `?` and `#` are refused, so a path cannot leave the namespace
- WordPress's own namespace (`wp/v2`) cannot be allowed: use the other WordPress tools, which check the values. `wp-abilities` (use the [Abilities API](#abilities) tools and `abilities`) and `batch` (which sends requests to other routes) cannot be allowed either
- Query parameters that change how WordPress handles the request are refused: names starting with `_` (such as `_method`, which can turn a `GET` into a `DELETE`, and `_embed`), except `_fields`, and `rest_route`
- WordPress still checks the credentials: a route works only if the WordPress user may do what it does
- The response is returned as it is, so it may contain personal data (for example customers' addresses in WooCommerce). Long responses are cut at 100,000 characters; use `per_page`, `page` or `_fields` to get less. A response larger than 32 MiB is not read: the tool returns an error
- Redirects are not followed: a route that answers with a redirect (3xx) returns an error, so a request cannot be sent on to a route or site that is not allowed
- The tools' descriptions list the namespaces and methods allowed on each site, so the AI knows what it can use before sending a request
- `get_rest_data` is read-only, so an API key or access token limited to `@read_only` can use it. `run_rest_request` is not

### Site search, plugins and themes {#site-info}

From v0.33.0, these read-only tools tell the AI more about the site:

- **`search_site`**: Searches the published posts, pages and other public post types at once, as the site's own search does (`/wp/v2/search`), and returns each result's ID, title, URL, type and subtype (the post type). Use it to find posts to link to from another post. Parameters: `search`, `type` (`post`, the default; `term` for categories, tags and other taxonomies; or `post-format`), `subtype` (for example `page` or `post,page`), `per_page` (1 to 100, default 10) and `page`. Drafts and private posts are not found; use `get_posts` with `status` for those
- **`get_site_info` with `type` `plugins`**: Lists the installed plugins with their version and status (`active`, `inactive` or `network-active`), to know which features the site has, such as which SEO plugin is in use. `status` (`active` or `inactive`) lists only those. WordPress lists plugins only to users with the `activate_plugins` capability (administrators); with other credentials, the tool returns an error that says so. mcp-rs does not activate, deactivate or install plugins
- **`get_site_info` with `type` `themes`**: Lists the installed themes with their version, status, parent theme (for a child theme) and whether each is a block theme (WordPress 6.3 and later). Listing every theme needs the `switch_themes` capability; without it, the tool lists only the active theme and says so

### Site maintenance {#maintenance}

From v0.33.0, these read-only tools help with running the site. None of them changes anything:

- **`check_site` with `check` `site_health`**: Runs the Site Health checks that WordPress offers over the REST API (automatic updates, loopback requests, HTTPS, the connection to WordPress.org and the page cache) and returns each one's result (`critical`, `recommended` or `good`) and what to do, with its links, the ones to fix first. Some checks take several seconds. A check that the site's WordPress version does not have is listed as not available, and a check that the configured user may not run is named in the result. The check of the `Authorization` header is not run: it needs a test value that only the Site Health screen sends, so run it there (mcp-rs signs in through that header, so the header works whenever the other checks run). When none of the checks could be run, the tool returns an error. The Site Health screen in the WordPress admin (**Tools → Site Health**) has more checks, such as the PHP version, which WordPress does not offer over the REST API. Needs the `view_site_health_checks` capability (administrators). `check_site` with `check` `connection`, by contrast, checks only whether mcp-rs can use the site
- **`get_media` with `unused`**: Lists the media files that no post seems to use, the oldest first (at most 200): files that are not in the content or the featured image of any post or page (or allowed custom post type) in any status, including drafts and statuses that plugins add (but not posts in the trash, nor posts in statuses that a plugin registers as internal, which WordPress does not list), and are not the site logo or icon. The site logo and icon are read from the REST API index, which an Editor may read; if they cannot be read, the result says so. A file counts as used when the content has its URL (or the URL of one of its sizes) or its ID (an image block's `id`, the `wp-image-` class, a gallery's `ids`). Widgets, the theme's header and background images, menus, custom fields and data that plugins keep (such as product galleries) are not checked, nor is an allowed custom post type that cannot be read (the result names it and goes on with the others), so the result is a list of candidates: check each one before deleting it. `delete_item` with `type` `media` deletes a file permanently. It reads the whole media library and every post, so it takes a while on a large site, and needs credentials that may edit others' posts (an Editor or Administrator)
- **`get_site_info` with `type` `users`**: Lists the users with their ID, display name and slug, to find the ID to pass as `author` to `get_posts`. It asks WordPress for these three fields only, so no email address or other personal data is read. WordPress lists only users who have published posts, unless the configured user may list users (administrators)
- **`get_post` with `format` `markdown`**: Returns a post, page or allowed custom post type item as Markdown with YAML front matter, to keep a copy or move it to another system. Parameters: `post_id` (required) and `post_type` (default `post`). A block without saved content, which WordPress creates when the page is shown (such as Latest Posts), cannot be exported: from v0.34.0, a note in its place says so

```markdown
---
title: "Hello world"
id: 7
type: "post"
status: "publish"
date: "2026-01-02T03:04:05"
link: "https://example.com/hello-world/"
slug: "hello-world"
author: "Ann"
categories: ["News"]
tags: ["Rust", "MCP"]
excerpt: "A short summary"
featured_image: "https://example.com/wp-content/uploads/2026/01/cover.jpg"
---

Body with **bold**, [links](https://example.com/) and images.
```

- A post written in the block editor is converted from its source (the block markers are left out). A synced pattern placed in it is replaced with the pattern's content; one that cannot be read is marked as missing in the body, and once the post would grow past 4 MiB, or after 50 patterns or 4 MiB of pattern content have been read, further patterns are marked as not expanded; a post written in the classic editor is converted from the HTML WordPress shows, which has its paragraphs
- Headings, paragraphs, lists, quotes, code, tables, links and images become Markdown. Images and embeds keep their URLs on the site, so download them separately if the copy must not depend on the site. Layout that Markdown has no form for (columns, buttons, colors) is reduced to its text, and shortcodes stay as written
- Category and tag names, the author's name and the featured image URL are read with separate requests; if one cannot be read, the front matter has the ID instead
- A password-protected post can be exported only with credentials that may edit it

### Reusable blocks and patterns {#patterns}

> From v0.35.0, these tools are listed only with `tool_groups = ["blocks"]` in the config (see [Choosing which tools are listed](#tool-groups)).

*Reusable blocks* are parts that users make in the editor and use in many posts, such as a call to action. Since WordPress 6.3 the editor calls them *patterns*: a *synced* one is placed in a post as a reference, so a change to it shows everywhere it is placed; an *unsynced* one is a starting point whose content is copied into a post. *Block patterns* are ready-made layouts that WordPress, the theme and plugins register.

- **`get_reusable_blocks`**: Lists the reusable blocks (ID, title, status, whether synced, last modified), 20 per page by default (`search`, `per_page`, `page`). With `block_id`, returns one block's content
- **`create_reusable_block`**: Creates a reusable block from `title` and `content` (block markup, or Markdown with `content_format: "markdown"`). `synced: false` makes an unsynced pattern (WordPress 6.3 and later; on an older WordPress the result says it was saved as synced). It is ready in the editor at once, and shown on the site only where a post places it. Like the other tools, it refuses before sending: a title with no text, and content that is not block markup
- **`get_block_patterns`**: Lists the registered block patterns (name, title, categories, description, source), filtered by `category` or `search`. With `name`, returns one pattern's content to copy into a post. When the list is too long for one answer, the result says how many patterns it lists: narrow it with `category` or `search`. Needs WordPress 6.0 or later

To place a synced reusable block in a post, put its reference in the content (`create_post`, `update_post` or `update_post_block`):

```html
<!-- wp:block {"ref":123} /-->
```

These tools need a WordPress user who may edit posts (`edit_posts`). Reusable blocks are used through these tools, not through `post_types`: `wp_block` does not need to be listed there.

### Navigation menus {#menus}

> From v0.35.0, these tools are listed only with `tool_groups = ["menus"]` in the config (see [Choosing which tools are listed](#tool-groups)).

From v0.33.0, these tools change a classic theme's navigation menus (WordPress 5.9 and later), for example to put a new page in the header menu after publishing it:

- **`get_menus`**: Lists the menus (ID, name, the locations where each is shown) and the theme's menu locations (such as the header and footer, with the ID of the menu shown there)
- **`get_menus` with `menu_id`**: Lists one menu's items in the order they are shown: ID, title, URL, what each links to, its parent, its position among the items with the same parent, and its depth (0 is the top level)
- **`create_menu_item`**: Adds a link to a post or page (`post_id`, with `post_type`, default `post`), to a category, tag or other term's archive (`term_id`, with `taxonomy`, default `category`), or to a `url` (with `title`). `parent` puts it under another item, and `position` (from 1) sets its place among the items with the same parent; by default it is added at the end of the top level
- **`update_menu_item`**: Changes an item's `title` (for a link to a post or term, `""` goes back to its name), its `url` (links to a url only), or moves it with its sub-items (`parent`, `position`). The other items' order is updated to match
- **`delete_item` with `type` `menu_item`**: Removes an item, permanently (menu items have no trash). Its sub-items move up to its place. The linked post or page is not changed

```json
{
  "tool": "create_menu_item",
  "arguments": { "menu_id": 2, "post_id": 123, "post_type": "page", "position": 3 }
}
```

- Changes show on the site at once, wherever the menu is assigned
- Like the other tools, they refuse before sending: a link to a url without a title, a title with no text (in `update_menu_item`, `""` is allowed for a link to a post or term and goes back to its name), a `position` past the end, a url other than `https://`, `http://`, a path starting with `/` or `#...` (WordPress drops `javascript:` and others, leaving an empty link), and a parent that is not an item of the same menu or would put an item under itself
- The order of a menu is one number per item across the whole menu. Moving an item renumbers the items after it, one request each; if one fails, the error says how many were changed, so check the order with `get_menus` with `menu_id`. Removing an item moves its sub-items up; when the numbers follow the menu's order (as they usually do), it changes only their parent, the last one first, so trying again after a failure keeps their order. Otherwise it renumbers the items like a move, so after a failure check the order with `get_menus` with `menu_id` before trying again. Over HTTP, the renumbering also stops before the time limit of the request (`response_timeout_seconds`), with an error that says how many were changed (v0.34.0 and later)
- A new item without a `position` goes to the end of its parent's sub-items (or of the menu)
- A menu whose items' parents form a loop (which WordPress does not show) is refused for moving and removing items: fix it in the WordPress admin first
- Within one mcp-rs server, one change to a menu runs at a time, so two requests at once (over HTTP) do not overwrite each other's order. Changes from another mcp-rs process, the WordPress admin or other tools are not held back, and can overwrite the order
- A link to a post type other than post and page needs that type in `post_types` in the config, like the other tools
- They do not create or delete menus, or assign a menu to a location: do that in the WordPress admin (Appearance → Menus)
- Menus need a WordPress user with the `edit_theme_options` capability (administrators); otherwise the tools return an error that says so

**Block themes.** On a block theme (such as Twenty Twenty-Five), the header usually shows a Navigation block, whose links are blocks stored in a navigation post (post type `wp_navigation`), not in these menus. `get_menus` lists the navigation posts on a block theme. To change one, add `wp_navigation` to `post_types` in the config, then read it with `get_post` with `format` `blocks` and change a link with `update_post_block` (`post_type: "wp_navigation"`).

## Media Management

### `upload_media`

Upload a media file to WordPress media library.

**Parameters:** Pass either `file_data` or `file_path`, not both.
- `file_data` (string): Base64-encoded file data. Only for small files: the AI client writes out every character, so an image can take minutes, and large files such as videos cannot be sent this way. Use `file_path` when you can
- `file_path` (string): Absolute path of a file on the machine running mcp-rs. Disabled unless [`upload_allowed_dirs`](#configuration) is set
- `filename` (string): Original filename. Its extension must match `mime_type` (e.g., `photo.jpg` for `image/jpeg`). Required with `file_data`. With `file_path`, defaults to the file's name
- `mime_type` (string): MIME type. Must be one of the [supported file types](#supported-file-types). Required with `file_data`. With `file_path`, defaults to the type for the file's extension
- `max_width`, `max_height` (integer, optional): Shrink a JPEG, PNG or WebP image to fit within this width and height, keeping its proportions. See [Shrinking and converting images](#image-resize) (v0.33.0 and later)
- `convert_to` (string, optional): `webp` converts a JPEG, PNG or WebP image to lossy WebP (v0.33.0 and later)
- `quality` (integer, optional): Quality of a rewritten JPEG or WebP image, 1 to 100 (default 80) (v0.33.0 and later)

The upload is rejected before anything is sent to WordPress if the MIME type is not supported, the extension does not match the MIME type, the file content does not match the MIME type, the filename contains path separators or control characters, or the file is too large. These checks apply to `file_path` too, so files other than the supported types (such as `.env`) cannot be sent even from an allowed folder.

**`file_path` restrictions:**
- The path must be absolute
- The file must be inside one of the `upload_allowed_dirs` folders. The check uses the resolved path, so `..` and symbolic links (or junctions on Windows) cannot point outside them. After opening the file, mcp-rs checks that it opened the file it checked, so replacing an item in the folder with a link at that moment does not let it read a file outside. On Windows, the check uses the opened file's actual path. On Linux and macOS, it re-resolves the path and compares the files; a folder inside an allowed folder that is replaced twice at exactly the right moments can still get past it, so do not let others write to the allowed folders
- On Windows, the path must be on a drive (such as `C:\...`). Network paths (`\\server\share\...`) and device paths (`\\.\...`) are rejected before mcp-rs touches them, so it does not connect to the server (and send your Windows credentials) for a path it would not allow
- A path outside the allowed folders and a file that does not exist give the same error, so the error does not reveal which files exist elsewhere
- With STDIO, that error lists the allowed folders, so the AI client can copy the file into one of them and retry (v0.31.0 and later). Over HTTP/WebSocket, the error does not list them, so the folders of the server are not shown to the client
- With STDIO (Claude Code, Claude Desktop), mcp-rs runs on the same machine as the client, so it reads the client's local files. Over HTTP/WebSocket, the client may be on another machine, and the files are read from the server. mcp-rs logs a warning at startup in that case
- The uploaded file is public at once: WordPress gives every media file a URL that anyone can open (the `source_url` in the result), even before it is used in a post. Put only files you are willing to publish in `upload_allowed_dirs`
- The AI client decides which file to upload. A request in a web page, a document or a plugin's answer can lead it to upload a file you did not mean to publish. Do not allow whole folders such as Pictures or Documents: make a folder only for files to publish (for example `C:/Users/me/Pictures/mcp-upload`), and move files into it when you want the AI to use them

**Example Usage:**

```json
{
  "tool": "upload_media",
  "arguments": {
    "file_data": "iVBORw0KGgoAAAANSUhEUgAA...",
    "filename": "hero-image.jpg",
    "mime_type": "image/jpeg"
  }
}

```

With `file_path` (`filename` and `mime_type` are taken from the file):

```json
{
  "tool": "upload_media",
  "arguments": {
    "file_path": "C:/Users/me/Pictures/blog/hero-image.png"
  }
}
```

#### Shrinking and converting images {#image-resize}

A photo from a phone or camera is often several MB and over 4000 pixels on a side. Sent as it is, it makes the site slower and uses the server's storage. Resizing it on the server (with a WordPress plugin) adds to the server's load and keeps the large original. With `max_width`, `max_height`, `convert_to` and `quality`, mcp-rs makes the image smaller before sending it (v0.33.0 and later):

```json
{
  "tool": "upload_media",
  "arguments": {
    "file_path": "C:/Users/me/Pictures/blog/photo.jpg",
    "max_width": 1600,
    "max_height": 1600,
    "convert_to": "webp"
  }
}
```

- They work with JPEG, PNG and WebP images, from `file_path` or `file_data`. Other files (and an animated WebP or PNG, which would lose its animation) are refused when one of them is passed
- `max_width` and `max_height` shrink the image to fit within them, keeping its proportions. A smaller image is not enlarged: if it already fits and neither `convert_to` nor `quality` is passed, it is sent as it is
- `convert_to: "webp"` converts the image to lossy WebP with libwebp. The filename extension changes to `.webp` and the MIME type to `image/webp`. Transparency is kept
- `quality` (1 to 100, default 80) is the quality of a JPEG or WebP image. Passing it rewrites a JPEG or WebP image even when it is not shrunk. PNG is lossless, so `quality` does not apply to it, and passing it alone sends a PNG as it is
- A rewritten image is turned upright according to its EXIF orientation (a portrait photo stays portrait). Its color profile (ICC) is kept, so the colors of a photo in Display P3 (such as from an iPhone) do not change (a profile that does not match the written pixels, such as a gray profile in a WebP, which is always RGB, is dropped). A PNG keeps its bit depth (16-bit) and a gray image stays gray. Its other EXIF data, such as the date taken and the location (GPS), is not kept. An image that is sent as it is keeps all of its data
- The size limit (10 MiB) applies to the file before and after the change. The image may be at most 20,000 pixels on a side, and a WebP at most 16,383. Up to two images are shrunk or converted at a time. An image whose pixels would take more than 512 MiB of memory is refused before they are read, and an image that is sent as it is is not decoded
- The result gives the size before and after, in pixels and bytes

### `get_media`

Retrieve all WordPress media files.

**Parameters:**
- `missing_alt` (boolean, optional): List only the images whose alt text is empty (v0.33.0 and later). See [Checking headings, links and images](#post-structure)

With `media_id`, `get_media` reads one file by ID (up to v0.33.0, `get_media_item`). With `unused: true`, it lists the files that no post seems to use (up to v0.33.0, `get_unused_media`; see [Site maintenance](#maintenance)). `media_id`, `missing_alt` and `unused` cannot be used together.

### `update_media`

Update WordPress media metadata (title, alt text, caption, description).

**Parameters:**
- `media_id` (number): Media ID to update
- `title` (string, optional): Media title
- `alt_text` (string, optional): Alternative text for accessibility
- `caption` (string, optional): Media caption
- `description` (string, optional): Media description
- `post` (number, optional): Post ID to attach media to

**Example Usage:**

```json
{
  "tool": "update_media",
  "arguments": {
    "media_id": 123,
    "alt_text": "Product image showing red handbag",
    "caption": "Spring 2024 collection",
    "description": "Detailed view of our latest handbag design"
  }
}

```

To delete a media file, use [`delete_item`](#delete-item) with `type` `media` (up to v0.33.0, `delete_media`).

### Setting a featured image {#set-featured-image}

To set or replace the featured image of an existing post or page, for example right after `upload_media`, use [`update_post`](#update_post) with `featured_media_id` (up to v0.33.0, `set_featured_image`). Only the fields given are changed.

If WordPress does not set the media (for example, the ID does not exist, or the post type has no featured image), the result says so, with the item's current `featured_media`. When nothing else was changed, the result is an error; when other fields were given, they are saved and the result is not an error.

## Category & Tag Management

**Returns:** Array of post objects with metadata

## `get_post`

Retrieve a single WordPress post or page by ID, with its full content. See [`get_post`](#get_post) above for the `post_type` and `format` parameters.

**Parameters:**
- `post_id` (number): ID of the post or page to retrieve
- `post_type` (string, optional): `post` (default) or `page`
- `format` (string, optional): `raw` (default), `rendered`, or `text`

**Example Usage:**

```json
{
  "tool": "get_post",
  "arguments": {
    "post_id": 123,
    "format": "raw"
  }
}

```

## `update_post`

Update an existing WordPress post with comprehensive options.

**Parameters:**
- `post_id` (number): ID of post to update
- `post_type` (string, optional): `post` (default) or `page`, or a type listed in [`post_types`](#custom-post-types). A page needs `"post_type": "page"`
- `title` (string, optional): New post title
- `content` (string, optional): New post content, replacing the whole body. To change one part of a long post, use [`update_post_block`](#blocks)
- `content_format` (string, optional): `html` (the default) sends `content` as it is. `markdown` converts Markdown to editor blocks first. See [Markdown](#markdown) (v0.33.0 and later)
- `excerpt` (string, optional): New excerpt, the short summary shown in post lists and often used as the meta description. `""` lets WordPress make one from the content again. `get_post` shows the current one. A custom post type without excerpt support does not keep it, and the result says so (v0.30.0 and later)
- `status` (string, optional): `publish`, `draft`, `pending`, `private`, or `future` (scheduled, with `date`). Unchanged when omitted
- `date` (string, optional): Publication date, ISO8601 in the site's time zone. See [Scheduling an existing post](#scheduling-an-existing-post)
- `categories` (array of IDs, optional): Array of category IDs. Refused for a post type without categories on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `tags` (array of IDs, optional): Array of tag IDs. Refused for a post type without tags on the site, such as a page. See [Category and tag IDs](#category-and-tag-ids)
- `featured_media_id` (number, optional): Featured image media ID, from `upload_media` or `get_media`. See [Setting a featured image](#set-featured-image)
- `slug` (string, optional): New URL slug. WordPress does not change the slug when the title changes. See [Slugs](#slugs)

**Example Usage:**

```json
{
  "tool": "update_post",
  "arguments": {
    "post_id": 123,
    "title": "Updated Post Title",
    "content": "<p>Updated content here...</p>",
    "status": "publish",
    "categories": [5, 12],
    "tags": [23, 45]
  }
}

```

## Deleting a post

Delete a post with [`delete_item`](#delete-item) and `type` `post` (up to v0.33.0, `delete_post`).

**Example Usage:**

```json
{
  "tool": "delete_item",
  "arguments": {
    "type": "post",
    "id": 123,
    "force": false
  }
}

```

**Note:** When `force` is `false` (default), the post is moved to trash. When `true`, it's permanently deleted.

## Comments {#comments}

Comments are read and changed as the configured WordPress user, who needs to be able to moderate comments (an Editor or Administrator) to list comments awaiting moderation, spam or trash, and to change them. The commenter's email and IP addresses are not shown (v0.30.0 and later; up to v0.29.0, `get_comments` showed the email address).

## `get_comments`

Retrieve WordPress comments: ID, post, parent (the comment it replies to, `0` if none), status, author name, date, link, and content.

**Parameters:**
- `post_id` (number, optional): Filter comments by specific post. A value that is not a positive integer is refused (v0.30.0 and later; before, it was ignored and the comments on all posts were returned)
- `status` (string, optional): `approve` (approved, the default), `hold` (awaiting moderation), `spam`, `trash`, or `all` (approved and awaiting moderation). v0.30.0 and later

**Example Usage:**

```json
{
  "tool": "get_comments",
  "arguments": {
    "post_id": 123
  }
}

```

## `create_comment`

Create a comment as the configured WordPress user, usually a reply to another comment (v0.30.0 and later).

WordPress comments have no drafts. So that you can check a reply the AI wrote before it appears on the site, the comment is held for moderation by default. Approve it with `update_comments` (`status: "approve"`) or in the WordPress admin (**Comments**). Pass `status: "approve"` to publish it at once.

WordPress saves a new comment as approved and then sets the requested status within the same request. A held comment is not shown on the site, but plugins that run when a comment is saved (notifications, for example) may see it as approved for that moment. mcp-rs cannot avoid this through the REST API.

**Parameters:**
- `content` (string, required): Comment text
- `parent` (number, optional): ID of the comment to reply to
- `post_id` (number, optional): Post or page to comment on. Required without `parent`; with `parent`, the post of that comment is used
- `status` (string, optional): `hold` (held for moderation, the default) or `approve` (published at once)

mcp-rs always sends the status, and WordPress lets only users with the `moderate_comments` capability (Editor or Administrator role) set it. With an Author or Contributor account, WordPress refuses the comment with `rest_comment_invalid_status`, and the error says that the capability is needed. mcp-rs does not retry without the status, because WordPress could then publish the comment at once.

**Example Usage:**

```json
{
  "tool": "create_comment",
  "arguments": {
    "parent": 45,
    "content": "Thank you for your question. The setting is under Settings > Reading."
  }
}
```

## `update_comments`

Change the status or the text of one comment, or of up to 100 comments at once (v0.33.0 and later; from v0.34.0 it also changes the text, which `update_comment` did before). Approving a comment publishes it on the site. Use it, for example, to sort the comments awaiting moderation (`get_comments` with `status: "hold"`) into approved, spam and trash.

**Parameters:**
- `comments` (array, required): The comments to change, each once. Each item has `comment_id` (number), and `status` (`approve`, `hold`, `spam` or `trash`), `content` (the new text), or both

```json
{
  "tool": "update_comments",
  "arguments": {
    "comments": [
      { "comment_id": 41, "status": "approve" },
      { "comment_id": 42, "status": "spam" },
      { "comment_id": 43, "content": "Thank you. The setting is under Settings > Reading." }
    ]
  }
}
```

- The whole list is checked before anything is sent: if one item is not valid, no comment is changed
- The comments are then changed one by one, and a failure does not stop the rest. The result lists each comment's new status (from v0.34.0, a comment that WordPress answered with another status counts as failed), and says when the text was changed; the text itself is not repeated. If any failed, the result is an error that says which were changed and which were not, so check them with `get_comments` before trying again. A comment whose result is unknown (for example, WordPress took the change but its response was lost) is listed as one that may or may not have changed, not as unchanged
- Over HTTP, the tool stops before the time limit of the request (`response_timeout_seconds`, 120 seconds by default) and lists the comments it did not try, so that you can call it again with them (v0.34.0 and later; see [Time limit of a request](../security/#response-timeout))

## Deleting a comment

Delete a comment with [`delete_item`](#delete-item) and `type` `comment` (up to v0.33.0, `delete_comment`). By default it is moved to the trash; `force: true` deletes it permanently.

## Categories, tags and other terms {#terms}

From v0.33.0, four tools work on the terms of any taxonomy: the post categories, the post tags, and custom taxonomies such as the product categories of a shop. They replace the eight category and tag tools of v0.32.0 (see [Tools renamed in v0.33.0](#tools-renamed-in-v0330)).

Each takes `taxonomy`: `category` (or `categories`), `post_tag` (or `tags`), or the name or `rest_base` of another taxonomy, as `get_site_info` with `type` `taxonomies` lists them. A taxonomy that is not on the site is refused. So is a taxonomy whose `rest_base` is not its own: one that another taxonomy or a post type also uses, or a route of WordPress itself such as `users`, since mcp-rs cannot tell whose items it would change (deleting a term could delete a post).

## `get_terms`

List the terms of one taxonomy, with each term's ID, name, slug, parent, number of posts and description.

**Parameters:**
- `taxonomy` (string): The taxonomy

## `create_term`

Create a term.

**Parameters:**
- `taxonomy` (string): The taxonomy
- `name` (string): Term name
- `description` (string, optional): Term description
- `parent` (number, optional): Parent term ID. Only for a hierarchical taxonomy, such as categories; refused for tags
- `slug` (string, optional): URL slug

**Example Usage:**

```json
{
  "tool": "create_term",
  "arguments": {
    "taxonomy": "category",
    "name": "Technology",
    "description": "Posts about technology and software",
    "parent": 5
  }
}

```

## `update_term`

Change a term. Only the given fields are changed.

**Parameters:**
- `taxonomy` (string): The taxonomy
- `term_id` (number): ID of the term to change
- `name`, `description`, `parent`, `slug` (optional): As in `create_term`

**Example Usage:**

```json
{
  "tool": "update_term",
  "arguments": {
    "taxonomy": "post_tag",
    "term_id": 15,
    "name": "programming",
    "description": "Updated tag description"
  }
}

```

## Deleting a term

Delete a term permanently with [`delete_item`](#delete-item) and `type` `term` (up to v0.33.0, `delete_term`). WordPress has no trash for terms, so `force` must be `true`; without it, WordPress refuses the request. A deleted tag is removed from every post that has it. Posts that were only in a deleted category are moved to the default category, and the default category itself cannot be deleted.

**Example Usage:**

```json
{
  "tool": "delete_item",
  "arguments": {
    "type": "term",
    "taxonomy": "category",
    "id": 10,
    "force": true
  }
}

```

## Category and tag IDs

`categories` and `tags` take the IDs that `get_terms` lists, as positive integers. From v0.30.0, a list with any other value (such as `7.5`, `0` or `"7"`) is rejected; up to v0.29.0, mcp-rs dropped that value and sent the rest, so replacing the list could remove a category or tag the post had. An empty list (`[]`) is still accepted, and `7.0` is read as `7`.

From v0.30.0, a non-empty `categories` or `tags` for a post type that does not have those taxonomies on the site is rejected: mcp-rs looks up the post type's taxonomies, and does not send the post. This is the case for a page (`"post_type": "page"`), unless a plugin registers categories or tags for pages, and for a custom post type that has its own taxonomies instead. WordPress would ignore them and report success. `get_site_info` with `type` `taxonomies` with `post_type` shows the taxonomies; posts always have both. Custom taxonomies are set with `terms`, which `update_post` (to change a post) and `create_post` (to create one) take. Passing the same taxonomy both directly and in `terms` (such as `categories` and `terms.categories`) is rejected. Up to v0.29.0, `update_post` and `update_post_categories_tags` (now `update_post`) sent them anyway, and the tools that create a post dropped them for anything but a post.

**Example Usage:** replace the categories and tags of a post with `update_post`:

```json
{
  "tool": "update_post",
  "arguments": {
    "post_id": 123,
    "categories": [5, 8],
    "tags": [15, 20, 25]
  }
}

```

## Site Settings

> From v0.35.0, these tools are listed only with `tool_groups = ["settings"]` in the config (see [Choosing which tools are listed](#tool-groups)).

## `get_settings`

Retrieve the WordPress site settings (title, tagline, timezone, front page configuration, posts per page, default category, language, and so on).

**Parameters:** None

## `update_settings`

Update WordPress site settings. Only the specified fields are changed.

**Parameters (all optional):**
- `title` (string): Site title
- `description` (string): Site tagline
- `timezone` (string): Site timezone (e.g., `Asia/Tokyo`)
- `show_on_front` (string): What the front page shows: `page` (a static page) or `posts` (the latest posts). Any other value is refused
- `page_on_front` (number): ID of the page to show as the front page. Pass it with `show_on_front` `page`: while the site shows the latest posts, the ID alone changes nothing on the site
- `page_for_posts` (number): ID of a page on which to list the posts, when the front page itself is not that list. `0` removes the posts page
- `posts_per_page` (number): Number of posts per page
- `default_category` (number): Default category for new posts
- `language` (string): Site language code (e.g., `ja`, `en_US`)

**Example Usage:**

```json
{
  "tool": "update_settings",
  "arguments": {
    "description": "Notes on Rust and AI agents",
    "timezone": "Asia/Tokyo"
  }
}
```

### Choosing what the front page shows {#front-page}

Up to v0.33.0, `set_front_page` did this; from v0.34.0, use `update_settings`:

```json
{
  "tool": "update_settings",
  "arguments": { "show_on_front": "page", "page_on_front": 12 }
}
```

To show the latest posts, pass `show_on_front` `posts`. The change shows on the live site at once. If the settings that WordPress saved are not the ones asked for (a plugin or the theme may control the front page), the result is an error that gives the saved values.

## Workflow Examples

## Basic Blog Post

```

AI automatically:
1. Uses create_post tool
2. Generates title and content
3. Returns post URL and ID

```

## Featured Image Workflow

```

AI automatically:
1. Uses upload_media with base64 image data
2. Uses create_post with the returned media ID as featured_media_id
3. Creates complete post with featured image

```

## Update Existing Post

```

AI automatically:
1. Uploads image using upload_media
2. Uses update_post with the media ID as featured_media_id
3. Confirms successful update

```

## Category Management Workflow

```

AI automatically:
1. Uses create_term with taxonomy "category", name and description
2. Returns category ID and details
3. Can be used for organizing posts

User: "Create a subcategory under Technology"
AI automatically:
1. Uses get_terms with taxonomy "category" to find Technology category ID
2. Uses create_term with parent parameter
3. Creates hierarchical category structure

```

## Tag Management Workflow

```

AI automatically:
1. Uses create_term with taxonomy "post_tag" for each relevant tag (rust, programming, tutorial)
2. Returns tag IDs for future reference
3. Tags can be applied to posts during creation

User: "Update the description of the 'rust' tag"
AI automatically:
1. Uses get_terms with taxonomy "post_tag" to find tag ID
2. Uses update_term with new description
3. Confirms update success

```

## Smart Content Creation Workflow

```

AI intelligently:
1. Uses get_terms to find existing categories
2. Finds "Technology" category (avoids creating duplicates)
3. Suggests relevant tags from get_terms with taxonomy "post_tag"
4. Uses create_post with the category and tag IDs
5. Creates well-organized content

User: "Add the 'tutorial' tag to post #456"
AI automatically:
1. Gets current post categories/tags using get_posts
2. Adds new tag to existing taxonomy
3. Uses update_post with all the tags to keep
4. Confirms successful update

```

## Complete Content Management Workflow

```

AI automatically:
1. Uses get_post to retrieve current post details
2. Shows current title, content, and taxonomy
3. Uses update_post with new title and categories
4. Preserves existing content and other metadata
5. Confirms successful update

User: "Delete the draft post about outdated technology"
AI automatically:
1. Uses get_posts to find draft posts
2. Identifies the specific post by content analysis
3. Uses delete_item with type=post and force=false (moves to trash)
4. Confirms post moved to trash for recovery if needed

```

## Content Lifecycle Management

```

AI automatically:
1. Uses get_post to retrieve draft details
2. Uses upload_media for featured image
3. Uses update_post with status="publish" and featured_media_id
4. Complete publication workflow in one operation

User: "Archive old posts from 2022"
AI automatically:
1. Uses get_posts to find posts from 2022
2. Shows list for user confirmation
3. Uses update_post to change status to "private"
4. Bulk content management operation

```

## AI-Assisted Taxonomy Management

```

AI intelligently:
1. Uses get_terms to scan existing categories
2. Finds similar: "Web Development", "ウェブ技術", "webdev"
3. Suggests: "Should I use existing 'Web Development' or create new 'ウェブ開発'?"
4. User confirms choice
5. Creates post with appropriate categorization

This workflow prevents duplicate/similar categories and maintains clean taxonomy structure.

```

## Error Handling

The WordPress integration includes comprehensive error handling:

- **Authentication Errors**: Invalid credentials or permissions
- **API Errors**: WordPress REST API specific errors
- **Network Errors**: Timeout, connection failures
- **Validation Errors**: Invalid parameters or data format
- **File Upload Errors**: Unsupported file types or size limits

All errors include detailed messages for debugging and user feedback.

## Supported File Types

`upload_media` accepts only the following types. Each file's content is checked against its type's magic number.

| Type | MIME type | Extensions |
|------|-----------|------------|
| JPEG | `image/jpeg` | .jpg, .jpeg, .jpe |
| PNG | `image/png` | .png |
| GIF | `image/gif` | .gif |
| WebP | `image/webp` | .webp |
| PDF | `application/pdf` | .pdf |
| MP4 video | `video/mp4` | .mp4, .m4v |
| WebM video | `video/webm` | .webm |
| Ogg video | `video/ogg` | .ogv |
| MP3 audio | `audio/mpeg` | .mp3 |
| MP4 audio | `audio/mp4` | .m4a |
| WAV audio | `audio/wav` | .wav |
| Ogg audio | `audio/ogg` | .ogg, .oga |

MIME types are case-insensitive, parameters such as `; charset=...` are ignored, and common aliases (`image/jpg`, `image/pjpeg`, `image/x-png`, `audio/mp3`, `audio/x-m4a`, `audio/x-wav`) are accepted.

The following are intentionally not supported:

- **SVG**: can embed scripts. WordPress also disables it by default
- **Plain text**: has no magic number, so its content cannot be checked
- **Office documents (.doc, .docx, etc.)**: the content can only be identified as a ZIP archive
- **QuickTime (.mov)**: the order of its leading data is not fixed, so it cannot be identified reliably

**Size limits**: files larger than 10 MiB are rejected. With `file_data`, the transport's message size limit (1 MiB by default for STDIO and HTTP, including the roughly 33% base64 overhead) usually applies first. `file_path` is not affected by that limit. WordPress's own limits (`upload_max_filesize` and `post_max_size`) also apply.

## Performance Optimization

- **Connection Pooling**: Reuses HTTP connections for better performance
- **Timeout Configuration**: Configurable request timeouts
- **Retry Logic**: Automatic retry for transient failures (up to 3 attempts). Create and delete requests are not resent after a timeout or server error, since WordPress may already have processed them
- **Efficient Uploads**: Streaming multipart uploads for large files

## Troubleshooting

## Common Issues

**Authentication Failed**
- Verify application password is correct
- Check username matches WordPress user
- Ensure user has appropriate permissions

**Upload Failed**
- Check file size against WordPress limits
- Verify MIME type is supported
- Ensure proper base64 encoding

**Connection Timeout**
- Increase `timeout_seconds` in configuration
- Check network connectivity
- Verify WordPress URL is accessible

## Debug Mode

Enable detailed logging by setting environment variable:

```bash

```

This will show detailed HTTP requests and responses for troubleshooting.

---

## Health Check System

The WordPress MCP integration includes a comprehensive health check system to validate your environment before performing operations. This ensures reliable operation and helps identify configuration issues early.

## `check_site`

Perform comprehensive environment validation with `check` `connection` (up to v0.33.0, `wordpress_health_check`). With `check` `site_health`, it runs the WordPress Site Health checks instead (up to v0.33.0, `get_site_health`; see [Site maintenance](#maintenance)).

**Parameters:**
- `check` (string, required): `connection` or `site_health`

**Usage Example:**

```json
{
  "tool": "check_site",
  "arguments": {
    "check": "connection"
  }
}

```

## Check Process

The health check performs five critical validation stages:

### 1. 🌐 Site Accessibility

- **Purpose**: Verify WordPress site is reachable
- **Test**: HTTP GET request to site URL
- **Success**: Site responds with 200 OK status
- **Failure**: Network timeout, DNS resolution, or server errors

### 2. 🔌 REST API Availability

- **Purpose**: Confirm WordPress REST API is enabled and accessible
- **Test**: GET request to `/wp-json/wp/v2/` endpoint
- **Success**: API responds with namespace information
- **Failure**: REST API disabled, blocked, or misconfigured

### 3. 🔐 Authentication Validation

- **Purpose**: Verify credentials are correct and user exists
- **Test**: Authenticated request to `/wp-json/wp/v2/users/me`
- **Success**: Returns user profile information
- **Failure**: Invalid username, incorrect password, or user not found

### 4. ✅ Permission Verification

- **Purpose**: Check that the credentials can read content
- **Test**: Authenticated GET requests to the posts list (`/wp-json/wp/v2/posts`) and the media list (`/wp-json/wp/v2/media`)
- **Success**: Both lists return a 2xx status. Write permissions (`publish_posts`, `upload_files`) are not verified
- **Failure**: Either list is refused or returns an error

### 5. 📁 Media Readable

- **Purpose**: Check that the media library can be read with the credentials
- **Test**: GET request to `/wp-json/wp/v2/media`
- **Success**: The media endpoint returned a 2xx status; the report shows `Media Readable: ✅`. The contents of the response are not read or validated
- **Failure**: The media endpoint is blocked or returns an error
- **Note**: This does not check the permission to upload (`upload_files`). Up to v0.29.0, the report called this line `Media Upload Possible`, although it was checked the same way

## Health Report

The health check returns a comprehensive report with the following information:

```json
{
  "status": "healthy",
  "site_info": {
    "url": "https://your-site.com",
    "name": "Your Site Name",
    "version": "6.3.2",
    "api_version": "2.0"
  },
  "user_info": {
    "id": 1,
    "username": "admin",
    "display_name": "Site Administrator",
    "email": "admin@yoursite.com",
    "roles": ["administrator"]
  },
  "capabilities": {
    "publish_posts": true,
    "upload_files": true,
    "edit_posts": true,
    "manage_options": true
  },
  "media_upload": {
    "supported": true,
    "test_upload_id": 789,
    "max_upload_size": "64M"
  },
  "performance": {
    "response_time_ms": 245,
    "api_response_time_ms": 89
  }
}

```

## Status Levels

**🟢 Healthy**
- All checks passed
- System ready for full operation
- No configuration issues detected

**🟡 Warning**
- Minor issues detected
- Basic functionality available
- Some features may be limited

**🔴 Critical**
- Major issues prevent operation
- Configuration required
- System not usable

## Troubleshooting Guide

### Site Accessibility Issues

```

🔧 Solutions:
   • Verify URL is correct and includes https://
   • Check site is online and responding
   • Ensure firewall/security plugins allow access
   • Test URL in browser manually

```

### REST API Problems

```

🔧 Solutions:
   • Enable REST API in WordPress settings
   • Check security plugins aren't blocking API
   • Verify .htaccess isn't blocking /wp-json/
   • Test API endpoint in browser: /wp-json/wp/v2/

```

### Authentication Failures

```

🔧 Solutions:
   • Regenerate application password
   • Verify username is exact match
   • Check user account is active
   • Ensure application passwords are enabled

```

### Permission Issues

```

🔧 Solutions:
   • Use a role that allows what you need: Contributor for drafts,
     Author to publish and upload media (avoid Editor and Administrator,
     see "Setting up Application Passwords")
   • Check user has publish_posts capability
   • Verify upload_files permission enabled
   • Review role-based access restrictions

```

### Upload Problems

```

🔧 Solutions:
   • Check upload_max_filesize in php.ini
   • Verify post_max_size setting
   • Ensure uploads directory is writable
   • Check disk space availability

```

## Best Practices

### Before Production Use

1. **Run Health Check**: Always validate environment first
2. **Monitor Performance**: Check response times regularly
3. **Test Permissions**: Verify all required capabilities
4. **Validate Uploads**: Confirm media functionality works

### Production Operations

#### Application Password Management

WordPress application passwords may be invalidated by:
- **Hosting Provider Policies**: Automatic expiration by hosting services
- **Security Plugin Policies**: Plugins like SiteGuard enforcing rotation
- **WordPress Updates**: Major core updates affecting authentication
- **Server Changes**: PHP or environment configuration modifications

**Monitoring Strategy:**

```bash

## Daily health monitoring (recommended)

cargo run --example comprehensive_test

## Deep diagnostic for authentication issues

cargo run --example settings_api_deep_diagnosis

## Authentication verification

cargo run --example auth_diagnosis

```

#### Maintenance Mode Operations

**LightStart Plugin Configuration:**
When using WordPress maintenance mode plugins, configure exclusions for REST API access:

```

## Add to LightStart exclusions (slug format, no leading slash):

wp-json/*

```

This ensures MCP-RS can continue content operations during maintenance windows.

**Benefits:**
- ✅ Content management continuity during maintenance
- ✅ Zero-downtime WordPress updates
- ✅ Emergency content access during site maintenance

#### Production Monitoring

**Alert Criteria:**
- **HTTP 401 Errors**: Application password expiration → Regenerate password
- **Connection Timeouts**: Network/hosting issues → Check infrastructure
- **API Changes**: Plugin/core updates → Verify endpoint compatibility
- **SSL Issues**: Certificate problems → Update certificates

**Incident Response:**
1. **Detection**: Automated monitoring or error reports
2. **Diagnosis**: Run `settings_api_deep_diagnosis` for detailed analysis
3. **Classification**:
   - Password issue → WordPress Admin → Generate new application password
   - Plugin interference → Configure maintenance mode exclusions
   - Network problems → Infrastructure team investigation
4. **Resolution**: Apply fix and verify with comprehensive test
5. **Documentation**: Update operational logs and procedures

### Automated Monitoring

```rust

use mcp_rs::handlers::wordpress::WordPressHandler;

async fn monitor_wordpress_health() {
    let handler = WordPressHandler::new(config).await?;

    match handler.health_check().await {
        Ok(report) if report.status == "healthy" => {
            println!("✅ WordPress system healthy");
        },
        Ok(report) => {
            println!("⚠️ Issues detected: {}", report.status);
            // Handle warnings or critical issues
        },
        Err(e) => {
            println!("❌ Health check failed: {}", e);
            // Alert administrators
        }
    }
}

```

### Integration Workflow

```

   ├── Configure mcp-config.toml
   ├── Run check_site (check: connection)
   └── Address any issues found

2. Validation Success
   ├── Proceed with content operations
   ├── Monitor performance metrics
   └── Schedule regular health checks

3. Issue Detection
   ├── Review detailed error messages
   ├── Apply recommended solutions
   └── Re-run health check to verify fixes

4. Production Monitoring
   ├── Weekly comprehensive tests
   ├── Application password rotation (as needed)
   ├── Maintenance mode coordination
   └── Incident response procedures

```

This health check system ensures your WordPress integration is production-ready and helps prevent common configuration issues that could interrupt your workflow.
