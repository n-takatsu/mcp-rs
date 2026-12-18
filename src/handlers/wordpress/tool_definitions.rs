//! ツールの定義の一覧（list_toolsが返す）

use super::*;

/// 項目のツールの引数`taxonomy`の説明（#876）
const TAXONOMY_ARGUMENT: &str = "'category' (post categories), 'post_tag' (post tags), or another taxonomy's name or rest_base from get_taxonomies. If it is the name of one taxonomy and the rest_base of another, the one with that rest_base is used";

/// mcp-rsのWordPressのツールの定義。注釈（`annotations`）と、許可した
/// カスタム投稿タイプの案内は、`list_tools`が付ける
pub(super) fn tool_definitions() -> Vec<Tool> {
    vec![
        Tool {
            name: "wordpress_health_check".to_string(),
            title: Some("Check the WordPress connection".to_string()),
            description: "Check that mcp-rs can use the WordPress site: whether the site and its REST API answer, whether the credentials sign in, whether the user has the permissions the tools need, and whether the media library can be read. Changes nothing. Use it first when other tools fail. Returns a report with the site name and URL, each check's result, and the reason for each failure.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_posts".to_string(),
            title: Some("List posts".to_string()),
            description: "List WordPress posts, pages (post_type 'page') or the items of an allowed custom post type, published ones by default. Use search, categories, tags, author, after and before (publish date), and modified_after and modified_before (last modified date) to narrow them, and get_post to read one item's full content. post_type 'all' lists every published post and page at once (at most 10,000 of each), for an overview of the whole site, and takes no other argument. Any argument other than status (search, a filter, sorting, per_page or page) makes it return one page and the total. With none of them, or with status alone, it returns all posts, but at most 10,000, without the total; on larger sites pass page and per_page and read page after page. The full list is read 100 items at a time, not as one snapshot: if items are added, removed or re-dated while it is read, mcp-rs reads it again when the total changes or an item appears twice, but an item can still be missed in rare cases. Each item has its ID, title, status, date, last modified date, link, slug and excerpt.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page", "all"],
                        "description": "What to list: 'post' (blog posts, the default), 'page' (static pages such as About), or 'all' (every published post and page, with no other argument).",
                        "default": "post"
                    },
                    "status": {
                        "type": "string",
                        "description": "Which items to list (optional): 'publish' (default), 'future' (scheduled), 'draft', 'pending', 'private', or 'any'. Several can be given with commas, e.g. 'future,draft'. Other than 'publish', the credentials must be allowed to edit them"
                    },
                    "search": {
                        "type": "string",
                        "description": "Keyword to search for in the title and content (optional)"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Only posts in any of these category IDs (optional; get_terms with taxonomy 'category' lists them). Pages have no categories"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Only posts with any of these tag IDs (optional; get_terms with taxonomy 'post_tag' lists them). Pages have no tags"
                    },
                    "author": {
                        "type": "number",
                        "description": "Author user ID (optional)"
                    },
                    "after": {
                        "type": "string",
                        "description": "Only items published after this date or date-time, ISO8601 in the site's time zone, e.g. '2026-11-01' (optional)"
                    },
                    "before": {
                        "type": "string",
                        "description": "Only items published before this date or date-time (optional)"
                    },
                    "modified_after": {
                        "type": "string",
                        "description": "Only items last modified after this date or date-time, ISO8601 in the site's time zone (optional)"
                    },
                    "modified_before": {
                        "type": "string",
                        "description": "Only items last modified before this date or date-time (optional). To find posts not updated for a long time, use it with orderby 'modified' and order 'asc'"
                    },
                    "orderby": {
                        "type": "string",
                        "enum": ["date", "modified", "title", "id", "slug", "author", "relevance", "menu_order"],
                        "description": "Sort field (optional, default 'date'). 'relevance' needs search. 'menu_order' (the page order) is for pages only"
                    },
                    "order": {
                        "type": "string",
                        "enum": ["asc", "desc"],
                        "description": "Sort order (optional, default 'desc')"
                    },
                    "per_page": {
                        "type": "number",
                        "description": "Items per page, 1-100 (optional). With any argument other than status, only one page is read (default 20 per page), and the result shows the total"
                    },
                    "page": {
                        "type": "number",
                        "description": "Page number, from 1 (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_post".to_string(),
            title: Some("Read a post or page".to_string()),
            description: "Read one WordPress post, page, or custom post type item by ID, with its full content. Returns the ID, title, status, date, slug, link (for an item that is not published, a preview URL to open while signed in to WordPress), categories, tags, featured image and content. By default the content is the editable source (with Gutenberg block markup), which can be passed back to update_post unchanged. If the credentials cannot edit the item, the content is rendered HTML instead and is labeled so; do not write that back with update_post, because it would replace the blocks. Use get_posts to find the ID (post_type 'page' for pages).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to retrieve"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Content type to retrieve. Defaults to 'post'.",
                        "default": "post"
                    },
                    "format": {
                        "type": "string",
                        "enum": ["raw", "rendered", "text"],
                        "description": "How to return the content. 'raw': editable source (requires edit permission; falls back to rendered HTML otherwise). 'rendered': HTML as displayed on the site. 'text': plain text with tags removed. Defaults to 'raw'.",
                        "default": "raw"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "check_social_preview".to_string(),
            title: Some("Check how a post looks when shared".to_string()),
            description: "Check, before publishing, the title, description and image that social media (X, Facebook and others) will show when a post, page or custom post type item is shared. Changes nothing. The values come from Yoast SEO if it is installed, and otherwise from the post's title, excerpt and featured image, which themes and SEO plugins usually use (WordPress itself does not output these OGP tags). Warns when the title or description is empty, when there is no featured image, and when the image is smaller than 1200x630 or taller than it is wide. Also returns the post's link, or its preview URL if it is not published.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to check"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Content type. Defaults to 'post'.",
                        "default": "post"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_abilities".to_string(),
            title: Some("List the site's abilities".to_string()),
            description: "List the abilities that WordPress and its plugins offer through the Abilities API (WordPress 6.9 and later), such as reading or changing a post's SEO data with Yoast SEO, or a site audit with Rank Math. Each has its name, label, category, kind (read-only, changes data, or destructive) and which tool runs it. With name, returns one ability's description and its input and output schema: read it before running the ability. Run read-only abilities with get_ability_result, and the others with run_ability, only if the mcp-rs config allows them.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "One ability's name, e.g. 'yoast-seo/get-post-seo-data' (optional): returns its input and output schema"
                    },
                    "category": {
                        "type": "string",
                        "description": "Only abilities in this category (optional)"
                    },
                    "namespace": {
                        "type": "string",
                        "description": "Only abilities of this plugin, e.g. 'yoast-seo' or 'rank-math' (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_ability_result".to_string(),
            title: Some("Run a read-only ability".to_string()),
            description: "Run a read-only ability of the WordPress Abilities API and return its result, for example 'yoast-seo/get-post-seo-data' or 'rank-math/get-post-seo-meta' with input {\"post_id\": 123} to read a post's SEO title, meta description, robots and social media values. Changes nothing. Use get_abilities to find abilities and read their input schema. Abilities that change data are refused here: use run_ability.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The ability's name, e.g. 'yoast-seo/get-post-seo-data'"
                    },
                    "input": {
                        "description": "The ability's input, as its input schema says (get_abilities with name), usually an object such as {\"post_id\": 123}. Omit it for an ability without input"
                    }
                },
                "required": ["name"]
            }),
            ..Default::default()
        },
        Tool {
            name: "run_ability".to_string(),
            title: Some("Run an ability that changes data".to_string()),
            description: "Run an ability of the WordPress Abilities API that changes data, for example 'yoast-seo/update-post-seo-data' to set a post's SEO title, meta description or noindex. Only abilities listed in abilities in the mcp-rs config can be run; get_abilities shows which. Read the ability's input schema with get_abilities first, and confirm the change with the user. Read-only abilities are refused here: use get_ability_result.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The ability's name, e.g. 'yoast-seo/update-post-seo-data'"
                    },
                    "input": {
                        "description": "The ability's input, as its input schema says (get_abilities with name), e.g. {\"post_id\": 123, \"meta_description\": \"...\"}"
                    }
                },
                "required": ["name"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_rest_data".to_string(),
            title: Some("Read from a plugin's REST API".to_string()),
            description: "Send a GET request to a REST API route that a plugin adds, such as 'redirection/v1/redirect' (Redirection) or 'rankmath/v1/...' (Rank Math), and return the response. Changes nothing. Only the namespaces listed in rest_namespaces in the mcp-rs config can be used; the error lists them. With the namespace alone as path (e.g. 'redirection/v1'), WordPress lists the namespace's routes and their parameters. WordPress's own routes (wp/v2) are not available here: use the other WordPress tools. Long responses are cut at 100,000 characters: use per_page, page or _fields in query to get less.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "The route after /wp-json/, e.g. 'redirection/v1/redirect' or 'redirection/v1/redirect/5'"
                    },
                    "query": {
                        "type": "object",
                        "description": "Query parameters (optional), e.g. {\"per_page\": 10, \"page\": 2}. Nested objects become name[key]. Names starting with '_' are refused, except _fields"
                    }
                },
                "required": ["path"]
            }),
            ..Default::default()
        },
        Tool {
            name: "run_rest_request".to_string(),
            title: Some("Change data through a plugin's REST API".to_string()),
            description: "Send a POST, PUT, PATCH or DELETE request to a REST API route that a plugin adds, such as 'rankmath/v1/updateMeta' (Rank Math) or 'redirection/v1/redirect' (Redirection), and return the response. Only the namespaces and methods listed in rest_namespaces in the mcp-rs config can be used; the error lists them. mcp-rs does not check the values: WordPress and the plugin save what is sent, so read the route's parameters first (get_rest_data with the namespace as path), and confirm the change with the user. For GET, use get_rest_data.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "method": {
                        "type": "string",
                        "enum": ["POST", "PUT", "PATCH", "DELETE"],
                        "description": "The HTTP method"
                    },
                    "path": {
                        "type": "string",
                        "description": "The route after /wp-json/, e.g. 'rankmath/v1/updateMeta'"
                    },
                    "query": {
                        "type": "object",
                        "description": "Query parameters (optional). Names starting with '_' are refused, except _fields"
                    },
                    "body": {
                        "description": "The JSON body (optional), as the route expects, e.g. {\"objectType\": \"post\", \"objectID\": 123, \"meta\": {\"rank_math_title\": \"...\"}}"
                    }
                },
                "required": ["method", "path"]
            }),
            ..Default::default()
        },
        Tool {
            name: "search_site".to_string(),
            title: Some("Search the site".to_string()),
            description: "Search the site's published posts, pages and other public post types at once (or its categories and tags with type 'term'), as the site's own search does. Returns each result's ID, title, URL, type and subtype (the post type or taxonomy). Use it to find posts to link to from another post, or the ID of a post when only its subject is known. Drafts and private posts are not found: use get_posts with status for those.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "search": {
                        "type": "string",
                        "description": "The words to search for"
                    },
                    "type": {
                        "type": "string",
                        "enum": ["post", "term", "post-format"],
                        "description": "What to search (optional): 'post' (posts, pages and other post types; the default), 'term' (categories, tags and other taxonomies) or 'post-format'"
                    },
                    "subtype": {
                        "type": "string",
                        "description": "Only these post types or taxonomies (optional), comma-separated, e.g. 'page' or 'post,page' (with type 'term': 'category' or 'post_tag')"
                    },
                    "per_page": {
                        "type": "number",
                        "description": "Results per page, 1-100 (optional, default 10)"
                    },
                    "page": {
                        "type": "number",
                        "description": "Page number, from 1 (optional)"
                    }
                },
                "required": ["search"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_plugins".to_string(),
            title: Some("List plugins".to_string()),
            description: "List the plugins installed on the site, with their version and whether each is active, to know which features the site has (for example, which SEO plugin is in use). Changes nothing: mcp-rs does not activate, deactivate or install plugins. WordPress lists plugins only to users who may manage them (administrators); otherwise the error says so.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["active", "inactive"],
                        "description": "Only active or only inactive plugins (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_themes".to_string(),
            title: Some("List themes".to_string()),
            description: "List the themes installed on the site, with their version, whether each is the active theme, its parent theme (for a child theme), and whether it is a block theme. Changes nothing. If the credentials may not switch themes, only the active theme is listed, and the result says so.".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_site_health".to_string(),
            title: Some("Check Site Health".to_string()),
            description: "Run the WordPress Site Health checks that WordPress offers over the REST API (automatic updates, loopback requests, HTTPS, connection to WordPress.org, page cache) and return each one's result ('critical', 'recommended' or 'good') and what to do, the ones to fix first. The Authorization header check is not run: only the Site Health screen can run it. Changes nothing. Some checks take several seconds. The Site Health screen in the WordPress admin has more checks (such as the PHP version). Needs a WordPress user who may view Site Health (administrators). wordpress_health_check, by contrast, checks only whether mcp-rs can use the site.".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_users".to_string(),
            title: Some("List authors".to_string()),
            description: "List the site's users with their ID, display name and slug, to find the ID to pass as author to get_posts. Changes nothing. Returns no email addresses or other personal data. WordPress lists only users who have published posts, unless the WordPress user in the mcp-rs config may list users (administrators).".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_unused_media".to_string(),
            title: Some("Find unused media".to_string()),
            description: format!("List media files that no post seems to use: not in the content or as the featured image of any post or page (or allowed custom post type) in any status, and not the site logo or icon. Changes nothing and deletes nothing. Reads the whole media library and every post, so it can take a while on a large site, and needs credentials that may edit others' posts (Editor or Administrator). The result is a list of candidates, the oldest first (at most {MAX_UNUSED_MEDIA_LISTED}): widgets, theme header and background images, menus, custom fields and plugin data are not checked, so check each one before deleting it with delete_media (which deletes permanently)."),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_post_markdown".to_string(),
            title: Some("Export a post as Markdown".to_string()),
            description: "Return a post, page or allowed custom post type item as Markdown with YAML front matter (title, ID, status, dates, link, slug, author, category and tag names, excerpt and featured image URL), to keep a copy or to move it to another system. Changes nothing. Headings, paragraphs, lists, quotes, code, tables, links and images become Markdown; images and embeds keep their URLs on the site, so download them separately if the copy must not depend on the site. Layout that Markdown has no form for (columns, buttons, colors) is reduced to its text. Shortcodes stay as written.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post ID"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "'post' (default), 'page', or an allowed custom post type"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_reusable_blocks".to_string(),
            title: Some("List reusable blocks".to_string()),
            description: "List the site's reusable blocks (called patterns in the editor since WordPress 6.3; created by users, such as a call to action used in many posts), or read one with its content. A synced block is placed in a post with <!-- wp:block {\"ref\":ID} /-->, and a change to it shows everywhere it is placed; an unsynced one is a starting point whose content is copied into a post. Theme and plugin patterns are listed by get_block_patterns.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "block_id": {
                        "type": "number",
                        "description": "One reusable block's ID, to read its content (optional)"
                    },
                    "search": {
                        "type": "string",
                        "description": "Only blocks whose title or content has these words (optional)"
                    },
                    "per_page": {
                        "type": "number",
                        "description": "Blocks per page, 1-100 (optional, default 20)"
                    },
                    "page": {
                        "type": "number",
                        "description": "Page number, from 1 (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "create_reusable_block".to_string(),
            title: Some("Create a reusable block".to_string()),
            description: "Create a reusable block (a pattern in the editor) from block markup or Markdown, such as a call to action to place in many posts. It is ready to use in the editor at once; it is not shown on the site until it is placed in a post. A synced block (the default) is placed with <!-- wp:block {\"ref\":ID} /-->, and editing it later changes every post where it is placed. Confirm the content with the user first.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "The name shown in the editor"
                    },
                    "content": {
                        "type": "string",
                        "description": "The content: block markup (each block in <!-- wp:name --> ... <!-- /wp:name -->), or Markdown with content_format 'markdown'"
                    },
                    "content_format": {
                        "type": "string",
                        "enum": ["html", "markdown"],
                        "description": "'html' (the default): content is block markup. 'markdown': content is Markdown, converted to editor blocks",
                        "default": "html"
                    },
                    "synced": {
                        "type": "boolean",
                        "description": "true (the default): posts show the block's current content. false: an unsynced pattern, copied into posts (WordPress 6.3 and later)",
                        "default": true
                    }
                },
                "required": ["title", "content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_block_patterns".to_string(),
            title: Some("List block patterns".to_string()),
            description: "List the block patterns that WordPress, the theme and plugins offer (ready-made layouts such as a header, a call to action or a pricing table), or read one with its content to copy into a post. Changes nothing. The reusable blocks that users made are listed by get_reusable_blocks. Needs WordPress 6.0 or later.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "One pattern's name, e.g. 'twentytwentyfive/cta-newsletter', to read its content (optional)"
                    },
                    "category": {
                        "type": "string",
                        "description": "Only patterns in this category (optional), e.g. 'call-to-action', 'header', 'footer'"
                    },
                    "search": {
                        "type": "string",
                        "description": "Only patterns whose name, title, description or keywords have this text (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_menus".to_string(),
            title: Some("List navigation menus".to_string()),
            description: "List the site's navigation menus (ID, name, the locations where each is shown) and the theme's menu locations (such as the header or footer). On a block theme, also lists the navigation posts that the Navigation block uses instead, and how to change them. Changes nothing. Menus need a WordPress user who may change the theme's options (administrators).".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_menu_items".to_string(),
            title: Some("List a menu's items".to_string()),
            description: "List the items of one navigation menu in the order they are shown, with each item's ID, title, URL, what it links to (a post, page, category or a url), its parent, its position among the items with the same parent, and its depth (0 is the top level). Use the IDs with update_menu_item and delete_menu_item.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "menu_id": {
                        "type": "number",
                        "description": "The menu's ID (see get_menus)"
                    }
                },
                "required": ["menu_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "create_menu_item".to_string(),
            title: Some("Add an item to a menu".to_string()),
            description: "Add a link to a navigation menu: to a post or page (post_id), to a category, tag or other term (term_id), or to any url. It shows on the site at once wherever the menu is assigned, so confirm it with the user first. Without parent and position, it is added at the end of the top level.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "menu_id": {
                        "type": "number",
                        "description": "The menu's ID (see get_menus)"
                    },
                    "post_id": {
                        "type": "number",
                        "description": "Link to this post, page or other post type item (give one of post_id, term_id and url)"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "The post type of post_id (optional, default 'post'; 'page' for pages)"
                    },
                    "term_id": {
                        "type": "number",
                        "description": "Link to this category, tag or other term's archive"
                    },
                    "taxonomy": {
                        "type": "string",
                        "description": "The taxonomy of term_id (optional, default 'category'; 'post_tag' for tags)"
                    },
                    "url": {
                        "type": "string",
                        "description": "Link to this url: https:// or http://, a path of this site starting with '/', or '#...'. Needs title"
                    },
                    "title": {
                        "type": "string",
                        "description": "The text shown in the menu (optional for post_id and term_id: the default is the post's or term's name)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "Put it under this item of the same menu (optional; 0 or left out: the top level)"
                    },
                    "position": {
                        "type": "number",
                        "description": "Place among the items with the same parent, from 1 (optional; the default is the end)"
                    }
                },
                "required": ["menu_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_menu_item".to_string(),
            title: Some("Change or move a menu item".to_string()),
            description: "Change a navigation menu item's title or url, or move it (with its sub-items) to another place: another parent, or another position among the items with the same parent. Other items' order is updated to match. The change shows on the site at once. To link the item to another post or term, delete it and add a new one.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "number",
                        "description": "The menu item's ID (see get_menu_items)"
                    },
                    "title": {
                        "type": "string",
                        "description": "The new text shown in the menu (optional). For an item that links to a post or term, \"\" goes back to the post's or term's name"
                    },
                    "url": {
                        "type": "string",
                        "description": "The new url (optional; only for an item that links to a url)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "Move it under this item of the same menu (optional; 0: the top level)"
                    },
                    "position": {
                        "type": "number",
                        "description": "Move it to this place among the items with the same parent, from 1 (optional). Without parent, it stays under the same parent"
                    }
                },
                "required": ["item_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_menu_item".to_string(),
            title: Some("Remove an item from a menu".to_string()),
            description: "Remove an item from a navigation menu, permanently (menu items have no trash). Its sub-items move up to its place. The linked post or page is not changed. Confirm with the user first.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "number",
                        "description": "The menu item's ID (see get_menu_items)"
                    }
                },
                "required": ["item_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "check_post_structure".to_string(),
            title: Some("Check a post's headings, links and images".to_string()),
            description: "Check the structure of a post, page or custom post type item for SEO, as its content is shown on the site. Changes nothing. Lists the headings (h1-h6) as an outline, the links to this site and to other sites, and the images without alt text. Each link to this site is requested once without signing in, to find broken links (404 or 410), redirected links and the post each link goes to (from the Link header WordPress sends); links to other sites are only listed, not requested. At most 50 links are checked, 4 at a time. Warns about an h1 in the content (the theme usually shows the title as the h1), skipped heading levels, empty headings, links without text and images without alt text. Use get_posts to find posts to check, and update_post or replace_in_posts to fix them.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to check"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Content type. Defaults to 'post'.",
                        "default": "post"
                    },
                    "check_links": {
                        "type": "boolean",
                        "description": "Request each link to this site to find broken and redirected links (default true). false only lists the links",
                        "default": true
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "check_external_links".to_string(),
            title: Some("Check links to other sites".to_string()),
            description: "Check the links to other sites in published posts or pages, and report, post by post, the broken ones (404 or 410), the redirected ones (with where they go) and the ones that could not be checked. Changes nothing. Each link is requested once without signing in, with HEAD (GET without reading the body when HEAD is refused); redirects are reported, not followed. For safety, only http and https links on port 80 or 443 to public addresses are requested (never this machine or a private network). Without post_id, it reads the published items of post_type in order of ID, oldest first: count items from offset; when it cannot finish them all (at most 100 links per call, one request at a time to each site with a pause between, and a time limit), it says which offset (and link_offset, when it stopped in the middle of an item) to use next. With post_id, it checks that item only. Links to this site are not checked here: use check_post_structure. Use update_post or replace_in_posts to fix links.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Check only this post or page (any status the credentials can read). Without it, published items are checked from offset"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "Content type: 'post' (default), 'page', or a type in post_types of the config",
                        "default": "post"
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Without post_id: how many published items to skip, in order of ID (default 0). Use the offset the previous call gave to go on",
                        "default": 0
                    },
                    "count": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Without post_id: how many published items to read (1 to 100, default 20). Fewer are checked when they have more than 100 links in all",
                        "default": 20
                    },
                    "link_offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "How many links to skip in the first item (default 0). Only the links that are requested count, each URL once: links to this site, links that are not requested for safety, and repeated URLs do not count. Use the link_offset the previous call gave, when it stopped in the middle of an item",
                        "default": 0
                    }
                }
            }),
            ..Default::default()
        },
        Tool {
            name: "measure_page_speed".to_string(),
            title: Some("Measure how fast a page loads".to_string()),
            description: "Measure how fast a public page of this WordPress site loads, with Google PageSpeed Insights (Lighthouse). Changes nothing. The page URL is sent to Google, which loads the page without signing in, so only published pages can be measured (not drafts or private posts), and only pages of this site. Takes about 10 to 60 seconds. Returns the performance score (0-100), the lab metrics (LCP, CLS, TBT, FCP, Speed Index), the field data from real Chrome users over the last 28 days if the page has enough visits (LCP, INP, CLS, FCP, rated FAST, AVERAGE or SLOW), and up to 5 opportunities with their estimated savings. Without an API key in [pagespeed] of the config file, Google allows only a small quota shared by all users.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The page to measure: a full URL of a page of this site (such as a post's link from get_post), or a path relative to the site URL such as /about/. Defaults to the site's home page"
                    },
                    "strategy": {
                        "type": "string",
                        "enum": ["mobile", "desktop"],
                        "description": "Measure as a mobile phone or as a desktop computer. Defaults to 'mobile' (what Google uses for search)",
                        "default": "mobile"
                    }
                }
            }),
            ..Default::default()
        },
        Tool {
            name: "create_post".to_string(),
            title: Some("Create a post or page".to_string()),
            description: "Create a WordPress post, page or custom post type item. Only title and content are required. Optionally set categories, tags, terms of custom taxonomies, a featured image (a media ID from upload_media or get_media), SEO meta fields, slug, excerpt, a publish date for scheduling (status 'future'), and YouTube or social media URLs to embed after the content. It is a draft unless status says otherwise, so nothing is published by accident. Returns the new item's ID, status, slug and link (a preview URL for a draft), and lists any URL that was not embedded.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "terms": {
                        "type": "object",
                        "description": "Terms of taxonomies, such as a custom post type's own categories: {\"<taxonomy rest_base>\": [term IDs]}, e.g. {\"product_cat\": [12, 15]}. Each listed taxonomy's terms are replaced with the given ones. See get_taxonomies and get_terms",
                        "additionalProperties": {"type": "array", "items": {"type": "integer", "minimum": 1}}
                    },
                    "title": {
                        "type": "string",
                        "description": "The post/page title"
                    },
                    "content": {
                        "type": "string",
                        "description": "Body as HTML or Gutenberg block markup (the format get_post returns), or Markdown with content_format 'markdown'"
                    },
                    "content_format": {
                        "type": "string",
                        "enum": ["html", "markdown"],
                        "description": "'html' (the default): content is sent as it is. 'markdown': content is Markdown, converted to editor blocks (paragraphs, headings, lists, quotes, code, images, tables, separators; raw HTML becomes an HTML block). An image in a paragraph of its own whose file is in this site's media library gets its media ID",
                        "default": "html"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "'post' (a blog post, the default), 'page' (a static page), or an allowed custom post type.",
                        "enum": ["post", "page"],
                        "default": "post"
                    },
                    "status": {
                        "type": "string",
                        "description": "'draft' (the default, not shown on the site), 'publish' (shown at once), 'pending' (awaiting review), 'private' (only for signed-in editors), 'future' (scheduled; needs date), or a custom status registered on the site (for example by a plugin).",
                        "default": "draft"
                    },
                    "date": {
                        "type": "string",
                        "description": "Publication date (ISO8601 format, required for 'future' status)"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Category IDs from get_terms with taxonomy 'category' (optional). Without it, WordPress puts a post in the default category. A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs from get_terms with taxonomy 'post_tag' (optional). A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
                    },
                    "featured_media_id": {
                        "type": "number",
                        "description": "Featured image media ID from upload_media or get_media (optional). If WordPress does not set it (for example, the media ID does not exist), the item is still created and the result says so"
                    },
                    "meta": {
                        "type": "object",
                        "description": "Meta fields to set (optional). WordPress saves only meta registered in its REST API and silently drops the rest; the result lists any that are not in the response (which may not have been saved). Yoast SEO 29 registers its fields (e.g. _yoast_wpseo_metadesc, _yoast_wpseo_meta-robots-noindex). For SEO plugin values, the plugin's abilities (get_abilities) are more reliable",
                        "additionalProperties": {"type": "string"}
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    },
                    "excerpt": {
                        "type": "string",
                        "description": "A short summary of the post (optional), shown in post lists and often used as the meta description. If omitted, WordPress makes one from the content. Custom post types without excerpt support do not keep it: the result then says that the excerpt was not saved (posts and pages keep it)"
                    },
                    "youtube_urls": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "YouTube videos to embed after the content (optional), each as a video player: youtube.com/watch?v=..., youtu.be/..., youtube.com/embed/..., youtube.com/shorts/..., youtube.com/live/... or youtube-nocookie.com/embed/.... Other forms are left out and listed in the result. To embed in the middle of the content, write it into content instead"
                    },
                    "social_urls": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Social media posts to embed after the content (optional), each on its own line for WordPress to show as an embed: X/Twitter, Instagram posts (instagram.com/p/...), Facebook or TikTok. WordPress itself does not embed Instagram or Facebook (since 5.5.2), so those stay plain links unless the site has a plugin for them. Other URLs are left out and listed in the result"
                    }
                },
                "required": ["title", "content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_comments".to_string(),
            title: Some("List comments".to_string()),
            description: "List WordPress comments, optionally for one post: ID, post, parent, status, author name, date and content. Only approved comments by default; use status 'hold' to find comments awaiting moderation. Commenters' email and IP addresses are never returned. Use update_comment to approve, hold or mark as spam, create_comment to reply, and delete_comment to delete.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Optional post ID to filter comments"
                    },
                    "status": {
                        "type": "string",
                        "enum": COMMENT_LIST_STATUSES,
                        "description": "Comment status: 'approve' (approved, the default), 'hold' (awaiting moderation), 'spam', 'trash', or 'all' (approved and awaiting moderation)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_post_types".to_string(),
            title: Some("List post types".to_string()),
            description: "List the site's post types (post, page, and custom ones such as products or events) with their taxonomies, and whether mcp-rs may use each. Custom post types are used only when listed in post_types in the mcp-rs config. Use it before working with custom post types, then get_taxonomies and get_terms for their categories.".to_string(),
            input_schema: serde_json::json!({"type": "object", "properties": {}, "required": []}),
            ..Default::default()
        },
        Tool {
            name: "get_taxonomies".to_string(),
            title: Some("List taxonomies".to_string()),
            description: "List the site's taxonomies (categories, tags, and custom ones such as product categories) with the post types they belong to and the rest_base to use as the key in the terms argument of create_post and update_post. Use get_terms next to get the term IDs of one taxonomy.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_type": {
                        "type": "string",
                        "description": "Only the taxonomies of this post type"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_terms".to_string(),
            title: Some("List the terms of a taxonomy".to_string()),
            description: "List the terms of one taxonomy, at most 10,000: the post categories ('category'), the post tags ('post_tag'), or a custom taxonomy such as the product categories of a shop. Returns each term's ID, name, slug, parent, number of posts and description. Use the IDs in the categories, tags or terms argument of create_post and update_post, or in the categories or tags argument of get_posts.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "taxonomy": {
                        "type": "string",
                        "description": TAXONOMY_ARGUMENT
                    }
                },
                "required": ["taxonomy"]
            }),
            ..Default::default()
        },
        Tool {
            name: "create_term".to_string(),
            title: Some("Create a category, tag or term".to_string()),
            description: "Create a term in a taxonomy: a post category ('category'), a post tag ('post_tag'), or a term of a custom taxonomy. A category or other hierarchical term can be put under a parent. Fails if a term with the same name already exists (under the same parent): check get_terms first. Returns the new term's ID, to use in the categories, tags or terms argument of the post tools.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "taxonomy": {
                        "type": "string",
                        "description": TAXONOMY_ARGUMENT
                    },
                    "name": {
                        "type": "string",
                        "description": "Term name"
                    },
                    "description": {
                        "type": "string",
                        "description": "Term description (optional)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "Parent term ID (optional; only for hierarchical taxonomies such as categories)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "Custom slug (optional, e.g. an ASCII slug for non-ASCII names)"
                    }
                },
                "required": ["taxonomy", "name"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_term".to_string(),
            title: Some("Edit a category, tag or term".to_string()),
            description: "Change a term's name, description, parent or slug: a post category ('category'), a post tag ('post_tag'), or a term of a custom taxonomy. Only the fields given are changed, and WordPress does not change the slug when the name changes. Posts with the term keep it. Returns the term ID and name.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "taxonomy": {
                        "type": "string",
                        "description": TAXONOMY_ARGUMENT
                    },
                    "term_id": {
                        "type": "number",
                        "description": "Term ID to update, from get_terms"
                    },
                    "name": {
                        "type": "string",
                        "description": "New name (optional)"
                    },
                    "description": {
                        "type": "string",
                        "description": "New description (optional)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "New parent term ID (optional; only for hierarchical taxonomies such as categories; use 0 to clear)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "New slug (optional; WordPress does not auto-update the slug when the name changes)"
                    }
                },
                "required": ["taxonomy", "term_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_term".to_string(),
            title: Some("Delete a category, tag or term".to_string()),
            description: "Delete a term permanently: a post category ('category'), a post tag ('post_tag'), or a term of a custom taxonomy. WordPress has no trash for terms, so force must be true. The term is removed from every post that has it; posts that were only in a deleted category are moved to the default category, which itself cannot be deleted. Returns the term ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "taxonomy": {
                        "type": "string",
                        "description": TAXONOMY_ARGUMENT
                    },
                    "term_id": {
                        "type": "number",
                        "description": "Term ID to delete, from get_terms"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Must be true: WordPress has no trash for terms, so they can only be deleted permanently"
                    }
                },
                "required": ["taxonomy", "term_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_revisions".to_string(),
            title: Some("List revisions".to_string()),
            description: "List the revisions (saved earlier versions) of a post or page, newest first: revision ID, date, author, title, length and the start of the content. Needs credentials with edit permission on the post. Use get_revision to read one in full, and restore_revision to go back to it.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_revision".to_string(),
            title: Some("Read a revision".to_string()),
            description: "Read one revision (an earlier saved version) of a post or page: its title, excerpt and full content, as editable source by default. To see only what changed between two versions, use compare_revisions instead. Get the revision ID from get_revisions.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "revision_id": {
                        "type": "number",
                        "description": "Revision ID, from get_revisions"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    },
                    "format": {
                        "type": "string",
                        "enum": ["raw", "rendered", "text"],
                        "description": "'raw' (editable source, the default), 'rendered' (HTML), or 'text' (plain text)",
                        "default": "raw"
                    }
                },
                "required": ["post_id", "revision_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_post_blocks".to_string(),
            title: Some("List the blocks of a post".to_string()),
            description: "List the editor blocks of a post or page, in order: block number (nested blocks as 3.1, 3.2), block name, attributes and the start of the text. Pass block to read one block's full source. Returns the post's version, which update_post_block needs. Use it with update_post_block to change one part of a long post without sending the whole body. Posts written in the classic editor have no blocks: use get_post and update_post for them. Needs credentials with edit permission on the post.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    },
                    "block": {
                        "type": "string",
                        "description": "Block number from the list, such as \"3\" or \"3.2\". Omit it to list all blocks"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_post_block".to_string(),
            title: Some("Change one block of a post".to_string()),
            description: "Replace, insert or delete one editor block of a post or page, sending the rest of the body unchanged (WordPress may still adjust the HTML when it saves, for example removing HTML this account may not use; the result says so). Get the block number and version from get_post_blocks. If the post was changed after it was read (version differs), nothing is changed: read it again. The check is not atomic: a save made by someone else between the check and this save can still be overwritten. content is block markup (<!-- wp:paragraph --><p>...</p><!-- /wp:paragraph -->) or Markdown with content_format 'markdown', and may hold several blocks. The change is saved at once, so on a published post it is shown on the site. Block numbers after the changed block may shift: read them again before the next change. Returns the new version.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    },
                    "block": {
                        "type": "string",
                        "description": "Block number from get_post_blocks, such as \"3\" or \"3.2\""
                    },
                    "action": {
                        "type": "string",
                        "enum": ["replace", "insert_before", "insert_after", "delete"],
                        "description": "'replace' (the default) the block with content, insert content before or after it, or delete it",
                        "default": "replace"
                    },
                    "content": {
                        "type": "string",
                        "description": "The new blocks (not needed for delete). Inside a list, give list-item blocks or a Markdown list"
                    },
                    "content_format": {
                        "type": "string",
                        "enum": ["html", "markdown"],
                        "description": "'html' (the default): content is block markup. 'markdown': content is Markdown, converted to blocks",
                        "default": "html"
                    },
                    "version": {
                        "type": "string",
                        "description": "The version from get_post_blocks (its modified time and a hash of the content), to make sure the post did not change since it was read"
                    }
                },
                "required": ["post_id", "block", "version"]
            }),
            ..Default::default()
        },
        Tool {
            name: "replace_in_posts".to_string(),
            title: Some("Replace text in many posts".to_string()),
            description: "Replace a text in the content of many posts or pages at once, such as an old URL, a product name or an affiliate link. find is plain text, not a regular expression. Only the content (the body) is changed, not titles or excerpts. By default (apply false) it is a dry run that changes nothing: it returns the posts that contain find, the places with the text around them, a plan, and targets. Show the places to the user. Then call it again with the same find, replace, case_sensitive and post_type, apply true, the plan and the targets: only those posts are changed, and a post that was changed after the dry run is skipped. The check is not atomic: a save made by someone else between the check and the replacement's save can still be overwritten. One call changes at most 50 posts. Changes that would break the editor blocks (such as text inside a block's settings) are not made. Each changed post is saved at once, so a published post changes on the site; it can be undone with restore_revision. Needs credentials with edit permission.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "find": {
                        "type": "string",
                        "description": "The text to find (plain text, at most 200 characters)"
                    },
                    "replace": {
                        "type": "string",
                        "description": "The new text. An empty string removes find"
                    },
                    "case_sensitive": {
                        "type": "boolean",
                        "description": "Match upper and lower case exactly (the default: true)",
                        "default": true
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Which posts: 'post' (the default) or 'page'",
                        "default": "post"
                    },
                    "status": {
                        "type": "string",
                        "description": "Dry run only: which posts to search, as in get_posts: 'publish' (the default), 'draft', 'future', 'private', 'any', or several separated by commas"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Dry run only: only posts in any of these category IDs"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Dry run only: only posts with any of these tag IDs"
                    },
                    "author": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Dry run only: only posts by this author user ID"
                    },
                    "after": {
                        "type": "string",
                        "description": "Dry run only: only posts published after this date (e.g. '2026-01-01')"
                    },
                    "before": {
                        "type": "string",
                        "description": "Dry run only: only posts published before this date"
                    },
                    "apply": {
                        "type": "boolean",
                        "description": "false (the default): a dry run that changes nothing. true: replace in targets, with plan",
                        "default": false
                    },
                    "plan": {
                        "type": "string",
                        "description": "With apply true: the plan that the dry run returned"
                    },
                    "targets": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "post_id": {"type": "integer", "minimum": 1},
                                "version": {"type": "string"}
                            },
                            "required": ["post_id", "version"]
                        },
                        "description": "With apply true: the targets that the dry run returned (1 to 50). Remove posts that should not be changed"
                    }
                },
                "required": ["find", "replace"]
            }),
            ..Default::default()
        },
        Tool {
            name: "compare_revisions".to_string(),
            title: Some("Compare two versions".to_string()),
            description: "Show what changed between two versions of a post or page: a revision and the current content, or two revisions. Returns a unified diff of the title, content and excerpt, compared line by line as editable source (HTML with block comments). Fields that did not change are only named. A long diff is cut at 400 lines or 32 KB, and the result says so. Use it to see the differences before restore_revision; the restore itself writes the revision's source as it is then. Get revision IDs from get_revisions; needs credentials with edit permission on the post.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "from_revision_id": {
                        "type": "number",
                        "description": "Revision ID of the older version (the '-' side), from get_revisions"
                    },
                    "to_revision_id": {
                        "type": "number",
                        "description": "Revision ID of the newer version (the '+' side). Omit it to compare with the current content of the post"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    }
                },
                "required": ["post_id", "from_revision_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "restore_revision".to_string(),
            title: Some("Restore a revision".to_string()),
            description: "Restore a post or page to one of its revisions: its title, content and excerpt are replaced with the revision's. Check what will change with compare_revisions first. The status, publish date, slug, categories and tags are not changed, so a published post stays published with the restored content. The restore can usually be undone the same way, because WordPress keeps the previous content as a revision when revisions are enabled; depending on the site's revision settings it may not be kept, so read the current content with get_post first if it must be kept. Returns the post's ID, title and the restored revision.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID"
                    },
                    "revision_id": {
                        "type": "number",
                        "description": "Revision ID to restore, from get_revisions"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Post type of post_id: 'post' (the default), 'page', or an allowed custom post type.",
                        "default": "post"
                    }
                },
                "required": ["post_id", "revision_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "create_comment".to_string(),
            title: Some("Create a comment or reply".to_string()),
            description: "Create a comment, usually a reply to another comment (parent), as the configured WordPress user. WordPress comments have no drafts, so by default the comment is held for moderation and is not shown on the site until approved (update_comment with status 'approve', or in the WordPress admin). Pass status 'approve' to publish it at once. The status is always sent, so the configured user needs the moderate_comments capability (Editor or Administrator role); without it WordPress refuses the comment. WordPress saves a new comment as approved and then sets the requested status within the same request, so plugins that run when a comment is saved may briefly see a held comment as approved. Returns the new comment's ID, post, parent and status.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to comment on. Optional when parent is given (the post of the parent comment is used)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "ID of the comment to reply to"
                    },
                    "content": {
                        "type": "string",
                        "description": "Comment text"
                    },
                    "status": {
                        "type": "string",
                        "enum": ["hold", "approve"],
                        "description": "'hold' (held for moderation, the default) or 'approve' (published at once)",
                        "default": DEFAULT_REPLY_STATUS
                    }
                },
                "required": ["content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_comment".to_string(),
            title: Some("Moderate or edit a comment".to_string()),
            description: "Change a comment's status (approve, hold for moderation, mark as spam, move to trash) or its text. Approving a comment publishes it on the site; marking it as spam or moving it to the trash takes it off the site. Use delete_comment to delete it permanently. Returns the comment's ID, post, parent and new status.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "comment_id": {
                        "type": "number",
                        "description": "Comment ID"
                    },
                    "status": {
                        "type": "string",
                        "enum": COMMENT_SET_STATUSES,
                        "description": "'approve' (published), 'hold' (back to awaiting moderation), 'spam', or 'trash'"
                    },
                    "content": {
                        "type": "string",
                        "description": "New comment text"
                    }
                },
                "required": ["comment_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_comments".to_string(),
            title: Some("Moderate many comments".to_string()),
            description: format!("Change the status of up to {MAX_BULK_COMMENTS} comments at once, for example to sort the comments awaiting moderation (get_comments with status 'hold') into approved, spam and trash. Approving publishes a comment; spam and trash take it off the site. The list is checked before anything is sent; then the comments are changed one by one, and a failure does not stop the rest. Returns each comment's new status; if any failed, the result is an error that lists which were changed, which were not, and which may or may not have changed (check those with get_comments before trying again)."),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "comments": {
                        "type": "array",
                        "maxItems": MAX_BULK_COMMENTS,
                        "description": "The comments to change, each once",
                        "items": {
                            "type": "object",
                            "properties": {
                                "comment_id": {
                                    "type": "number",
                                    "description": "Comment ID"
                                },
                                "status": {
                                    "type": "string",
                                    "enum": COMMENT_SET_STATUSES,
                                    "description": "'approve' (published), 'hold' (awaiting moderation), 'spam', or 'trash'"
                                }
                            },
                            "required": ["comment_id", "status"]
                        }
                    }
                },
                "required": ["comments"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_comment".to_string(),
            title: Some("Delete a comment".to_string()),
            description: "Delete a comment. By default it is moved to the trash, where it can be restored in the WordPress admin; with force: true it is deleted permanently and cannot be restored. To only hide a comment, use update_comment with status 'hold' or 'spam' instead. Returns the comment ID and whether it was trashed or deleted.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "comment_id": {
                        "type": "number",
                        "description": "Comment ID"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Delete permanently instead of moving to the trash"
                    }
                },
                "required": ["comment_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "upload_media".to_string(),
            title: Some("Upload a media file".to_string()),
            description: format!(
                "Upload an image, PDF, video or audio file to the WordPress media library. Pass either file_path (a file on the machine where mcp-rs runs, when allowed by upload_allowed_dirs; preferred) or file_data (base64, with filename and mime_type; only for small files, as it is slow). The filename extension and the file's content must match mime_type. Size is capped at {} MiB; with file_data, the transport's message size limit (including base64 overhead) usually applies first. A JPEG, PNG or WebP image can be made smaller before it is sent: max_width and max_height shrink it (never enlarge), convert_to 'webp' converts it to WebP, and quality sets the quality (default 80). A photo from a phone or camera is often several MB and over 4000px: shrinking it to about 1200-2000px makes the site faster. A rewritten image keeps its colors and is turned upright, but its EXIF data (such as the location) is removed. Returns the new media ID and URL, and the size before and after when the image was rewritten; use the ID with set_featured_image or featured_media_id.",
                MAX_UPLOAD_SIZE_BYTES / (1024 * 1024)
            ),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_data": {
                        "type": "string",
                        "description": "Base64 encoded file data. Requires filename and mime_type. Only for small files: the AI client writes out every character, so it is slow, and large files (such as videos) cannot be sent this way. Use file_path instead when it is enabled (copy the file into one of the allowed folders first)"
                    },
                    "file_path": {
                        "type": "string",
                        "description": "Absolute path of a file to upload, read by the mcp-rs server. Only files inside the folders listed in the server's upload_allowed_dirs setting can be read (disabled by default). filename and mime_type default to the file's name and extension"
                    },
                    "filename": {
                        "type": "string",
                        "description": "Original filename; its extension must match mime_type (e.g., 'photo.jpg' for image/jpeg). Required with file_data"
                    },
                    "mime_type": {
                        "type": "string",
                        "description": format!(
                            "MIME type of the file. Required with file_data. Allowed: {}",
                            allowed_upload_mime_list()
                        )
                    },
                    "max_width": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Shrink a JPEG, PNG or WebP image so that it is at most this many pixels wide, keeping its proportions (optional). A smaller image is not enlarged"
                    },
                    "max_height": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Shrink a JPEG, PNG or WebP image so that it is at most this many pixels high, keeping its proportions (optional)"
                    },
                    "convert_to": {
                        "type": "string",
                        "enum": ["webp"],
                        "description": "Convert a JPEG, PNG or WebP image to lossy WebP before sending it (optional). The filename extension and mime_type change to match"
                    },
                    "quality": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Quality of a rewritten JPEG or WebP image, 1-100 (optional, default 80). Passing it rewrites a JPEG or WebP image even when it is not shrunk. PNG is lossless, so quality does not apply to it and does not by itself rewrite a PNG"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_media".to_string(),
            title: Some("List media files".to_string()),
            description: "List the files in the WordPress media library (at most 10,000): ID, title, MIME type, URL, alt text and date, with the total number of files. With missing_alt, list only the images without alt text, to fix them with update_media. Use get_media_item for one file, update_media to change its title, alt text or caption, and the ID as featured_media_id or with set_featured_image.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "missing_alt": {
                        "type": "boolean",
                        "description": "List only the images whose alt text is empty (optional, default false). Alt text describes the image for screen readers and search engines",
                        "default": false
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_media_item".to_string(),
            title: Some("Read a media file's details".to_string()),
            description: "Read one file of the WordPress media library by ID: its title, alt text and URL. Use get_media to find the ID, and update_media to change the title, alt text, caption or description.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "media_id": {
                        "type": "number",
                        "description": "Media ID to retrieve"
                    }
                },
                "required": ["media_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_media".to_string(),
            title: Some("Edit media details".to_string()),
            description: "Change the details of a file in the WordPress media library: title, alt text, caption and description, or attach it to a post. Only the fields given are changed; the file itself is not replaced (upload a new file with upload_media for that). Returns the media ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "media_id": {
                        "type": "number",
                        "description": "Media ID to update"
                    },
                    "title": {
                        "type": "string",
                        "description": "Media title"
                    },
                    "alt_text": {
                        "type": "string",
                        "description": "Alternative text for accessibility"
                    },
                    "caption": {
                        "type": "string",
                        "description": "Media caption"
                    },
                    "description": {
                        "type": "string",
                        "description": "Media description"
                    },
                    "post": {
                        "type": "number",
                        "description": "ID of the post or page to attach the file to (shown as 'Uploaded to' in the media library). It does not insert the file into the content"
                    }
                },
                "required": ["media_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_media".to_string(),
            title: Some("Delete a media file".to_string()),
            description: "Delete a file from the WordPress media library, together with its resized copies. WordPress has no trash for media by default, so force: true is usually required, and the file is then deleted permanently and cannot be restored. Posts that show the file (in their content or as a featured image) will show a broken image. Returns the media ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "media_id": {
                        "type": "number",
                        "description": "Media ID to delete"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Permanently delete (bypass trash). Usually required for media, since WordPress does not support trashing media by default"
                    }
                },
                "required": ["media_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "set_featured_image".to_string(),
            title: Some("Set a post's featured image".to_string()),
            description: "Set or replace the featured image (thumbnail) of an existing post, using a media ID from upload_media or get_media, for example right after uploading it. Only the featured image is changed; to change it together with other fields, use update_post with featured_media_id. Returns the post ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post ID to update"
                    },
                    "media_id": {
                        "type": "number",
                        "description": "Media ID for featured image"
                    }
                },
                "required": ["post_id", "media_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_post".to_string(),
            title: Some("Edit a post or page".to_string()),
            description: "Change an existing post, page or custom post type item: title, content, excerpt, status, publish date, slug, categories, tags, terms of custom taxonomies or featured image. Only the fields given are changed. Setting status 'publish' publishes it on the site, and status 'future' with a future date schedules it. When revisions are enabled, WordPress keeps the previous content as a revision (get_revisions, restore_revision). Returns the ID, title, status, date and slug.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "terms": {
                        "type": "object",
                        "description": "Terms of taxonomies, such as a custom post type's own categories: {\"<taxonomy rest_base>\": [term IDs]}, e.g. {\"product_cat\": [12, 15]}. Each listed taxonomy's terms are replaced with the given ones. See get_taxonomies and get_terms",
                        "additionalProperties": {"type": "array", "items": {"type": "integer", "minimum": 1}}
                    },
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to update"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Content type being updated. Defaults to 'post'.",
                        "default": "post"
                    },
                    "title": {
                        "type": "string",
                        "description": "New post title (optional)"
                    },
                    "content": {
                        "type": "string",
                        "description": "New post content, replacing the whole body (optional). To change one block of a long post, use update_post_block instead"
                    },
                    "content_format": {
                        "type": "string",
                        "enum": ["html", "markdown"],
                        "description": "'html' (the default): content is sent as it is. 'markdown': content is Markdown, converted to editor blocks (paragraphs, headings, lists, quotes, code, images, tables, separators; raw HTML becomes an HTML block). An image in a paragraph of its own whose file is in this site's media library gets its media ID",
                        "default": "html"
                    },
                    "excerpt": {
                        "type": "string",
                        "description": "New excerpt (optional): a short summary shown in post lists and often used as the meta description. \"\" lets WordPress make one from the content again. get_post shows the current excerpt. Custom post types without excerpt support do not keep it: the result then says so"
                    },
                    "status": {
                        "type": "string",
                        "description": "Post status (optional): 'publish', 'draft', 'pending', 'private', or 'future' (scheduled; needs 'date' unless the post is already scheduled)"
                    },
                    "date": {
                        "type": "string",
                        "description": "Publication date (optional, ISO8601 in the site's time zone, e.g. '2030-01-01T10:00:00'). With status 'future' and a future date, the post is scheduled. get_post shows the current date"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Category IDs from get_terms with taxonomy 'category' (optional). Replaces all of the post's current categories, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs from get_terms with taxonomy 'post_tag' (optional). Replaces all of the post's current tags, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
                    },
                    "featured_media_id": {
                        "type": "number",
                        "description": "Featured image media ID (optional)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "New URL slug (optional, e.g. an ASCII slug for a post with a Japanese title). WordPress does not update the slug when the title changes. Changing the slug of a published post changes its URL"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_post".to_string(),
            title: Some("Delete a post or page".to_string()),
            description: "Delete a post, page or custom post type item. By default it is moved to the trash, where it can be restored in the WordPress admin; with force: true it is deleted permanently, with its revisions, and cannot be restored. To only take it off the site, use update_post with status 'draft' or 'private' instead. Returns the ID and whether it was trashed or deleted.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "post_id": {
                        "type": "number",
                        "description": "Post or page ID to delete"
                    },
                    "post_type": {
                        "type": "string",
                        "enum": ["post", "page"],
                        "description": "Content type being deleted. Defaults to 'post'.",
                        "default": "post"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Delete permanently instead of moving to the trash (optional, default false). It cannot be undone"
                    }
                },
                "required": ["post_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_settings".to_string(),
            title: Some("Read site settings".to_string()),
            description: "Read the main WordPress site settings: site title, tagline, what the front page shows, posts per page and language (time zone and the default category are not shown). Needs administrator credentials. Use update_settings to change them, or set_front_page for the front page.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "update_settings".to_string(),
            title: Some("Change site settings".to_string()),
            description: "Change WordPress site settings: site title, tagline, time zone, language, posts per page, default category, and the front page. Only the fields given are changed, and the changes apply to the live site at once. Needs administrator credentials. Read the current values with get_settings first. Returns the site title, tagline and what the front page shows.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Site title"
                    },
                    "description": {
                        "type": "string",
                        "description": "Site tagline/description"
                    },
                    "timezone": {
                        "type": "string",
                        "description": "Site timezone (e.g., 'Asia/Tokyo')"
                    },
                    "show_on_front": {
                        "type": "string",
                        "description": "What to show on front page",
                        "enum": ["posts", "page"]
                    },
                    "page_on_front": {
                        "type": "number",
                        "description": "Static front page ID (when show_on_front is 'page')"
                    },
                    "page_for_posts": {
                        "type": "number",
                        "description": "Posts page ID (when show_on_front is 'page')"
                    },
                    "posts_per_page": {
                        "type": "number",
                        "description": "Number of posts per page"
                    },
                    "default_category": {
                        "type": "number",
                        "description": "Default category for new posts"
                    },
                    "language": {
                        "type": "string",
                        "description": "Site language code (e.g., 'ja', 'en_US')"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "set_front_page".to_string(),
            title: Some("Choose what the front page shows".to_string()),
            description: "Choose what the site's front page shows: a static page (page_id, from get_posts with post_type 'page'), or the latest posts (show 'posts', optionally with the page that lists the posts). This changes the live site at once. Needs administrator credentials. Returns what the front page now shows.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "show": {
                        "type": "string",
                        "enum": ["page", "posts"],
                        "description": "'page' (a static page, the default when page_id is given) or 'posts' (the latest posts)"
                    },
                    "page_id": {
                        "type": "number",
                        "description": "ID of the page to show as the front page (with show 'page')"
                    },
                    "posts_page_id": {
                        "type": "number",
                        "description": "ID of a page on which to list the posts, when the front page itself is not that list (optional, with show 'posts'). 0 removes the posts page"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
    ]
}
