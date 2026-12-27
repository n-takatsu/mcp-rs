//! 1つのmcp-rsで、複数のWordPressのサイトを使う（#640）
//!
//! ツールは1つのサイトのときと同じ名前・同じ数のまま、引数`site`で
//! サイトを選ぶ（省けば最初のサイト）。サイトごとに`WordPressHandler`を
//! 作るので、資格情報・レート制限・監査ログ（サイトのURLを記録する）は
//! サイトごとに分かれる。リソース（`wordpress://posts`等）は、最初のサイト
//! だけ。サイトの間で記事を写すツール（`copy_post_between_sites`、#813）だけは、
//! 複数のサイトのときに足す

use async_trait::async_trait;
use std::sync::Arc;

use crate::handlers::wordpress::{
    copy_tool_definition, CopyOptions, WordPressHandler, COPY_TOOL_NAME, CUSTOM_POST_TYPES_NOTE,
    REST_NAMESPACES_NOTE,
};
use crate::mcp::{
    InitializeParams, McpError, McpHandler, Resource, ResourceReadParams, Tool, ToolCallParams,
};

/// ツールの引数で、サイトを選ぶ名前
pub const SITE_ARGUMENT: &str = "site";

/// 記事を写す呼び出しを、動いているものと待っているものを合わせて、いくつまで
/// 受け付けるか。超えたら断る（待つものが増え続けないように。PR #900の
/// レビュー）
const MAX_PENDING_COPIES: usize = 4;

/// 複数のWordPressのサイト。最初のサイトが既定
pub struct WordPressSites {
    sites: Vec<(String, Arc<dyn McpHandler>)>,
    /// サイトの間で記事を写すツール（#813）に使う、サイトごとのハンドラー
    /// （`sites`と同じ順）。`from_wordpress_handlers`で作ったときだけある
    wordpress: Option<Vec<Arc<WordPressHandler>>>,
    /// 記事を写す呼び出しを、1つずつにする。同じスラッグの記事を確かめてから
    /// 作るまでの間に、ほかの呼び出しが同じ記事を作らないように（PR #900の
    /// レビュー）
    copy_lock: Arc<tokio::sync::Mutex<()>>,
    /// 受け付けた、記事を写す呼び出しの枠（`MAX_PENDING_COPIES`）
    copy_slots: Arc<tokio::sync::Semaphore>,
}

impl WordPressSites {
    /// `sites`は（名前、ハンドラー）。最初が既定のサイト。空にはできない。
    /// サイトの間で記事を写すツールは足さない（`from_wordpress_handlers`を使う）
    pub fn new(sites: Vec<(String, Arc<dyn McpHandler>)>) -> Self {
        assert!(!sites.is_empty(), "WordPressSites needs at least one site");
        Self {
            sites,
            wordpress: None,
            copy_lock: Arc::default(),
            copy_slots: Arc::new(tokio::sync::Semaphore::new(MAX_PENDING_COPIES)),
        }
    }

    /// `new`と同じ。サイトが2つ以上なら、サイトの間で記事を写すツール
    /// （`copy_post_between_sites`、#813）も足す
    pub fn from_wordpress_handlers(sites: Vec<(String, Arc<WordPressHandler>)>) -> Self {
        assert!(!sites.is_empty(), "WordPressSites needs at least one site");
        let wordpress = sites.iter().map(|(_, h)| Arc::clone(h)).collect();
        Self {
            sites: sites
                .into_iter()
                .map(|(name, h)| (name, h as Arc<dyn McpHandler>))
                .collect(),
            wordpress: Some(wordpress),
            copy_lock: Arc::default(),
            copy_slots: Arc::new(tokio::sync::Semaphore::new(MAX_PENDING_COPIES)),
        }
    }

    /// 記事を写すツールを使えるか
    fn can_copy(&self) -> bool {
        self.wordpress.is_some() && self.sites.len() > 1
    }

    /// 名前のサイトのハンドラー（記事を写すツール用）
    fn wordpress_site(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
        key: &str,
    ) -> Result<(String, Arc<WordPressHandler>), McpError> {
        let name = args.get(key).and_then(|v| v.as_str()).unwrap_or_default();
        let index = self
            .sites
            .iter()
            .position(|(site, _)| site == name)
            .ok_or_else(|| {
                McpError::InvalidParams(format!(
                    "{key} must be one of: {}",
                    self.names().join(", ")
                ))
            })?;
        let handler = self
            .wordpress
            .as_ref()
            .and_then(|handlers| handlers.get(index))
            .ok_or_else(|| McpError::ToolNotFound(COPY_TOOL_NAME.to_string()))?;
        Ok((name.to_string(), Arc::clone(handler)))
    }

