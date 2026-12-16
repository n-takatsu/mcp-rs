//! リソース（wordpress://）のURIの読み取り

use super::*;

/// リソースのテンプレートで読むもの（#644）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceKind {
    Post,
    Page,
    Media,
}

/// テンプレートの`{id}`か、埋めたID
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceId {
    Placeholder,
    Id(u64),
}

/// `wordpress://post/{id}`・`wordpress://post/123`等を読む（#644）。IDは
/// 正の整数だけ（先頭の0・符号・空白等は受けない）
pub(super) fn resource_template_target(uri: &str) -> Option<(ResourceKind, ResourceId)> {
    let rest = uri.strip_prefix("wordpress://")?;
    let (kind, id) = rest.split_once('/')?;
    let kind = match kind {
        "post" => ResourceKind::Post,
        "page" => ResourceKind::Page,
        "media" => ResourceKind::Media,
        _ => return None,
    };
    let id = if id == "{id}" {
        ResourceId::Placeholder
    } else if !id.is_empty()
        && id.len() <= 20
        && !id.starts_with('0')
        && id.chars().all(|c| c.is_ascii_digit())
    {
        ResourceId::Id(id.parse().ok()?)
    } else {
        return None;
    };
    Some((kind, id))
}

/// WordPressが「無い」（404）と答えたら、リソースが無い（`-32002`）にする（#644）。
/// 応答の状態コードで判定する（`format_wp_error`が先頭に付ける）。本文に
/// ` 404 `を含むかで見ると、503の本文の`upstream 404 from proxy`等でも
/// 「無い」にしてしまう（#759）
pub(super) fn not_found_as_resource(error: McpError, uri: &str) -> McpError {
    match &error {
        McpError::ExternalApi(message) if message.starts_with("WordPress API error 404 ") => {
            McpError::ResourceNotFound(uri.to_string())
        }
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    /// リソースは、読み取り専用の実在するツールと同じ扱いになる（#538）
    #[tokio::test]
    async fn test_every_resource_maps_to_a_read_only_tool() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let tools = handler.list_tools().await.unwrap();
        let resources = handler.list_resources().await.unwrap();
        assert!(!resources.is_empty());
        for resource in resources {
            let name = handler
                .resource_tool(&resource.uri)
                .unwrap_or_else(|| panic!("{} has no tool", resource.uri));
            let tool = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("{} maps to missing tool {}", resource.uri, name));
            assert_eq!(
                tool.annotations.as_ref().and_then(|a| a.read_only_hint),
                Some(true),
                "{}",
                name
            );
        }
    }

    #[test]
    fn test_resource_template_target_parses_ids() {
        assert_eq!(
            resource_template_target("wordpress://post/{id}"),
            Some((ResourceKind::Post, ResourceId::Placeholder))
        );
        assert_eq!(
            resource_template_target("wordpress://page/42"),
            Some((ResourceKind::Page, ResourceId::Id(42)))
        );
        assert_eq!(
            resource_template_target("wordpress://media/7"),
            Some((ResourceKind::Media, ResourceId::Id(7)))
        );
        for uri in [
            "wordpress://post/0",
            "wordpress://post/012",
            "wordpress://post/-1",
            "wordpress://post/ 1",
            "wordpress://post/1a",
            "wordpress://post/",
            "wordpress://post/1/x",
            "wordpress://posts/1",
            "wordpress://user/1",
            "other://post/1",
            "wordpress://post/99999999999999999999999",
        ] {
            assert_eq!(resource_template_target(uri), None, "{uri}");
        }
    }

    /// テンプレートは、どれも読み取りのツールに対応する（#538と同じ規則）
    #[tokio::test]
    async fn test_every_resource_template_maps_to_a_read_only_tool() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let tools = handler.list_tools().await.unwrap();
        let templates = handler.list_resource_templates().await.unwrap();
        assert_eq!(templates.len(), 3);
        for template in templates {
            let name = handler.resource_tool(&template.uri_template).unwrap();
            let tool = tools.iter().find(|t| t.name == name).unwrap();
            assert_eq!(
                tool.annotations.as_ref().and_then(|a| a.read_only_hint),
                Some(true),
                "{}",
                template.uri_template
            );
            let filled = template.uri_template.replace("{id}", "5");
            assert_eq!(handler.resource_tool(&filled), Some(name));
        }
    }

    /// 1件を読む。WordPressが404なら、無いリソース（-32002）
    #[tokio::test]
    async fn test_read_post_by_template_and_not_found() {
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/pages/7",
                "200 OK",
                post_json_with("publish", "2026-11-10T10:00:00"),
            ),
            (
                "/wp-json/wp/v2/posts/9",
                "404 Not Found",
                r#"{"code":"rest_post_invalid_id","message":"Invalid post ID."}"#.to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let page = handler
            .read_resource(ResourceReadParams {
                uri: "wordpress://page/7".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(page["contents"][0]["uri"], "wordpress://page/7");
        let text = page["contents"][0]["text"].as_str().unwrap();
        assert!(text.contains("\"id\": 7"), "{text}");

        let missing = handler
            .read_resource(ResourceReadParams {
                uri: "wordpress://post/9".to_string(),
            })
            .await;
        assert!(
            matches!(missing, Err(McpError::ResourceNotFound(ref uri)) if uri == "wordpress://post/9"),
            "{:?}",
            missing
        );
    }

    // ---- #755: カテゴリー・タグの確かめ、全ページの取得の重なり ----

    /// リソースが無い（`-32002`）にするのは、WordPressの404だけ。503の本文に
    /// ` 404 `があっても、無いことにしない（#759）
    #[test]
    fn test_not_found_as_resource_uses_the_status() {
        let uri = "wordpress://post/9";
        let not_found = McpError::ExternalApi(format_wp_error(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"code":"rest_post_invalid_id","message":"Invalid post ID."}"#,
        ));
        assert!(matches!(
            not_found_as_resource(not_found, uri),
            McpError::ResourceNotFound(ref u) if u == uri
        ));
        let unavailable = McpError::ExternalApi(format_wp_error(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            "upstream 404 from proxy",
        ));
        assert!(matches!(
            not_found_as_resource(unavailable, uri),
            McpError::ExternalApi(ref msg) if msg.contains("503")
        ));
    }
}
