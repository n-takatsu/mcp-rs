//! 一覧に出すツールを決める（#949）。ツールが多いとAIが選びにくいので、使う人
//! だけが要るツールは、設定の`tool_groups`に書いたときだけ出す。設定が無ければ
//! 断るだけのツール（`run_ability`・汎用のRESTツール）は、その設定があるとき
//! だけ出す

use super::*;

/// すべてのまとまりを出す、`tool_groups`の値
const ALL_GROUPS: &str = "all";

/// 読み取りのabilityのツールのまとまり。設定に`abilities`があれば、
/// `tool_groups`に書かなくても出す（`run_ability`に渡す名前を調べるのに要る）
const ABILITIES_GROUP: &str = "abilities";

/// 設定の`tool_groups`に書く名前と、そのツール
const TOOL_GROUPS: &[(&str, &[&str])] = &[
    (ABILITIES_GROUP, &["get_abilities", "get_ability_result"]),
    (
        "menus",
        &["get_menus", "create_menu_item", "update_menu_item"],
    ),
    (
        "blocks",
        &[
            "get_reusable_blocks",
            "create_reusable_block",
            "get_block_patterns",
        ],
    ),
    (
        "links_and_speed",
        &["check_external_links", "measure_page_speed"],
    ),
    ("settings", &["get_settings", "update_settings"]),
];

/// 設定を書く場所の案内。サイトの表に同じ設定があれば、`[handlers.wordpress]`の
/// ものは受け継がない（PR #950のレビュー）
pub(crate) const WHERE_TO_SET: &str = "[handlers.wordpress] of the mcp-rs config (or in [handlers.wordpress.sites.<name>], if that site has its own)";

/// 1つのサイトで、一覧に出すツール
#[derive(Debug, Clone, Default)]
pub(crate) struct OfferedTools {
    /// 出すまとまり（`TOOL_GROUPS`の名前）
    groups: Vec<&'static str>,
    /// 設定の`abilities`があるか
    abilities: bool,
    /// 設定の`rest_namespaces`に、`GET`を許したものがあるか
    rest_read: bool,
    /// 設定の`rest_namespaces`に、`GET`以外を許したものがあるか
    rest_write: bool,
}