    /// サイトの間で記事を写す（#813）。写す元・写す先の両方のレート制限を
    /// 確かめ、両方のサイトの監査ログに残す。写す処理は別のタスクで動かし、
    /// 呼び出しが期限切れ・取り消しで待つのをやめても、最後まで進めて監査
    /// ログに残す（写す先に作ったものの記録を失わないように。PR #900の
    /// レビュー）
    async fn copy_post(&self, params: ToolCallParams) -> Result<serde_json::Value, McpError> {
        let started = std::time::Instant::now();
        let args: serde_json::Map<String, serde_json::Value> =
            params.arguments.unwrap_or_default().into_iter().collect();
        let (from_name, from) = self.wordpress_site(&args, "from_site")?;
        let (to_name, to) = self.wordpress_site(&args, "to_site")?;
        // 同じサイトを、別の名前で登録していることもある
        if from_name == to_name || same_site(from.site_url(), to.site_url()) {
            return Err(McpError::InvalidParams(
                "from_site and to_site must be different sites".to_string(),
            ));
        }
        // 監査ログには、正しい投稿のIDだけを書く（誤って渡された値を
        // 残さないように。PR #900のレビュー）
        let source_id = args
            .get("post_id")
            .and_then(|v| v.as_u64())
            .filter(|id| *id > 0)
            .map(|id| id.to_string());
        let arguments: std::collections::HashMap<String, serde_json::Value> =
            args.into_iter().collect();
        // 引数は、受付の枠を取る前に確かめる（誤った呼び出しで枠を使わない。
        // #909）
        let options = CopyOptions::from_arguments(&arguments)?;
        let slot = Arc::clone(&self.copy_slots).try_acquire_owned().map_err(|_| {
            McpError::Other(format!(
                "{MAX_PENDING_COPIES} copies are already running or waiting; try again after they finish"
            ))
        })?;
        let lock = Arc::clone(&self.copy_lock);
        let task = async move {
            let _slot = slot;
            let _one_at_a_time = lock.lock().await;
            let mut new_id = None;
            let result = async {
                from.check_tool_rate_limit().await?;
                to.check_tool_rate_limit().await?;
                let report = from
                    .copy_post_to(&to, &from_name, &to_name, &options)
                    .await?;
                new_id = report.new_post_id.map(|id| id.to_string());
                Ok(serde_json::json!({
                    "content": [{ "type": "text", "text": report.lines.join("\n") }]
                }))
            }
            .await;
            from.audit_cross_site_call(COPY_TOOL_NAME, source_id.as_deref(), &result, started)
                .await;
            to.audit_cross_site_call(COPY_TOOL_NAME, new_id.as_deref(), &result, started)
                .await;
            result
        };
        // 監査ログに書く呼び出し元と、要求の期限（#916）は、タスクをまたいで
        // 引き継ぐ。HTTPの期限を過ぎて応答を待つのをやめても、複製は最後まで
        // 続く（途中で止めると、作ったものが分からなくなる）
        let task = crate::mcp::carry_call_deadline(task);
        let handle = match crate::mcp::current_caller() {
            Some(caller) => tokio::spawn(crate::mcp::with_caller(caller, task)),
            None => tokio::spawn(task),
        };
        handle
            .await
            .map_err(|e| McpError::Other(format!("copying the post stopped unexpectedly: {e}")))?
    }

    fn default_site(&self) -> &Arc<dyn McpHandler> {
        &self.sites[0].1
    }

