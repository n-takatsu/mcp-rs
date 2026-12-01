//! ツールの定義の一覧（list_toolsが返す）

use super::*;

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
            description: "List WordPress posts (or the posts of an allowed custom post type), published ones by default. Use search, categories, tags, author, after and before to narrow them, and get_post to read one post's full content. Any argument other than status (search, a filter, sorting, per_page or page) makes it return one page and the total. With none of them, or with status alone, it returns all posts, but at most 10,000, without the total; on larger sites pass page and per_page and read page after page. The full list is read 100 items at a time, not as one snapshot: if items are added, removed or re-dated while it is read, mcp-rs reads it again when the total changes or an item appears twice, but an item can still be missed in rare cases. Each post has its ID, title, status, date, link, slug and excerpt.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "description": "Which posts to list (optional): 'publish' (default), 'future' (scheduled), 'draft', 'pending', 'private', or 'any'. Several can be given with commas, e.g. 'future,draft'. Other than 'publish', the credentials must be allowed to edit posts"
                    },
                    "search": {
                        "type": "string",
                        "description": "Keyword to search for in the title and content (optional)"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Only posts in any of these category IDs (optional; get_categories lists them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Only posts with any of these tag IDs (optional; get_tags lists them)"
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
                    "orderby": {
                        "type": "string",
                        "enum": ["date", "modified", "title", "id", "slug", "author", "relevance"],
                        "description": "Sort field (optional, default 'date'). 'relevance' needs search"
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
            name: "get_pages".to_string(),
            title: Some("List pages".to_string()),
            description: "List WordPress pages (static pages such as About or Contact, not blog posts), published ones by default. Use get_posts for posts and get_post with post_type 'page' to read one page's full content. Any argument other than status (search, a filter, sorting, per_page or page) makes it return one page and the total. With none of them, or with status alone, it returns all pages, but at most 10,000, without the total; on larger sites pass page and per_page and read page after page. The full list is read 100 items at a time, not as one snapshot: if items are added, removed or re-dated while it is read, mcp-rs reads it again when the total changes or an item appears twice, but an item can still be missed in rare cases. Each page has its ID, title, status, date, link, slug and excerpt.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "description": "Which pages to list (optional): 'publish' (default), 'future', 'draft', 'pending', 'private', or 'any', separated by commas. Other than 'publish', the credentials must be allowed to edit pages"
                    },
                    "search": {
                        "type": "string",
                        "description": "Keyword to search for in the title and content (optional)"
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
                    "orderby": {
                        "type": "string",
                        "enum": ["date", "modified", "title", "id", "slug", "author", "relevance", "menu_order"],
                        "description": "Sort field (optional, default 'date'). 'relevance' needs search"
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
            name: "get_all_content".to_string(),
            title: Some("List all posts and pages".to_string()),
            description: "List the published WordPress posts and the published pages in one call (at most 10,000 of each), for an overview of the whole site. Returns each item's ID, title, status, date, link, slug and excerpt, posts and pages separately. On large sites prefer get_posts or get_pages with search, filters or per_page, which return one page at a time. The full list is read 100 items at a time, not as one snapshot: if items are added, removed or re-dated while it is read, mcp-rs reads it again when the total changes or an item appears twice, but an item can still be missed in rare cases.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_post".to_string(),
            title: Some("Read a post or page".to_string()),
            description: "Read one WordPress post, page, or custom post type item by ID, with its full content. Returns the ID, title, status, date, slug, categories, tags, featured image and content. By default the content is the editable source (with Gutenberg block markup), which can be passed back to update_post unchanged. If the credentials cannot edit the item, the content is rendered HTML instead and is labeled so; do not write that back with update_post, because it would replace the blocks. Use get_posts or get_pages to find the ID.".to_string(),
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
            name: "create_post".to_string(),
            title: Some("Create a post".to_string()),
            description: "Create a WordPress post with a title and content only. It is a draft unless status says otherwise, so nothing is published by accident. Use create_post_with_categories_tags to also set categories, tags or a featured image, and create_advanced_post for pages, custom post types, scheduling, custom taxonomies or SEO fields. Returns the new post's ID, status and slug.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "The post title"
                    },
                    "content": {
                        "type": "string",
                        "description": "Body of the post as HTML or Gutenberg block markup (the format get_post returns)"
                    },
                    "status": {
                        "type": "string",
                        "description": "Post status: 'draft' (the default, to avoid accidental publication), 'publish', 'pending', 'private', or a custom status registered on the site (for example by a plugin). 'future' is not available because this tool has no date parameter.",
                        "default": "draft"
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    }
                },
                "required": ["title", "content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "create_advanced_post".to_string(),
            title: Some("Create a post or page with all options".to_string()),
            description: "Create a WordPress post, page, or custom post type item with every option: categories, tags, terms of custom taxonomies, featured image, SEO meta fields, slug, excerpt, and a publish date for scheduling (status 'future'). It is a draft unless status says otherwise. Use it to schedule a post or to create a page; create_post is enough for a plain draft post. Returns the new item's ID, status and slug.".to_string(),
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
                        "description": "Body as HTML or Gutenberg block markup (the format get_post returns)"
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
                        "description": "Category IDs (optional). A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs (optional). A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
                    },
                    "featured_media_id": {
                        "type": "number",
                        "description": "Featured image media ID"
                    },
                    "meta": {
                        "type": "object",
                        "description": "Meta fields for SEO (e.g., _yoast_wpseo_metadesc, _yoast_wpseo_meta-robots-noindex, _yoast_wpseo_meta-robots-nofollow)",
                        "additionalProperties": {"type": "string"}
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    },
                    "excerpt": {
                        "type": "string",
                        "description": "A short summary of the post (optional), shown in post lists and often used as the meta description. If omitted, WordPress makes one from the content. Custom post types without excerpt support do not keep it: the result then says that the excerpt was not saved (posts and pages keep it)"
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
            description: "List the site's taxonomies (categories, tags, and custom ones such as product categories) with the post types they belong to and the rest_base to use as the key in the terms argument of create_advanced_post and update_post. Use get_terms next to get the term IDs of one taxonomy.".to_string(),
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
            description: "List the terms of one taxonomy (for example the product categories of a shop): ID, name, slug, parent and number of posts. Use the IDs in the terms argument of create_advanced_post and update_post. For the built-in categories and tags, get_categories and get_tags return the same with descriptions.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "taxonomy": {
                        "type": "string",
                        "description": "Taxonomy name or rest_base, from get_taxonomies. If it is the name of one taxonomy and the rest_base of another, the one with that rest_base is read"
                    }
                },
                "required": ["taxonomy"]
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
            description: "Read one revision (an earlier saved version) of a post or page: its title, excerpt and full content, as editable source by default. Use it to compare an old version with the current one (get_post) before restore_revision. Get the revision ID from get_revisions.".to_string(),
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
            name: "restore_revision".to_string(),
            title: Some("Restore a revision".to_string()),
            description: "Restore a post or page to one of its revisions: its title, content and excerpt are replaced with the revision's. The status, publish date, slug, categories and tags are not changed, so a published post stays published with the restored content. The restore can usually be undone the same way, because WordPress keeps the previous content as a revision when revisions are enabled; depending on the site's revision settings it may not be kept, so read the current content with get_post first if it must be kept. Returns the post's ID, title and the restored revision.".to_string(),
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
                "Upload an image, PDF, video or audio file to the WordPress media library. Pass either file_path (a file on the machine where mcp-rs runs, when allowed by upload_allowed_dirs; preferred) or file_data (base64, with filename and mime_type; only for small files, as it is slow). The filename extension and the file's content must match mime_type. Size is capped at {} MiB; with file_data, the transport's message size limit (including base64 overhead) usually applies first. Returns the new media ID and URL; use the ID with set_featured_image or featured_media_id.",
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
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "get_media".to_string(),
            title: Some("List media files".to_string()),
            description: "List the files in the WordPress media library (at most 10,000): ID, title, MIME type, URL, alt text and date, with the total number of files. Use get_media_item for one file, update_media to change its title, alt text or caption, and the ID as featured_media_id or with set_featured_image.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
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
            name: "create_post_with_featured_image".to_string(),
            title: Some("Create a post with a featured image".to_string()),
            description: "Create a WordPress post with a title, content and a featured image (the media ID from upload_media or get_media). It is a draft unless status says otherwise. To add a featured image to an existing post, use set_featured_image instead. Returns the new post's ID, status and slug.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "The post title"
                    },
                    "content": {
                        "type": "string",
                        "description": "Body of the post as HTML or Gutenberg block markup (the format get_post returns)"
                    },
                    "featured_media_id": {
                        "type": "number",
                        "description": "Media ID for featured image"
                    },
                    "status": {
                        "type": "string",
                        "description": "Post status: 'draft' (the default, so nothing is published unintentionally), 'publish', 'pending', 'private', or a custom status registered on the site (for example by a plugin). 'future' is not available because this tool has no date parameter.",
                        "default": "draft"
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    }
                },
                "required": ["title", "content", "featured_media_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "set_featured_image".to_string(),
            title: Some("Set a post's featured image".to_string()),
            description: "Set or replace the featured image (thumbnail) of an existing post, using a media ID from upload_media or get_media. Only the featured image is changed. Returns the post ID.".to_string(),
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
            name: "get_categories".to_string(),
            title: Some("List categories".to_string()),
            description: "List the post categories of the site (at most 10,000): ID, name, slug, description, parent and number of posts. Use the IDs in the categories argument of the post tools and get_posts. For other taxonomies, use get_taxonomies and get_terms.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "create_category".to_string(),
            title: Some("Create a category".to_string()),
            description: "Create a post category, optionally under a parent category. Fails if a category with the same name already exists under the same parent: check get_categories first. Returns the new category's ID, to use in the categories argument of the post tools.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Category name"
                    },
                    "description": {
                        "type": "string",
                        "description": "Category description (optional)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "Parent category ID (optional)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "Custom slug (optional, e.g. an ASCII slug for non-ASCII names)"
                    }
                },
                "required": ["name"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_category".to_string(),
            title: Some("Edit a category".to_string()),
            description: "Change a category's name, description, parent or slug. Only the fields given are changed, and WordPress does not change the slug when the name changes. Posts in the category stay in it. Returns the category ID and name.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "category_id": {
                        "type": "number",
                        "description": "Category ID to update"
                    },
                    "name": {
                        "type": "string",
                        "description": "New category name (optional)"
                    },
                    "description": {
                        "type": "string",
                        "description": "New category description (optional)"
                    },
                    "parent": {
                        "type": "number",
                        "description": "New parent category ID (optional; use 0 to clear)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "New slug (optional; WordPress does not auto-update the slug when the name changes)"
                    }
                },
                "required": ["category_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_category".to_string(),
            title: Some("Delete a category".to_string()),
            description: "Delete a category permanently. WordPress has no trash for categories, so force must be true. Posts that were only in this category are moved to the default category. The default category itself cannot be deleted. Returns the category ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "category_id": {
                        "type": "number",
                        "description": "Category ID to delete"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Must be true: WordPress has no trash for categories, so they can only be deleted permanently"
                    }
                },
                "required": ["category_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_tags".to_string(),
            title: Some("List tags".to_string()),
            description: "List the post tags of the site (at most 10,000): ID, name, slug, description and number of posts. Use the IDs in the tags argument of the post tools and get_posts.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {},
                "required": []
            }),
            ..Default::default()
        },
        Tool {
            name: "create_tag".to_string(),
            title: Some("Create a tag".to_string()),
            description: "Create a post tag. Fails if a tag with the same name already exists: check get_tags first. Returns the new tag's ID, to use in the tags argument of the post tools.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Tag name"
                    },
                    "description": {
                        "type": "string",
                        "description": "Tag description (optional)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "Custom slug (optional, e.g. an ASCII slug for non-ASCII names)"
                    }
                },
                "required": ["name"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_tag".to_string(),
            title: Some("Edit a tag".to_string()),
            description: "Change a tag's name, description or slug. Only the fields given are changed, and WordPress does not change the slug when the name changes. Posts with the tag keep it. Returns the tag ID and name.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "tag_id": {
                        "type": "number",
                        "description": "Tag ID to update"
                    },
                    "name": {
                        "type": "string",
                        "description": "New tag name (optional)"
                    },
                    "description": {
                        "type": "string",
                        "description": "New tag description (optional)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "New slug (optional; WordPress does not auto-update the slug when the name changes)"
                    }
                },
                "required": ["tag_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "delete_tag".to_string(),
            title: Some("Delete a tag".to_string()),
            description: "Delete a tag permanently. WordPress has no trash for tags, so force must be true. The tag is removed from every post that has it; the posts themselves are not changed otherwise. Returns the tag ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "tag_id": {
                        "type": "number",
                        "description": "Tag ID to delete"
                    },
                    "force": {
                        "type": "boolean",
                        "description": "Must be true: WordPress has no trash for tags, so they can only be deleted permanently"
                    }
                },
                "required": ["tag_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "create_post_with_categories_tags".to_string(),
            title: Some("Create a post with categories and tags".to_string()),
            description: "Create a WordPress post with categories, tags and optionally a featured image, by their IDs (from get_categories, get_tags and upload_media). It is a draft unless status says otherwise. Use create_advanced_post to schedule it or for pages and custom post types. Returns the new post's ID, status, slug, categories and tags.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "The post title"
                    },
                    "content": {
                        "type": "string",
                        "description": "Body of the post as HTML or Gutenberg block markup (the format get_post returns)"
                    },
                    "status": {
                        "type": "string",
                        "description": "Post status: 'draft' (the default, to avoid accidental publication), 'publish', 'pending', 'private', or a custom status registered on the site (for example by a plugin). 'future' is not available because this tool has no date parameter.",
                        "default": "draft"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Category IDs from get_categories (optional). Without it, WordPress uses the default category"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs from get_tags (optional)"
                    },
                    "featured_media_id": {
                        "type": "number",
                        "description": "Featured image media ID (optional)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    }
                },
                "required": ["title", "content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "update_post_categories_tags".to_string(),
            title: Some("Change a post's categories and tags".to_string()),
            description: "Replace the categories and/or tags of an existing post. Each list given replaces the post's current list, so include the IDs to keep; a list not given is not changed. Nothing else of the post is changed. Use update_post to change other fields at the same time. Returns the post ID with its new categories and tags.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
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
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Category IDs from get_categories (optional). Replaces all of the post's current categories, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs from get_tags (optional). Replaces all of the post's current tags, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
                    }
                },
                "required": ["post_id"]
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
                        "description": "New post content (optional)"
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
                        "description": "Category IDs from get_categories (optional). Replaces all of the post's current categories, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs from get_tags (optional). Replaces all of the post's current tags, so include the ones to keep; [] removes them all. A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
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
            name: "create_post_with_embeds".to_string(),
            title: Some("Create a post with embedded videos".to_string()),
            description: "Create a WordPress post or page whose content is followed by embedded media: each YouTube video URL (a watch, youtu.be, embed, Shorts or live URL) becomes a video player, and each X/Twitter, Instagram post, Facebook or TikTok URL is added on its own line, for WordPress to show as an embed. WordPress itself does not embed Instagram or Facebook (since 5.5.2), so those stay plain links unless the site has a plugin for them; the result shows only that a URL was added, not how WordPress shows it. Other URLs are left out, and the result lists them. It is a draft unless status says otherwise. To embed in the middle of the content, write the URLs or embed blocks into content and use create_post instead. Returns the new post's ID, title, status and slug.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Post title"
                    },
                    "content": {
                        "type": "string",
                        "description": "Base post content (embeds will be added)"
                    },
                    "youtube_urls": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "YouTube video URLs: youtube.com/watch?v=..., youtu.be/..., youtube.com/embed/..., youtube.com/shorts/..., youtube.com/live/... or youtube-nocookie.com/embed/.... Other forms are left out and listed in the result"
                    },
                    "social_urls": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Social media URLs to embed: X/Twitter, Instagram posts (instagram.com/p/...), Facebook or TikTok. Instagram and Facebook stay plain links unless the site has a plugin that embeds them. Other URLs are left out and listed in the result"
                    },
                    "post_type": {
                        "type": "string",
                        "description": "Post type (post or page)",
                        "enum": ["post", "page"]
                    },
                    "status": {
                        "type": "string",
                        "description": "Post status: 'draft' (the default, so nothing is published unintentionally), 'publish', 'pending', 'private', or a custom status registered on the site (for example by a plugin). 'future' is not available because this tool has no date parameter.",
                        "default": "draft"
                    },
                    "categories": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Category IDs (optional). A non-empty list is refused for a post type without categories on the site (pages, unless a plugin adds them)"
                    },
                    "tags": {
                        "type": "array",
                        "items": {"type": "integer", "minimum": 1},
                        "description": "Tag IDs (optional). A non-empty list is refused for a post type without tags on the site (pages, unless a plugin adds them)"
                    },
                    "slug": {
                        "type": "string",
                        "description": "URL slug (optional). If omitted, WordPress generates one from the title (a Japanese title gives a Japanese slug). Use it to set an ASCII slug, e.g. 'my-first-post'. WordPress may change it (for example, appending '-2' if the slug is already used); the result shows the actual slug"
                    }
                },
                "required": ["title", "content"]
            }),
            ..Default::default()
        },
        Tool {
            name: "get_settings".to_string(),
            title: Some("Read site settings".to_string()),
            description: "Read the main WordPress site settings: site title, tagline, what the front page shows, posts per page and language (time zone and the default category are not shown). Needs administrator credentials. Use update_settings to change them, or set_front_page and set_front_page_to_posts for the front page.".to_string(),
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
            title: Some("Show a page as the front page".to_string()),
            description: "Make a static page (from get_pages) the site's front page, instead of the latest posts. This changes the live site at once. Use set_front_page_to_posts to go back to showing the latest posts. Needs administrator credentials. Returns the page ID.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "page_id": {
                        "type": "number",
                        "description": "Page ID to set as front page"
                    }
                },
                "required": ["page_id"]
            }),
            ..Default::default()
        },
        Tool {
            name: "set_front_page_to_posts".to_string(),
            title: Some("Show latest posts on the front page".to_string()),
            description: "Make the site's front page show the latest posts, instead of a static page. Optionally give the page that lists the posts. This changes the live site at once. Use set_front_page to show a static page instead. Needs administrator credentials.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "posts_page_id": {
                        "type": "number",
                        "description": "ID of a page (from get_pages) on which to list the posts, when the front page itself is not that list (optional)"
                    }
                },
                "required": []
            }),
            ..Default::default()
        },
    ]
}
