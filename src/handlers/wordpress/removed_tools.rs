//! なくしたツールの名前。呼ばれたときのエラーと`mcp-rs check`で、代わりの
//! ツールを知らせるためだけに残す（読み替えては動かさない）

use super::*;

/// なくしたツールの名前・代わりのツール・使い方の違い
type RemovedTool = (&'static str, &'static str, &'static str);

/// v0.33.0で一覧から外し、v0.34.0でなくしたツール（#795・#876・#914）
const REMOVED_IN_V0_34: &[RemovedTool] = &[
    ("create_advanced_post", "create_post", ""),
    ("create_post_with_categories_tags", "create_post", ""),
    (
        "create_post_with_featured_image",
        "create_post",
        "featured_media_id",
    ),
    (
        "create_post_with_embeds",
        "create_post",
        "youtube_urls and social_urls",
    ),
    ("update_post_categories_tags", "update_post", ""),
    ("get_categories", "get_terms", "taxonomy 'category'"),
    ("get_tags", "get_terms", "taxonomy 'post_tag'"),
    ("create_category", "create_term", "taxonomy 'category'"),
    ("create_tag", "create_term", "taxonomy 'post_tag'"),
    (
        "update_category",
        "update_term",
        "taxonomy 'category' and term_id in place of category_id",
    ),
    (
        "update_tag",
        "update_term",
        "taxonomy 'post_tag' and term_id in place of tag_id",
    ),
    (
        "delete_category",
        "delete_item",
        "type 'term', taxonomy 'category' and id in place of category_id",
    ),
    (
        "delete_tag",
        "delete_item",
        "type 'term', taxonomy 'post_tag' and id in place of tag_id",
    ),
    ("get_pages", "get_posts", "post_type 'page'"),
    ("get_all_content", "get_posts", "post_type 'all'"),
    (
        "set_front_page_to_posts",
        "update_settings",
        "show_on_front 'posts' and page_for_posts in place of posts_page_id",
    ),
];

/// v0.34.0で一覧から外し、v0.35.0でなくしたツール（#926・#951）
const REMOVED_IN_V0_35: &[RemovedTool] = &[
    ("wordpress_health_check", "check_site", "check 'connection'"),
    ("get_site_health", "check_site", "check 'site_health'"),
    ("get_plugins", "get_site_info", "type 'plugins'"),
    ("get_themes", "get_site_info", "type 'themes'"),
    ("get_users", "get_site_info", "type 'users'"),
    ("get_post_types", "get_site_info", "type 'post_types'"),
    ("get_taxonomies", "get_site_info", "type 'taxonomies'"),
    ("get_post_markdown", "get_post", "format 'markdown'"),
    ("get_post_blocks", "get_post", "format 'blocks'"),
    ("check_social_preview", "check_post", "check 'social_preview'"),
    ("check_post_structure", "check_post", "check 'structure'"),
    ("get_revision", "get_revisions", "revision_id"),
    ("compare_revisions", "get_revisions", "from_revision_id (and to_revision_id)"),
    ("get_media_item", "get_media", "media_id"),
    ("get_unused_media", "get_media", "unused true"),
    ("get_menu_items", "get_menus", "menu_id"),
    ("delete_post", "delete_item", "type 'post' and id in place of post_id"),
    ("delete_comment", "delete_item", "type 'comment' and id in place of comment_id"),
    ("delete_media", "delete_item", "type 'media' and id in place of media_id"),
    ("delete_term", "delete_item", "type 'term' and id in place of term_id"),
    ("delete_menu_item", "delete_item", "type 'menu_item' and id in place of item_id"),
    ("set_featured_image", "update_post", "featured_media_id in place of media_id"),
    ("update_comment", "update_comments", "comments: [{comment_id, status, content}]"),
    ("set_front_page", "update_settings", "show_on_front in place of show, page_on_front in place of page_id and page_for_posts in place of posts_page_id"),
];

/// なくした版と、なくしたツール
fn removed_tools() -> impl Iterator<Item = (&'static str, &'static RemovedTool)> {
    let of = |version: &'static str, tools: &'static [RemovedTool]| {
        tools.iter().map(move |tool| (version, tool))
    };
    of("v0.34.0", REMOVED_IN_V0_34).chain(of("v0.35.0", REMOVED_IN_V0_35))
}

/// なくしたツールの名前なら、代わりのツールの名前
pub(super) fn replacement_of(name: &str) -> Option<&'static str> {
    removed_tools()
        .find(|(_, (old, _, _))| *old == name)
        .map(|(_, (_, current, _))| *current)
}

/// なくしたツールの名前なら、代わりのツールの使い方（#914）
pub(super) fn removed_tool_usage(name: &str) -> Option<String> {
    removed_tools()
        .find(|(_, (old, _, _))| *old == name)
        .map(|(version, (_, current, with))| {
            let with = if with.is_empty() {
                String::new()
            } else {
                format!(", with {with}")
            };
            format!("It was removed in mcp-rs {version}. Use {current} instead{with}")
        })
}

/// APIキー・トークンの`tools`に残った、なくしたツールを指す項目
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RemovedItem {
    /// `tools`に書いた項目
    pub(crate) item: String,
    /// なくした版
    pub(crate) versions: Vec<&'static str>,
    /// 代わりのツール
    pub(crate) currents: Vec<&'static str>,
}