    fn names(&self) -> Vec<&str> {
        self.sites.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// 引数`site`のサイトを選び、引数から`site`を外す
    fn select(&self, params: &mut ToolCallParams) -> Result<&Arc<dyn McpHandler>, McpError> {
        let Some(value) = params
            .arguments
            .as_mut()
            .and_then(|args| args.remove(SITE_ARGUMENT))
        else {
            return Ok(self.default_site());
        };
        if value.is_null() {
            return Ok(self.default_site());
        }
        let name = value.as_str().unwrap_or_default();
        self.sites
            .iter()
            .find(|(site, _)| site == name)
            .map(|(_, handler)| handler)
            .ok_or_else(|| {
                McpError::InvalidParams(format!("site must be one of: {}", self.names().join(", ")))
            })
    }

    /// ツールに、引数`site`を足す。`names`は、このツールを出しているサイト
    /// （最初が既定のサイト）
    fn with_site_argument(mut tool: Tool, names: &[&str]) -> Tool {
        let description = format!(
            "WordPress site to use: {}. Defaults to '{}'",
            names.join(", "),
            names[0]
        );
        if let Some(schema) = tool.input_schema.as_object_mut() {
            let properties = schema
                .entry("properties")
                .or_insert_with(|| serde_json::json!({}));
            if let Some(properties) = properties.as_object_mut() {
                properties.insert(
                    SITE_ARGUMENT.to_string(),
                    serde_json::json!({
                        "type": "string",
                        "enum": names,
                        "description": description,
                    }),
                );
            }
        }
        tool
    }
}

/// 一部のサイトにだけあるツール（#839）に、それらのサイトから選ぶ、
/// 省けない引数`site`を足す
fn with_required_site(mut tool: Tool, names: &[&str]) -> Tool {
    if let Some(schema) = tool.input_schema.as_object_mut() {
        if let Some(properties) = schema
            .entry("properties")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
        {
            properties.insert(
                SITE_ARGUMENT.to_string(),
                serde_json::json!({
                    "type": "string",
                    "enum": names,
                    "description": format!("WordPress site to use: {} (only these sites have this tool)", names.join(", ")),
                }),
            );
        }
        let required = schema
            .entry("required")
            .or_insert_with(|| serde_json::json!([]));
        if let Some(required) = required.as_array_mut() {
            required.push(serde_json::json!(SITE_ARGUMENT));
        }
    }
    tool
}

/// ツールの引数`post_type`の`enum`（`post`・`page`と、許したカスタム投稿タイプ）
fn post_type_values(tool: &Tool) -> Option<Vec<String>> {
    let values = tool
        .input_schema
        .get("properties")?
        .get("post_type")?
        .get("enum")?
        .as_array()?;
    Some(
        values
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    )
}

/// ツールの引数`post_type`に、ほかのサイトの同じツール（`others`）で
/// 許した型も足す（#684）。カスタム投稿タイプはサイトごとに決めるので、
/// 全サイトのものを選べるようにする。使えるかは、呼ばれたサイトが確かめる
fn merge_post_types(tool: &mut Tool, others: &[&Tool]) {
    let lists: Vec<Option<Vec<String>>> = std::iter::once(&*tool)
        .chain(others.iter().copied())
        .map(post_type_values)
        .collect();
    let mut union: Vec<String> = Vec::new();
    for value in lists.iter().flatten().flatten() {
        if !union.contains(value) {
            union.push(value.clone());
        }
    }
    // どのサイトでも同じなら、そのまま
    let same_everywhere = lists.iter().all(|list| {
        list.as_ref()
            .is_some_and(|list| union.iter().all(|v| list.contains(v)))
    });
    if union.is_empty() || same_everywhere {
        return;
    }
    // 既定のサイトに引数が無ければ（get_posts等）、持っているサイトのものを使う
    let Some(mut property) = std::iter::once(&*tool)
        .chain(others.iter().copied())
        .find_map(|t| t.input_schema.get("properties")?.get("post_type").cloned())
    else {
        return;
    };
    let description = property
        .get("description")
        .and_then(|d| d.as_str())
        .unwrap_or("Content type");
    let base = description
        .split(&format!(" {CUSTOM_POST_TYPES_NOTE}"))
        .next()
        .unwrap_or(description);
    let custom: Vec<&str> = union
        .iter()
        .map(String::as_str)
        // `all`は、`get_posts`の、投稿と固定ページの全部（#876）
        .filter(|t| !matches!(*t, "post" | "page" | "all"))
        .collect();
    let description = format!(
        "{base} {CUSTOM_POST_TYPES_NOTE}: {}. Which ones can be used depends on the site",
        custom.join(", ")
    );
    property["enum"] = serde_json::json!(union);
    property["description"] = serde_json::json!(description);
    if let Some(properties) = tool
        .input_schema
        .get_mut("properties")
        .and_then(|p| p.as_object_mut())
    {
        properties.insert("post_type".to_string(), property);
    }
}

/// 汎用のRESTツールの説明の、許した名前空間を、サイトごとに並べる（PR #887
/// のレビュー）。名前空間はサイトごとに決めるので、既定のサイトのものだけを
/// 見せない。`per_site`は、サイトの名前と、そのサイトの同じツール
fn merge_rest_namespaces(tool: &mut Tool, per_site: &[(&str, &Tool)]) {
    let marker = format!(" {REST_NAMESPACES_NOTE}: ");
    let Some((base, _)) = tool.description.split_once(&marker) else {
        return;
    };
    let lists: Vec<String> = per_site
        .iter()
        .filter_map(|(name, site_tool)| {
            let (_, list) = site_tool.description.split_once(&marker)?;
            Some(format!("site '{name}': {}", list.trim_end_matches('.')))
        })
        .collect();
    tool.description = format!(
        "{base} {REST_NAMESPACES_NOTE}, by site: {}.",
        lists.join("; ")
    );
}

/// 2つのURLが、同じWordPressのサイトか（スキーム・ホスト・ポートと、末尾の
/// `/`を除いたパスで比べる。同じホストの別のフォルダーのサイトは、別のサイト）
pub(crate) fn same_site(a: &str, b: &str) -> bool {
    let key = |url: &str| {
        url::Url::parse(url)
            .ok()
            .map(|u| (u.origin(), u.path().trim_end_matches('/').to_string()))
    };
    match (key(a), key(b)) {
        (Some(a), Some(b)) => a == b,
        _ => a.trim_end_matches('/') == b.trim_end_matches('/'),
    }
}

#[async_trait]
impl McpHandler for WordPressSites {
    async fn initialize(&self, params: InitializeParams) -> Result<serde_json::Value, McpError> {
        self.default_site().initialize(params).await
    }