impl OfferedTools {
    /// サイトの設定から決める。`tool_groups`・`rest_namespaces`が正しくなければ
    /// エラー
    pub(crate) fn from_config(config: &WordPressConfig) -> Result<Self, String> {
        let namespaces =
            check_rest_namespaces(config.rest_namespaces.as_deref().unwrap_or_default())?;
        let abilities = config.abilities.as_ref().is_some_and(|a| !a.is_empty());
        let wanted: Vec<&str> = config
            .tool_groups
            .iter()
            .flatten()
            .map(|name| name.trim())
            .collect();
        if let Some(unknown) = wanted
            .iter()
            .find(|name| **name != ALL_GROUPS && TOOL_GROUPS.iter().all(|(g, _)| g != *name))
        {
            let known: Vec<&str> = TOOL_GROUPS.iter().map(|(name, _)| *name).collect();
            return Err(format!(
                "tool_groups: '{unknown}' is not a tool group. Use {ALL_GROUPS} or any of: {}",
                known.join(", ")
            ));
        }
        let groups = TOOL_GROUPS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| {
                wanted.contains(&ALL_GROUPS)
                    || wanted.contains(name)
                    || (*name == ABILITIES_GROUP && abilities)
            })
            .collect();
        let allows = |write: bool| {
            namespaces
                .iter()
                .flat_map(|n| &n.methods)
                .any(|method| (*method != reqwest::Method::GET) == write)
        };
        Ok(Self {
            groups,
            abilities,
            rest_read: allows(false),
            rest_write: allows(true),
        })
    }

    /// 出していないまとまりの名前
    pub(crate) fn hidden_groups(&self) -> Vec<&'static str> {
        TOOL_GROUPS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !self.groups.contains(name))
            .collect()
    }

    /// ツールが、出していないまとまりのものなら、そのまとまりの名前
    fn hidden_group_of(&self, tool: &str) -> Option<&'static str> {
        TOOL_GROUPS
            .iter()
            .find(|(_, tools)| tools.contains(&tool))
            .map(|(name, _)| *name)
            .filter(|name| !self.groups.contains(name))
    }

    /// 一覧に出していないツールなら、出すための設定（AIが利用者に伝える文）。
    /// 前の版の名前（#926）は、代わりのツールで決める。出しているツールと、
    /// 知らない名前は`None`
    pub(crate) fn why_hidden(&self, tool: &str) -> Option<String> {
        let tool = current_tool_name(tool).unwrap_or(tool);
        if let Some(group) = self.hidden_group_of(tool) {
            return Some(format!(
                "{tool} is not offered by default. To use it, ask the user to add \"{group}\" to tool_groups in {WHERE_TO_SET}, e.g. tool_groups = [\"{group}\"], and to restart mcp-rs"
            ));
        }
        let setting = match tool {
            "run_ability" if !self.abilities => {
                "the abilities it may run to abilities, e.g. abilities = [\"yoast-seo/update-post-seo-data\"],"
            }
            "get_rest_data" if !self.rest_read => {
                "a namespace to rest_namespaces, e.g. rest_namespaces = [{ namespace = \"redirection/v1\" }],"
            }
            "run_rest_request" if !self.rest_write => {
                "a namespace with a method other than GET to rest_namespaces, e.g. rest_namespaces = [{ namespace = \"redirection/v1\", methods = [\"GET\", \"POST\"] }],"
            }
            _ => return None,
        };
        Some(format!(
            "{tool} is offered only when the mcp-rs config allows something for it. To use it, ask the user to add {setting} in {WHERE_TO_SET}, and to restart mcp-rs"
        ))
    }

    /// 出していないツールなら、WordPressに何も送らずに断る。複数のサイトでは、
    /// ほかのサイトが出しているツールが、このサイトにも届く
    pub(super) fn check(&self, tool: &str) -> Result<(), McpError> {
        match self.why_hidden(tool) {
            Some(reason) => Err(McpError::InvalidRequest(reason)),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra: &str) -> WordPressConfig {
        toml::from_str(&format!(
            "url = \"https://example.invalid\"\nenabled = true\nusername = \"u\"\npassword = \"p\"\n{extra}"
        ))
        .unwrap()
    }

    async fn names(extra: &str) -> Vec<String> {
        let handler = WordPressHandler::try_new(config(extra)).unwrap();
        let tools = handler.list_tools().await.unwrap();
        tools.into_iter().map(|t| t.name).collect()
    }

    /// 既定では、使う人だけが要るツールを出さない。文書とREADMEの「23個」は、
    /// これに本体の`mcp_rs_status`を足した数
    #[tokio::test]
    async fn test_default_tools() {
        let tools = names("").await;
        assert_eq!(tools.len(), 22);
        for (_, hidden) in TOOL_GROUPS {
            for tool in *hidden {
                assert!(!tools.iter().any(|t| t == tool), "{tool}");
            }
        }
        for tool in ["run_ability", "get_rest_data", "run_rest_request"] {
            assert!(!tools.iter().any(|t| t == tool), "{tool}");
        }
    }

    /// まとまりの名前のツールは、どれも定義にある。`all`と許可の設定で、
    /// すべてのツールが出る
    #[tokio::test]
    async fn test_every_tool_can_be_offered() {
        let defined: Vec<String> = tool_definitions().into_iter().map(|t| t.name).collect();
        for (_, tools) in TOOL_GROUPS {
            for tool in *tools {
                assert!(defined.iter().any(|t| t == tool), "{tool}");
            }
        }
        assert_eq!(names("tool_groups = [\"all\"]").await.len(), 34);
        let all = names(
            "tool_groups = [\"all\"]\nabilities = [\"demo/*\"]\nrest_namespaces = [{ namespace = \"demo/v1\", methods = [\"GET\", \"POST\"] }]",
        )
        .await;
        assert_eq!(all, defined);
    }

    #[tokio::test]
    async fn test_groups_and_settings_add_their_tools() {
        let base = names("").await;
        for (extra, expected) in [
            (
                "tool_groups = [\"menus\"]",
                vec!["get_menus", "create_menu_item", "update_menu_item"],
            ),
            (
                "tool_groups = [\" settings \", \"links_and_speed\"]",
                vec![
                    "check_external_links",
                    "measure_page_speed",
                    "get_settings",
                    "update_settings",
                ],
            ),
            // 読み取りだけのabilityは、許可の設定が無くても使える
            (
                "tool_groups = [\"abilities\"]",
                vec!["get_abilities", "get_ability_result"],
            ),
            (
                "abilities = [\"demo/*\"]",
                vec!["get_abilities", "get_ability_result", "run_ability"],
            ),
            (
                "rest_namespaces = [{ namespace = \"demo/v1\" }]",
                vec!["get_rest_data"],
            ),
            (
                "rest_namespaces = [{ namespace = \"demo/v1\", methods = [\"POST\"] }]",
                vec!["run_rest_request"],
            ),
            (
                "abilities = []\nrest_namespaces = []\ntool_groups = []",
                vec![],
            ),
        ] {
            let added: Vec<String> = names(extra)
                .await
                .into_iter()
                .filter(|t| !base.contains(t))
                .collect();
            assert_eq!(added, expected, "{extra}");
        }
    }

    #[test]
    fn test_unknown_group_is_refused() {
        let error = WordPressHandler::try_new(config("tool_groups = [\"menu\"]"))
            .err()
            .unwrap();
        assert!(
            error.contains("tool_groups: 'menu' is not a tool group") && error.contains("menus"),
            "{error}"
        );
    }

    /// 出していないツールは、呼ばれたら、足す設定を知らせて断る。前の版の
    /// 名前・なくした名前も同じ。WordPressには何も送らない
    #[tokio::test]
    async fn test_hidden_tools_say_how_to_offer_them() {
        let handler = WordPressHandler::try_new(config("")).unwrap();
        for (tool, expected) in [
            ("get_menus", "tool_groups = [\"menus\"]"),
            ("get_menu_items", "get_menus is not offered"),
            ("set_front_page", "tool_groups = [\"settings\"]"),
            ("set_front_page_to_posts", "tool_groups = [\"settings\"]"),
            ("run_ability", "abilities = ["),
            ("get_rest_data", "rest_namespaces = ["),
            ("run_rest_request", "methods = ["),
        ] {
            let text = handler.removed_tool(tool).unwrap();
            assert!(text.contains(expected), "{tool}: {text}");
            assert!(text.contains(WHERE_TO_SET), "{tool}: {text}");
        }
        for tool in ["get_posts", "delete_post", "nonexistent_tool"] {
            assert!(handler.removed_tool(tool).is_none(), "{tool}");
        }
        for (tool, setting) in [
            ("get_menus", "tool_groups"),
            ("get_menu_items", "tool_groups"),
            ("update_settings", "tool_groups"),
            ("run_ability", "to abilities"),
            ("get_rest_data", "to rest_namespaces"),
            ("run_rest_request", "to rest_namespaces"),
        ] {
            let arguments = serde_json::json!({
                "menu_id": 1, "name": "demo/write", "path": "demo/v1/items", "method": "POST",
            });
            let error = call_tool_with(&handler, tool, arguments).await.unwrap_err();
            assert!(
                matches!(error, McpError::InvalidRequest(ref m) if m.contains(setting)),
                "{tool}: {error}"
            );
        }
        let status = handler.status().await.unwrap();
        assert!(status.contains("abilities, menus, blocks"), "{status}");
        let all = WordPressHandler::try_new(config("tool_groups = [\"all\"]")).unwrap();
        assert!(!all.status().await.unwrap().contains("tool_groups"));
    }
}