/// APIキー・トークンの`tools`の項目のうち、なくしたツールを指すもの。`*`の
/// ある項目は、代わりのツールをその`tools`のどの項目も許さず、その項目が
/// 今のどのツールにも合わないときだけ返す（`get_*`等は直さなくてよい）
pub(crate) fn removed_tools_in(items: &[String]) -> Vec<RemovedItem> {
    use crate::mcp::{glob_match, READ_ONLY_PRESET};
    let tools = tool_definitions();
    let allowed = |current: &str| {
        items.iter().map(|item| item.trim()).any(|item| {
            (item == READ_ONLY_PRESET && !is_mutating_tool(current)) || glob_match(item, current)
        })
    };
    items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.contains('*') || !tools.iter().any(|t| glob_match(item, &t.name)))
        .filter_map(|item| {
            let (mut versions, mut currents): (Vec<_>, Vec<_>) = removed_tools()
                .filter(|(_, (old, current, _))| {
                    *old == item
                        || (item.contains('*') && glob_match(item, old) && !allowed(current))
                })
                .map(|(version, (_, current, _))| (version, *current))
                .unzip();
            versions.dedup();
            currents.sort_unstable();
            currents.dedup();
            (!currents.is_empty()).then(|| RemovedItem {
                item: item.to_string(),
                versions,
                currents,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// なくしたツール（#914・#951）は、一覧に無く、呼ばれたら`ToolNotFound`で断る
    /// （WordPressに何も送らない）。代わりのツールは一覧にある
    #[tokio::test]
    async fn test_removed_tools_are_refused() {
        let (base, captured) = spawn_body_capturing_server("{}".to_string()).await;
        let handler = handler_for_local_server(base.clone());
        let tools = handler.list_tools().await.unwrap();
        assert_eq!(removed_tools().count(), 40);
        for (_, (old, current, _)) in removed_tools() {
            assert!(tools.iter().all(|t| t.name != *old), "{old}");
            assert!(tools.iter().any(|t| t.name == *current), "{current}");
            // 段階（読むだけ・変える）の違うツールは案内しない
            assert_eq!(is_mutating_tool(old), is_mutating_tool(current), "{old}");
            // 1つのハンドラーで続けて呼ぶと、レート制限にかかる
            let result = call_tool_with(
                &handler_for_local_server(base.clone()),
                old,
                serde_json::json!({"title": "t", "content": "c", "name": "n", "post_id": 7, "comment_id": 1, "media_id": 2, "page_id": 9}),
            )
            .await;
            assert!(
                matches!(result, Err(McpError::ToolNotFound(ref name)) if name == old),
                "{old}: {result:?}"
            );
        }
        assert!(captured.lock().await.is_empty());
        assert_eq!(
            handler.removed_tool("update_tag").unwrap(),
            "It was removed in mcp-rs v0.34.0. Use update_term instead, with taxonomy 'post_tag' and term_id in place of tag_id"
        );
        assert_eq!(
            handler.removed_tool("create_advanced_post").unwrap(),
            "It was removed in mcp-rs v0.34.0. Use create_post instead"
        );
        assert_eq!(
            handler.removed_tool("delete_post").unwrap(),
            "It was removed in mcp-rs v0.35.0. Use delete_item instead, with type 'post' and id in place of post_id"
        );
        assert!(handler.removed_tool("create_post").is_none());
        assert!(handler.removed_tool("nonexistent_tool").is_none());
    }

    /// `tools`に残ったなくしたツールの名前を見つける。`*`のある項目は、代わりの
    /// ツールを許していないときだけ
    #[test]
    fn test_removed_tools_in_tool_limits() {
        let find = |items: &[&str]| {
            removed_tools_in(&items.iter().map(|i| i.to_string()).collect::<Vec<_>>())
                .into_iter()
                .map(|found| (found.item, found.versions.join(" "), found.currents))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            find(&["get_posts", " get_tags ", "get_terms"]),
            vec![(
                "get_tags".to_string(),
                "v0.34.0".to_string(),
                vec!["get_terms"]
            )]
        );
        for items in [
            &["*"][..],
            &["get_*", "create_*", "update_*", "delete_*", "set_*"][..],
            &["@read_only", "get_categor*"][..],
            &["get_*"][..],
            // 代わりのツールでない、今のツール（`get_reusable_blocks`）に合う
            &["*blocks"][..],
            &["@read_only", "fs__*", "create_post"][..],
            &[][..],
        ] {
            assert!(find(items).is_empty(), "{items:?}");
        }
        assert_eq!(
            find(&["*_tag", "@read_only"]),
            vec![(
                "*_tag".to_string(),
                "v0.34.0".to_string(),
                vec!["create_term", "delete_item", "update_term"]
            )]
        );
        assert_eq!(
            find(&["create_post_*"]),
            vec![(
                "create_post_*".to_string(),
                "v0.34.0".to_string(),
                vec!["create_post"]
            )]
        );
        assert_eq!(
            find(&["delete_post", "get_media_*", "@read_only"]),
            vec![(
                "delete_post".to_string(),
                "v0.35.0".to_string(),
                vec!["delete_item"]
            )]
        );
        assert_eq!(
            find(&["*post_blocks"]),
            vec![(
                "*post_blocks".to_string(),
                "v0.35.0".to_string(),
                vec!["get_post"]
            )]
        );
        assert_eq!(
            find(&["get_posts", "set_*"]),
            vec![(
                "set_*".to_string(),
                "v0.34.0 v0.35.0".to_string(),
                vec!["update_post", "update_settings"]
            )]
        );
    }
}