    async fn list_tools(&self) -> Result<Vec<Tool>, McpError> {
        let mut tools = self.default_site().list_tools().await?;
        // 引数`post_type`は、全サイトで許した型を合わせる（#684）
        let mut others = Vec::new();
        for (_, handler) in &self.sites[1..] {
            others.push(handler.list_tools().await?);
        }
        let default_tools = tools.clone();
        for tool in &mut tools {
            let same: Vec<&Tool> = others
                .iter()
                .filter_map(|list| list.iter().find(|t| t.name == tool.name))
                .collect();
            merge_post_types(tool, &same);
            // 汎用のRESTツールで許した名前空間は、サイトごとに並べる
            let per_site: Vec<(&str, &Tool)> = std::iter::once(&default_tools)
                .chain(others.iter())
                .zip(self.sites.iter())
                .filter_map(|(list, (name, _))| {
                    list.iter()
                        .find(|t| t.name == tool.name)
                        .map(|t| (name.as_str(), t))
                })
                .collect();
            merge_rest_namespaces(tool, &per_site);
        }
        // 既定のサイトに無く、ほかのサイトにだけあるツール（`debug_log`を
        // 設定したサイトの`get_debug_log`。#839）も出す。ほかのサイトでは、
        // 呼ぶと、使えない理由を返す
        let mut only_some: Vec<Tool> = Vec::new();
        for list in &others {
            for tool in list {
                if !tools.iter().chain(&only_some).any(|t| t.name == tool.name) {
                    only_some.push(tool.clone());
                }
            }
        }
        let mut tools: Vec<Tool> = tools
            .into_iter()
            .map(|tool| {
                // 出していないサイトは、選ばせない（PR #950のレビュー）
                let names: Vec<&str> = std::iter::once(&default_tools)
                    .chain(others.iter())
                    .zip(&self.sites)
                    .filter(|(list, _)| list.iter().any(|t| t.name == tool.name))
                    .map(|(_, (name, _))| name.as_str())
                    .collect();
                Self::with_site_argument(tool, &names)
            })
            .collect();
        // 既定のサイトに無いツールは、使えるサイトを`site`で必ず選ばせる。
        // 汎用のRESTツールの名前空間は、既定のサイトにあるツールと同じく並べる
        for mut tool in only_some {
            let per_site: Vec<(&str, &Tool)> = others
                .iter()
                .zip(&self.sites[1..])
                .filter_map(|(list, (name, _))| {
                    list.iter()
                        .find(|t| t.name == tool.name)
                        .map(|t| (name.as_str(), t))
                })
                .collect();
            merge_rest_namespaces(&mut tool, &per_site);
            let names: Vec<&str> = per_site.iter().map(|(name, _)| *name).collect();
            tools.push(with_required_site(tool, &names));
        }
        // サイトの間で記事を写すツール（#813）。サイトを`from_site`・`to_site`で
        // 選ぶので、引数`site`は足さない
        if self.can_copy() {
            tools.push(copy_tool_definition(&self.names()));
        }
        Ok(tools)
    }

    async fn call_tool(&self, mut params: ToolCallParams) -> Result<serde_json::Value, McpError> {
        if params.name == COPY_TOOL_NAME && self.can_copy() {
            return self.copy_post(params).await;
        }
        let handler = self.select(&mut params)?.clone();
        handler.call_tool(params).await
    }

    async fn list_resources(&self) -> Result<Vec<Resource>, McpError> {
        self.default_site().list_resources().await
    }

    async fn read_resource(
        &self,
        params: ResourceReadParams,
    ) -> Result<serde_json::Value, McpError> {
        self.default_site().read_resource(params).await
    }

    async fn status(&self) -> Option<String> {
        let mut lines = Vec::new();
        for (name, handler) in &self.sites {
            let status = handler
                .status()
                .await
                .unwrap_or_else(|| "WordPress site".to_string());
            lines.push(format!("{name}: {status}"));
        }
        Some(format!("WordPress sites ({})", lines.join("; ")))
    }

    /// プロンプトに、サイトを選ぶ引数`site`を足す（#643）
    fn prompts(&self) -> Vec<crate::mcp::PromptSpec> {
        let names = self.names();
        self.default_site()
            .prompts()
            .into_iter()
            .map(|mut spec| {
                spec.prompt.arguments.push(crate::mcp::PromptArgument {
                    name: SITE_ARGUMENT.to_string(),
                    description: Some(format!(
                        "WordPress site: {}. Defaults to '{}'",
                        names.join(", "),
                        names[0]
                    )),
                    required: false,
                });
                spec
            })
            .collect()
    }

    async fn get_prompt(
        &self,
        name: &str,
        arguments: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value, McpError> {
        let site = arguments
            .get(SITE_ARGUMENT)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        if let Some(site) = site {
            if !self.names().contains(&site) {
                return Err(McpError::InvalidParams(format!(
                    "site must be one of: {}",
                    self.names().join(", ")
                )));
            }
        }
        let mut result = self.default_site().get_prompt(name, arguments).await?;
        if let Some(site) = site {
            if let Some(text) = result["messages"][0]["content"]["text"].as_str() {
                let text = format!(
                    "Use the WordPress site \"{site}\": pass site \"{site}\" to every tool call.

{text}"
                );
                result["messages"][0]["content"]["text"] = serde_json::json!(text);
            }
        }
        Ok(result)
    }

    async fn list_resource_templates(&self) -> Result<Vec<crate::mcp::ResourceTemplate>, McpError> {
        self.default_site().list_resource_templates().await
    }

    fn resource_tool(&self, uri: &str) -> Option<String> {
        self.default_site().resource_tool(uri)
    }

    fn renamed_tool(&self, name: &str) -> Option<String> {
        self.default_site().renamed_tool(name)
    }

    fn removed_tool(&self, name: &str) -> Option<String> {
        self.default_site().removed_tool(name)
    }

    fn trusts_read_only_hints(&self) -> bool {
        self.sites
            .iter()
            .all(|(_, handler)| handler.trusts_read_only_hints())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// 呼ばれたツールと引数を、サイトの名前と一緒に返すハンドラー
    struct Echo(&'static str);

    #[async_trait]
    impl McpHandler for Echo {
        async fn initialize(&self, _: InitializeParams) -> Result<serde_json::Value, McpError> {
            Ok(serde_json::json!({}))
        }
        async fn list_tools(&self) -> Result<Vec<Tool>, McpError> {
            Ok(vec![
                Tool {
                    name: "get_posts".to_string(),
                    input_schema: serde_json::json!({
                        "type": "object",
                        "properties": {"search": {"type": "string"}}
                    }),
                    ..Default::default()
                },
                Tool {
                    name: "wordpress_health_check".to_string(),
                    input_schema: serde_json::json!({"type": "object"}),
                    ..Default::default()
                },
            ])
        }
        async fn call_tool(&self, params: ToolCallParams) -> Result<serde_json::Value, McpError> {
            Ok(serde_json::json!({
                "site": self.0,
                "tool": params.name,
                "arguments": params.arguments,
            }))
        }
        async fn list_resources(&self) -> Result<Vec<Resource>, McpError> {
            Ok(Vec::new())
        }
        async fn read_resource(
            &self,
            _: ResourceReadParams,
        ) -> Result<serde_json::Value, McpError> {
            Ok(serde_json::json!({ "site": self.0 }))
        }
        async fn status(&self) -> Option<String> {
            Some(format!("WordPress site https://{}.example.com", self.0))
        }
    }

    fn sites() -> WordPressSites {
        WordPressSites::new(vec![
            ("blog".to_string(), Arc::new(Echo("blog"))),
            ("shop".to_string(), Arc::new(Echo("shop"))),
        ])
    }

    fn call(args: serde_json::Value) -> ToolCallParams {
        ToolCallParams {
            name: "get_posts".to_string(),
            arguments: Some(serde_json::from_value::<HashMap<_, _>>(args).unwrap()),
        }
    }

    #[tokio::test]
    async fn test_site_selects_the_handler_and_is_removed() {
        let sites = sites();
        let result = sites
            .call_tool(call(serde_json::json!({"site": "shop", "search": "sale"})))
            .await
            .unwrap();
        assert_eq!(result["site"], "shop");
        assert_eq!(result["arguments"], serde_json::json!({"search": "sale"}));
    }

    #[tokio::test]
    async fn test_without_site_uses_the_first_site() {
        let sites = sites();
        for args in [
            serde_json::json!({"search": "rust"}),
            serde_json::json!({"site": null}),
        ] {
            let result = sites.call_tool(call(args)).await.unwrap();
            assert_eq!(result["site"], "blog");
        }
        let result = sites
            .call_tool(ToolCallParams {
                name: "wordpress_health_check".to_string(),
                arguments: None,
            })
            .await
            .unwrap();
        assert_eq!(result["site"], "blog");
    }

    #[tokio::test]
    async fn test_unknown_site_is_refused() {
        let sites = sites();
        for site in [serde_json::json!("other"), serde_json::json!(1)] {
            let result = sites
                .call_tool(call(serde_json::json!({"site": site})))
                .await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "site must be one of: blog, shop"),
                "{:?}",
                result
            );
        }
    }

    #[tokio::test]
    async fn test_every_tool_gets_the_site_argument() {
        let tools = sites().list_tools().await.unwrap();
        assert_eq!(tools.len(), 2);
        for tool in tools {
            let site = &tool.input_schema["properties"]["site"];
            assert_eq!(
                site["enum"],
                serde_json::json!(["blog", "shop"]),
                "{}",
                tool.name
            );
            assert!(site["description"]
                .as_str()
                .unwrap()
                .contains("Defaults to 'blog'"));
        }
    }

    /// 汎用のRESTツールの説明に、サイトごとに許した名前空間を並べる
    /// （PR #887のレビュー）
    #[tokio::test]
    async fn test_rest_namespaces_are_listed_by_site() {
        use crate::handlers::wordpress::WordPressHandler;
        let handler = |name: &str, extra: &str| -> Arc<dyn McpHandler> {
            let config: crate::config::WordPressConfig = toml::from_str(&format!(
                "url = \"https://{name}.example.com\"
enabled = true
username = \"u\"
password = \"p\"
{extra}"
            ))
            .unwrap();
            Arc::new(WordPressHandler::try_new(config).unwrap())
        };
        let sites = WordPressSites::new(vec![
            ("blog".to_string(), handler("blog", "")),
            (
                "shop".to_string(),
                handler(
                    "shop",
                    "rest_namespaces = [{ namespace = \"wc/v3\", methods = [\"GET\", \"PUT\"] }]
",
                ),
            ),
        ]);
        let tools = sites.list_tools().await.unwrap();
        let description = &tools
            .iter()
            .find(|t| t.name == "run_rest_request")
            .unwrap()
            .description;
        assert!(
            description.ends_with(
                "Allowed in rest_namespaces in the mcp-rs config, by site: site 'shop': wc/v3 (GET, PUT)."
            ),
            "{description}"
        );
        assert_eq!(description.matches("Allowed in rest_namespaces").count(), 1);
    }

    /// 一部のサイトだけが出すツール（#949）は、そのサイトを`site`で必ず選ばせる。
    /// 出していないサイトで呼ぶと、足す設定を知らせて断る
    #[tokio::test]
    async fn test_tool_groups_of_some_sites() {
        use crate::handlers::wordpress::WordPressHandler;
        let handler = |name: &str, extra: &str| -> Arc<dyn McpHandler> {
            let config: crate::config::WordPressConfig = toml::from_str(&format!(
                "url = \"https://{name}.example.invalid\"\nenabled = true\nusername = \"u\"\npassword = \"p\"\n{extra}"
            ))
            .unwrap();
            Arc::new(WordPressHandler::try_new(config).unwrap())
        };
        let groups = "tool_groups = [\"links_and_speed\"]\n";
        let sites = WordPressSites::new(vec![
            (
                "blog".to_string(),
                handler("blog", "tool_groups = [\"settings\"]\n"),
            ),
            ("shop".to_string(), handler("shop", groups)),
            ("news".to_string(), handler("news", groups)),
        ]);
        let tools = sites.list_tools().await.unwrap();
        assert!(tools.iter().all(|t| t.name != "get_menus"));
        let tool = tools
            .iter()
            .find(|t| t.name == "check_external_links")
            .unwrap();
        let properties = &tool.input_schema["properties"];
        assert_eq!(
            properties["site"]["enum"],
            serde_json::json!(["shop", "news"])
        );
        assert_eq!(tool.input_schema["required"], serde_json::json!(["site"]));
        // 既定のサイトだけが出すツールは、そのサイトだけを選ばせる
        let tool = tools.iter().find(|t| t.name == "get_settings").unwrap();
        assert_eq!(
            tool.input_schema["properties"]["site"]["enum"],
            serde_json::json!(["blog"])
        );
        for (name, site, group) in [
            ("check_external_links", "blog", "links_and_speed"),
            ("get_settings", "shop", "settings"),
        ] {
            let error = sites
                .call_tool(ToolCallParams {
                    name: name.to_string(),
                    arguments: Some(HashMap::from([(
                        "site".to_string(),
                        serde_json::json!(site),
                    )])),
                })
                .await
                .unwrap_err();
            assert!(error.to_string().contains(group), "{error}");
        }
    }

    /// `debug_log`を設定したサイトにだけある`get_debug_log`も出し、使える
    /// サイトを`site`で必ず選ばせる。手元の機械の`http://`のサイトも使える
    /// （#839）
    #[tokio::test]
    async fn test_debug_log_tool_of_a_local_site() {
        use crate::handlers::wordpress::WordPressHandler;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("debug.log");
        std::fs::write(&log, "PHP Warning: x\n").unwrap();
        let handler = |url: &str, extra: &str| -> Arc<dyn McpHandler> {
            let config: crate::config::WordPressConfig = toml::from_str(&format!(
                "url = \"{url}\"
enabled = true
username = \"u\"
password = \"p\"
{extra}"
            ))
            .unwrap();
            Arc::new(WordPressHandler::try_new(config).unwrap())
        };
        let sites = WordPressSites::new(vec![
            ("blog".to_string(), handler("https://blog.example.com", "")),
            (
                "sandbox".to_string(),
                handler(
                    "http://localhost:8888",
                    &format!("debug_log = {:?}\n", log.to_str().unwrap()),
                ),
            ),
        ]);
        let tools = sites.list_tools().await.unwrap();
        let tool = tools.iter().find(|t| t.name == "get_debug_log").unwrap();
        assert_eq!(
            tool.input_schema["properties"]["site"]["enum"],
            serde_json::json!(["sandbox"])
        );
        assert_eq!(tool.input_schema["required"], serde_json::json!(["site"]));
        assert_eq!(
            tools.iter().filter(|t| t.name == "get_debug_log").count(),
            1
        );
        assert_eq!(
            tool.annotations.as_ref().unwrap().read_only_hint,
            Some(true)
        );

        let call = |site: &str| ToolCallParams {
            name: "get_debug_log".to_string(),
            arguments: Some(
                [("site".to_string(), serde_json::json!(site))]
                    .into_iter()
                    .collect(),
            ),
        };
        let result = sites.call_tool(call("sandbox")).await.unwrap();
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("PHP Warning: x"));
        let error = sites.call_tool(call("blog")).await.unwrap_err();
        assert!(error.to_string().contains("not set up"), "{error}");
    }

    /// 既定でないサイトだけで許したカスタム投稿タイプも、`post_type`で
    /// 選べる。使えるかは、サイトごとに確かめる（#684）
    #[tokio::test]
    async fn test_post_type_lists_types_of_every_site() {
        use crate::handlers::wordpress::WordPressHandler;
        let handler = |name: &str, post_types: &str| -> Arc<dyn McpHandler> {
            let config: crate::config::WordPressConfig = toml::from_str(&format!(
                "url = \"https://{name}.example.com\"
enabled = true
username = \"u\"
password = \"p\"
{post_types}"
            ))
            .unwrap();
            Arc::new(WordPressHandler::try_new(config).unwrap())
        };
        let sites = WordPressSites::new(vec![
            ("blog".to_string(), handler("blog", "")),
            (
                "shop".to_string(),
                handler(
                    "shop",
                    "post_types = [\"product\"]
",
                ),
            ),
        ]);
        let tools = sites.list_tools().await.unwrap();
        let post_type = |name: &str| {
            tools.iter().find(|t| t.name == name).unwrap().input_schema["properties"]["post_type"]
                .clone()
        };
        assert_eq!(
            post_type("get_post")["enum"],
            serde_json::json!(["post", "page", "product"])
        );
        assert_eq!(
            post_type("get_posts")["enum"],
            serde_json::json!(["post", "page", "all", "product"])
        );
        let description = post_type("get_post")["description"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            description.contains(
                "allowed in the config: product. Which ones can be used depends on the site"
            ),
            "{description}"
        );

        // blogでは、今までどおり使えない
        let result = sites
            .call_tool(ToolCallParams {
                name: "get_post".to_string(),
                arguments: Some(
                    serde_json::from_value(
                        serde_json::json!({"site": "blog", "post_id": 1, "post_type": "product"}),
                    )
                    .unwrap(),
                ),
            })
            .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("post_type 'product' is not allowed")),
            "{result:?}"
        );

        // どのサイトでも同じなら、1つのサイトのときと同じ
        let same = WordPressSites::new(vec![
            (
                "blog".to_string(),
                handler(
                    "blog",
                    "post_types = [\"product\"]
",
                ),
            ),
            (
                "shop".to_string(),
                handler(
                    "shop",
                    "post_types = [\"product\"]
",
                ),
            ),
        ]);
        let tools = same.list_tools().await.unwrap();
        let get_post = tools.iter().find(|t| t.name == "get_post").unwrap();
        let description = get_post.input_schema["properties"]["post_type"]["description"]
            .as_str()
            .unwrap();
        assert!(
            !description.contains("depends on the site"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn test_status_lists_every_site_and_resources_use_the_first() {
        let sites = sites();
        assert_eq!(
            sites.status().await.unwrap(),
            "WordPress sites (blog: WordPress site https://blog.example.com; shop: WordPress site https://shop.example.com)"
        );
        let resource = sites
            .read_resource(ResourceReadParams {
                uri: "wordpress://posts".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(resource["site"], "blog");
    }

    fn wordpress_handler() -> Arc<WordPressHandler> {
        wordpress_handler_at("https://example.invalid")
    }

    /// どのテストも、このホストへは送らない（`.invalid`を使う）
    fn wordpress_handler_at(url: &str) -> Arc<WordPressHandler> {
        let config = crate::config::WordPressConfig {
            url: url.to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            enabled: Some(true),
            timeout_seconds: Some(30),
            rate_limit: None,
            encrypted_credentials: None,
            keyring: None,
            upload_allowed_dirs: None,
            post_types: None,
            abilities: None,
            rest_namespaces: None,
            tool_groups: None,
            debug_log: None,
            default_site: None,
            sites: Default::default(),
        };
        Arc::new(WordPressHandler::try_new(config).unwrap())
    }

    /// サイトの間で記事を写すツール（#813）は、`from_wordpress_handlers`で
    /// 作った、2つ以上のサイトのときだけ足す。サイトは`from_site`・`to_site`で
    /// 選ぶので、引数`site`は足さない
    #[tokio::test]
    async fn test_copy_tool_is_listed_only_with_several_wordpress_sites() {
        let copy_tool = |tools: Vec<Tool>| tools.into_iter().find(|t| t.name == COPY_TOOL_NAME);

        let several = WordPressSites::from_wordpress_handlers(vec![
            ("staging".to_string(), wordpress_handler()),
            ("production".to_string(), wordpress_handler()),
        ]);
        let tool = copy_tool(several.list_tools().await.unwrap()).expect("the copy tool");
        let properties = &tool.input_schema["properties"];
        assert!(properties.get(SITE_ARGUMENT).is_none(), "{properties}");
        assert_eq!(
            properties["to_site"]["enum"],
            serde_json::json!(["staging", "production"])
        );
        let annotations = tool.annotations.unwrap();
        assert_eq!(annotations.read_only_hint, Some(false));
        assert_eq!(annotations.destructive_hint, Some(false));

        let one = WordPressSites::from_wordpress_handlers(vec![(
            "staging".to_string(),
            wordpress_handler(),
        )]);
        assert!(copy_tool(one.list_tools().await.unwrap()).is_none());
        assert!(copy_tool(sites().list_tools().await.unwrap()).is_none());
    }

    #[tokio::test]
    async fn test_copy_is_refused_when_too_many_are_pending() {
        let sites = WordPressSites::from_wordpress_handlers(vec![
            (
                "staging".to_string(),
                wordpress_handler_at("https://staging.invalid"),
            ),
            (
                "production".to_string(),
                wordpress_handler_at("https://production.invalid"),
            ),
        ]);
        let _all = Arc::clone(&sites.copy_slots)
            .try_acquire_many_owned(MAX_PENDING_COPIES as u32)
            .unwrap();
        let error = sites
            .call_tool(ToolCallParams {
                name: COPY_TOOL_NAME.to_string(),
                arguments: Some(
                    serde_json::from_value(serde_json::json!({
                        "from_site": "staging", "to_site": "production", "post_id": 1
                    }))
                    .unwrap(),
                ),
            })
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("copies are already running or waiting"),
            "{error}"
        );

        // 誤った引数は、枠を取る前に断る（#909）
        let error = sites
            .call_tool(ToolCallParams {
                name: COPY_TOOL_NAME.to_string(),
                arguments: Some(
                    serde_json::from_value(serde_json::json!({
                        "from_site": "staging", "to_site": "production", "post_id": 1,
                        "status": "future"
                    }))
                    .unwrap(),
                ),
            })
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("status must be one of"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_copy_to_the_same_site_or_an_unknown_site_is_refused() {
        let sites = WordPressSites::from_wordpress_handlers(vec![
            ("staging".to_string(), wordpress_handler()),
            ("production".to_string(), wordpress_handler()),
        ]);
        let copy = |args: serde_json::Value| ToolCallParams {
            name: COPY_TOOL_NAME.to_string(),
            arguments: Some(serde_json::from_value(args).unwrap()),
        };
        let error = sites
            .call_tool(copy(serde_json::json!({
                "from_site": "staging", "to_site": "staging", "post_id": 1
            })))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("must be different"), "{error}");
        let error = sites
            .call_tool(copy(serde_json::json!({
                "from_site": "staging", "to_site": "shop", "post_id": 1
            })))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("to_site must be one of: staging, production"),
            "{error}"
        );

        // 同じURLのサイトを、別の名前で登録していても断る（PR #900のレビュー）
        let aliases = WordPressSites::from_wordpress_handlers(vec![
            ("staging".to_string(), wordpress_handler()),
            ("again".to_string(), wordpress_handler()),
        ]);
        let error = aliases
            .call_tool(copy(serde_json::json!({
                "from_site": "staging", "to_site": "again", "post_id": 1
            })))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("must be different"), "{error}");
    }

    #[test]
    fn test_same_site() {
        assert!(same_site("https://a.example", "https://a.example/"));
        assert!(same_site(
            "https://A.example/blog/",
            "https://a.example/blog"
        ));
        assert!(!same_site(
            "https://a.example/blog",
            "https://a.example/shop"
        ));
        assert!(!same_site("https://a.example", "http://a.example"));
    }
}
