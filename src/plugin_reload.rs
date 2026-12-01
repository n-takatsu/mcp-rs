//! 動いている間に、設定ファイルの`[[plugins]]`の変更を反映する（#849）
//!
//! 設定ファイルを数秒ごとに読み、`[[plugins]]`が変わっていれば、変わった
//! プラグインだけを止める・起動する（設定が変わったものは、止めてから
//! 起動し直す）。`mcp-rs plugin add`・`enable`・`disable`・`remove`・`ui`で
//! 書いた変更も、手で書いた変更も、mcp-rsを再起動せずに使える。
//!
//! - 読めない・TOMLの誤りのある設定ファイルなら、今のプラグインのまま続け、
//!   ログに書く
//! - 起動できなかったプラグインは、起動のときと同じく`mcp_rs_status`に出す
//! - ツールの一覧が変わったら、STDIOでは`notifications/tools/list_changed`で
//!   クライアントに知らせる（`HandlerRegistry::notify_tools_changed`）
//! - `[[plugins]]`のほかの変更（WordPress・データベース等）は、今までどおり
//!   再起動で使われる
//! - `keyring`の項目の値だけを入れ直した（設定ファイルが変わらない）ときは、
//!   反映しない（再起動するか、設定ファイルを書き換える）
//!
//! `[server] reload_plugins = false`で止められる。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tracing::{info, warn};

use crate::config::PluginConfig;
use crate::mcp::{HandlerRegistry, McpHandler};
use crate::plugin_proxy::{PluginHandler, PluginWordPressSites};
use crate::security::AuditLogger;

/// 設定ファイルを確かめる間隔
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// ハンドラーの一覧での、プラグインの名前
fn handler_name(plugin: &str) -> String {
    format!("plugin:{plugin}")
}

/// 起動するプラグイン（`enabled = false`でなく、同じ名前の2つ目以降でない
/// もの）。起動のとき（`start_plugins_until`）と同じ選び方
fn wanted(configs: &[PluginConfig]) -> Vec<PluginConfig> {
    let mut seen = std::collections::HashSet::new();
    configs
        .iter()
        .filter(|config| config.enabled.unwrap_or(true))
        .filter(|config| seen.insert(config.name.clone()))
        .cloned()
        .collect()
}

/// 設定ファイルの中身の`[[plugins]]`。ほかの部分は読まない（起動のときに
/// 省ける`[server]`・`[transport]`等が無い設定ファイルでも読める。PR #854の
/// レビュー）。相対パスは、起動のときと同じく設定ファイルのフォルダを基準にする
fn plugins_of(content: &str, path: &std::path::Path) -> Result<Vec<PluginConfig>, String> {
    #[derive(serde::Deserialize)]
    struct PluginsOnly {
        #[serde(default)]
        plugins: Vec<PluginConfig>,
    }
    let only: PluginsOnly = toml::from_str(content.trim_start_matches('\u{feff}'))
        .map_err(|e| crate::config::redact_config_error(e.message()))?;
    let base = path.parent();
    Ok(only
        .plugins
        .into_iter()
        .map(|mut plugin| {
            plugin.resolve_paths(base);
            plugin
        })
        .collect())
}

/// 設定を比べる形（設定が同じなら同じ）
fn fingerprint(config: &PluginConfig) -> serde_json::Value {
    serde_json::to_value(config).unwrap_or(serde_json::Value::Null)
}

/// 止めるプラグインと、起動するプラグイン
#[derive(Default)]
pub(crate) struct Changes {
    pub(crate) stop: Vec<String>,
    pub(crate) start: Vec<PluginConfig>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.stop.is_empty() && self.start.is_empty()
    }
}

/// `before`から`after`にするのに、止める・起動するプラグイン。設定の
/// 変わったプラグインは、止めてから起動し直す
pub(crate) fn changes(before: &[PluginConfig], after: &[PluginConfig]) -> Changes {
    let before = wanted(before);
    let after = wanted(after);
    let old: HashMap<&str, serde_json::Value> = before
        .iter()
        .map(|config| (config.name.as_str(), fingerprint(config)))
        .collect();
    let new: HashMap<&str, serde_json::Value> = after
        .iter()
        .map(|config| (config.name.as_str(), fingerprint(config)))
        .collect();
    let stop = before
        .iter()
        .filter(|config| new.get(config.name.as_str()) != old.get(config.name.as_str()))
        .map(|config| config.name.clone())
        .collect();
    let start = after
        .iter()
        .filter(|config| old.get(config.name.as_str()) != new.get(config.name.as_str()))
        .cloned()
        .collect();
    Changes { stop, start }
}

/// `@read_only`の制限を書いたのに、`trust_annotations`の無いプラグインが
/// 「読み取りだけ」の印のツールを持つとき、ログに書く（PR #604のレビュー）。
/// v0.27.0から、そのツールは`@read_only`に含めないので、気づかずに
/// ツールが見えなくならないように
pub async fn warn_untrusted_read_only_plugins(plugins: &[(String, Arc<PluginHandler>)]) {
    for (name, handler) in plugins {
        if handler.trusts_read_only_hints() {
            continue;
        }
        let marked = handler
            .list_tools()
            .await
            .map(|tools| {
                tools
                    .iter()
                    .filter(|tool| {
                        tool.annotations
                            .as_ref()
                            .and_then(|a| a.read_only_hint)
                            .unwrap_or(false)
                    })
                    .count()
            })
            .unwrap_or(0);
        if marked > 0 {
            warn!(
                "Plugin '{}' marks {} tool(s) as read-only, but API keys and OAuth scopes limited to {} do not get them, because trust_annotations is not set for this plugin (v0.27.0 and later). After checking its tools, set trust_annotations = true in its [[plugins]] section, or allow them by name",
                name,
                marked,
                crate::mcp::READ_ONLY_PRESET
            );
        }
    }
}

/// 設定ファイルの`[[plugins]]`の変更を反映するもの
pub struct PluginReloader {
    registry: HandlerRegistry,
    path: PathBuf,
    audit_logger: Arc<AuditLogger>,
    /// 今反映している`[[plugins]]`
    applied: Vec<PluginConfig>,
    /// 起動できなかったプラグイン（名前、理由）
    plugin_failures: Vec<(String, String)>,
    /// プラグイン以外の`mcp_rs_status`の知らせ（データベース等）
    other_failures: Vec<(String, String)>,
    /// `@read_only`の制限を使うHTTPモードか（起動したプラグインを確かめる）
    warn_read_only: bool,
    /// 前に読んだ設定ファイルの中身
    last_content: Option<String>,
    /// 前に読んだ設定ファイルの更新日時（同じ中身で保存し直しても、起動
    /// できなかったものを起動し直すため）
    last_modified: Option<std::time::SystemTime>,
    /// 前に設定ファイルを読めなかった理由と、それをログに書いたか（続けて
    /// 同じ理由で読めないときだけ書き、繰り返しは書かない。PR #865のレビュー）
    read_failure: Option<(String, bool)>,
    /// `wordpress_sites`で使えるサイト（#787）
    wordpress_sites: PluginWordPressSites,
}

impl PluginReloader {
    /// 起動のときに反映した`plugins`から始める。`plugin_failures`は、起動
    /// できなかったプラグイン、`other_failures`はそのほかの`mcp_rs_status`の
    /// 知らせ
    pub fn new(
        registry: HandlerRegistry,
        path: PathBuf,
        audit_logger: Arc<AuditLogger>,
        plugins: &[PluginConfig],
        plugin_failures: Vec<(String, String)>,
        other_failures: Vec<(String, String)>,
        warn_read_only: bool,
    ) -> Self {
        Self {
            registry,
            path,
            audit_logger,
            applied: plugins.to_vec(),
            plugin_failures,
            other_failures,
            warn_read_only,
            last_content: None,
            last_modified: None,
            read_failure: None,
            wordpress_sites: PluginWordPressSites::default(),
        }
    }

    /// プラグインの`wordpress_sites`で使えるサイト（#787。起動のときに読んだ
    /// もの。`[handlers.wordpress]`の変更は、今までどおり再起動で使われる）
    pub fn with_wordpress_sites(mut self, sites: PluginWordPressSites) -> Self {
        self.wordpress_sites = sites;
        self
    }

    /// 別のタスクで動かし始める。止めるのは`ReloadTask::stop`
    pub fn spawn(self) -> ReloadTask {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(self.run(stopped));
        ReloadTask { stop, task }
    }

    /// `stop`が`true`になるまで、設定ファイルを確かめ続ける。待つたびに、
    /// 新しく待ち始める（終わった待ちをもう一度待つと、パニックで止まり、
    /// プラグインの後片付けを飛ばしてしまう。PR #854のレビュー）
    pub async fn run(mut self, stop: tokio::sync::watch::Receiver<bool>) {
        let stopped = |stop: &tokio::sync::watch::Receiver<bool>| {
            let mut stop = stop.clone();
            async move {
                let _ = stop.wait_for(|stop| *stop).await;
            }
        };
        let mut interval = tokio::time::interval(POLL_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = stopped(&stop) => return,
                _ = interval.tick() => {}
            }
            self.check(stopped(&stop)).await;
            if *stop.borrow() {
                return;
            }
        }
    }

    /// 設定ファイルを1回確かめ、変わっていれば反映する。同じ中身で保存し
    /// 直した（更新日時だけが変わった）ときは、起動できなかったものだけを
    /// 起動し直す
    pub async fn check(&mut self, stop: impl std::future::Future<Output = ()>) {
        // 置き換えの途中等で読めなければ、次に確かめる
        let modified = std::fs::metadata(&self.path)
            .and_then(|metadata| metadata.modified())
            .ok();
        let content = match std::fs::read_to_string(&self.path) {
            Ok(content) => {
                self.read_failure = None;
                content
            }
            Err(e) => {
                // 置き換えの途中で1回読めないことはあるので、続けて同じ理由で
                // 読めなかったときに1回だけ書く。今のプラグインは、そのまま使う
                let reason = e.to_string();
                match &mut self.read_failure {
                    Some((previous, warned)) if *previous == reason => {
                        if !*warned {
                            *warned = true;
                            tracing::warn!(
                                "could not read {} to apply changes to [[plugins]]: {reason}; the plugins keep running as they are",
                                self.path.display()
                            );
                        }
                    }
                    _ => self.read_failure = Some((reason, false)),
                }
                return;
            }
        };
        let same_content = self.last_content.as_deref() == Some(content.as_str());
        let saved_again = modified.is_some() && modified != self.last_modified;
        self.last_modified = modified;
        if same_content && !(saved_again && !self.plugin_failures.is_empty()) {
            return;
        }
        let first = self.last_content.is_none();
        // 読んだ中身をそのまま使う（もう一度読むと、置き換えの途中で失敗した
        // とき、同じ中身に戻っても反映しなくなる。PR #854のレビュー）
        let plugins = match plugins_of(&content, &self.path) {
            Ok(plugins) => plugins,
            Err(e) => {
                warn!(
                    "The config file changed, but it cannot be read, so the plugins are kept as they are: {}",
                    e
                );
                self.last_content = Some(content);
                return;
            }
        };
        self.last_content = Some(content);
        let mut changes = changes(&self.applied, &plugins);
        // 起動できなかったプラグインは、設定ファイルが変わるたびに起動し直す
        // （設定はそのままで、足りないコマンド等を直したとき、保存し直せば
        // 起動する。PR #854のレビュー）。起動のすぐ後の1回目は、起動のときの
        // 失敗をすぐ繰り返さないよう、しない
        if !first {
            let running = self.registry.names();
            let retry: Vec<PluginConfig> = wanted(&plugins)
                .into_iter()
                .filter(|config| {
                    self.plugin_failures
                        .iter()
                        .any(|(failed, _)| *failed == config.name)
                })
                .filter(|config| changes.start.iter().all(|start| start.name != config.name))
                // 動いているもの（起動のときの「同じ名前が2つ」の知らせ等）は、
                // 起動し直さない（PR #854のレビュー）
                .filter(|config| !running.contains(&handler_name(&config.name)))
                .collect();
            if !retry.is_empty() {
                info!(
                    "Trying again the plugins that could not start: {}",
                    retry
                        .iter()
                        .map(|config| config.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            changes.start.extend(retry);
        }
        if changes.is_empty() {
            if !first && !same_content {
                info!(
                    "The config file changed. [[plugins]] did not change; other changes take effect when mcp-rs restarts"
                );
            }
            self.applied = plugins;
            return;
        }
        self.apply(changes, stop).await;
        self.applied = plugins;
    }

    /// 止める・起動する
    async fn apply(&mut self, changes: Changes, stop: impl std::future::Future<Output = ()>) {
        // 起動し直すものは、一覧の位置を残す（同じ名前のツールが別の
        // プラグインにもあるとき、どちらが使われるかを変えない。PR #854の
        // レビュー）。止めている間の呼び出しは、動いていないと答える
        let restarting: std::collections::HashSet<&str> = changes
            .start
            .iter()
            .map(|config| config.name.as_str())
            .collect();
        for name in &changes.stop {
            self.plugin_failures.retain(|(failed, _)| failed != name);
            let handler = if restarting.contains(name.as_str()) {
                self.registry
                    .snapshot()
                    .iter()
                    .find(|(registered, _)| *registered == handler_name(name))
                    .map(|(_, handler)| handler.clone())
            } else {
                self.registry.remove(&handler_name(name))
            };
            if let Some(handler) = handler {
                handler.shutdown().await;
                info!("Plugin '{}' was stopped: its [[plugins]] changed", name);
            }
        }
        let (started, failures) = crate::plugin_proxy::start_plugins_until(
            &changes.start,
            self.audit_logger.clone(),
            &self.wordpress_sites,
            stop,
        )
        .await;
        if self.warn_read_only {
            warn_untrusted_read_only_plugins(&started).await;
        }
        let started_names: std::collections::HashSet<String> =
            started.iter().map(|(name, _)| name.clone()).collect();
        for (name, handler) in started {
            // 起動できたものは、前の失敗を消す（PR #854のレビュー）
            self.plugin_failures.retain(|(failed, _)| *failed != name);
            // 同じ名前があれば、その位置で置き換える
            self.registry.add(handler_name(&name), handler);
        }
        // 起動し直せなかったものは、一覧から外す
        for name in &changes.stop {
            if restarting.contains(name.as_str()) && !started_names.contains(name) {
                self.registry.remove(&handler_name(name));
            }
        }
        for failure in failures {
            self.plugin_failures
                .retain(|(failed, _)| *failed != failure.0);
            self.plugin_failures.push(failure);
        }
        let mut status = self.registry.status().as_ref().clone();
        status.plugin_failures = self
            .other_failures
            .iter()
            .chain(&self.plugin_failures)
            .cloned()
            .collect();
        self.registry.set_status(status);
        self.registry.notify_tools_changed();
    }
}

/// 動いている`PluginReloader`
pub struct ReloadTask {
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl ReloadTask {
    /// 止めて、止まるのを待つ。起動の途中のプラグインは、起動をやめて後片付け
    /// する。mcp-rsが終わるときに、プラグインを止める前に呼ぶ（止めた後に
    /// 起動しないように）
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin(name: &str, command: &str) -> PluginConfig {
        toml::from_str(&format!("name = \"{name}\"\ncommand = \"{command}\"\n")).unwrap()
    }

    /// 起動する名前と、その`command`
    fn started(changes: &Changes) -> Vec<(String, String)> {
        changes
            .start
            .iter()
            .map(|config| (config.name.clone(), config.command.clone()))
            .collect()
    }

    #[test]
    fn test_changes() {
        let a = plugin("a", "x");
        let b = plugin("b", "y");
        let pair = |name: &str, command: &str| (name.to_string(), command.to_string());
        // 変わらなければ何もしない
        assert!(changes(&[a.clone(), b.clone()], &[a.clone(), b.clone()]).is_empty());
        // 足す・消す
        let added = changes(std::slice::from_ref(&a), &[a.clone(), b.clone()]);
        assert!(added.stop.is_empty());
        assert_eq!(started(&added), vec![pair("b", "y")]);
        let removed = changes(&[a.clone(), b.clone()], std::slice::from_ref(&a));
        assert_eq!(removed.stop, vec!["b".to_string()]);
        assert!(removed.start.is_empty());
        // 設定が変われば、止めて起動し直す
        let restarted = changes(std::slice::from_ref(&a), &[plugin("a", "z")]);
        assert_eq!(restarted.stop, vec!["a".to_string()]);
        assert_eq!(started(&restarted), vec![pair("a", "z")]);
        // 無効にした・同じ名前の2つ目は、起動しないものとして扱う
        let mut disabled = a.clone();
        disabled.enabled = Some(false);
        let off = changes(std::slice::from_ref(&a), &[disabled.clone()]);
        assert_eq!(off.stop, vec!["a".to_string()]);
        assert!(off.start.is_empty());
        let on = changes(&[disabled], std::slice::from_ref(&a));
        assert_eq!(started(&on), vec![pair("a", "x")]);
        assert!(changes(std::slice::from_ref(&a), &[a.clone(), plugin("a", "other")]).is_empty());
    }

    fn reloader(folder: &std::path::Path, content: &str) -> (PluginReloader, HandlerRegistry) {
        let path = folder.join("config.toml");
        std::fs::write(&path, content).unwrap();
        let registry = HandlerRegistry::default();
        let plugins = crate::config::McpConfig::read_file(path.to_str().unwrap())
            .unwrap()
            .plugins;
        let audit = Arc::new(AuditLogger::with_defaults());
        let reloader = PluginReloader::new(
            registry.clone(),
            path,
            audit,
            &plugins,
            Vec::new(),
            vec![("database".to_string(), "not configured".to_string())],
            false,
        );
        (reloader, registry)
    }

    /// 起動できないプラグインを足すと、`mcp_rs_status`に出し、消すと消える。
    /// 読めない設定ファイルでは何もしない
    /// プラグインの無い設定ファイル
    const NO_PLUGINS: &str = "[server]\n\n[transport]\ntype = \"stdio\"\n\n[handlers]\n";

    #[tokio::test]
    async fn test_reload_from_the_config_file() {
        let folder = tempfile::tempdir().unwrap();
        let (mut reloader, registry) = reloader(folder.path(), NO_PLUGINS);
        let mut changed = registry.subscribe_tools_changed();
        // 起動のときと同じなら、何もしない
        reloader.check(std::future::pending()).await;
        assert!(changed.try_recv().is_err());

        let path = folder.path().join("config.toml");
        std::fs::write(
            &path,
            format!("{NO_PLUGINS}\n[[plugins]]\nname = \"missing\"\ncommand = \"mcp-rs-no-such-command-849\"\n"),
        )
        .unwrap();
        reloader.check(std::future::pending()).await;
        assert!(changed.try_recv().is_ok());
        let status = registry.status();
        assert!(status
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "missing"));
        assert!(status
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "database"));
        assert!(registry.names().is_empty());

        // 設定ファイルが変われば、起動できなかったものを起動し直す
        // （PR #854のレビュー）
        std::fs::write(
            &path,
            format!("{NO_PLUGINS}\n# saved again\n[[plugins]]\nname = \"missing\"\ncommand = \"mcp-rs-no-such-command-849\"\n"),
        )
        .unwrap();
        reloader.check(std::future::pending()).await;
        assert!(changed.try_recv().is_ok(), "the plugin was not tried again");

        // TOMLの誤りでは、今のまま
        std::fs::write(&path, "[[plugins]\n").unwrap();
        reloader.check(std::future::pending()).await;
        assert!(changed.try_recv().is_err());
        assert!(registry
            .status()
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "missing"));

        // 消すと、知らせも消える
        std::fs::write(&path, NO_PLUGINS).unwrap();
        reloader.check(std::future::pending()).await;
        assert!(changed.try_recv().is_ok());
        assert!(!registry
            .status()
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "missing"));
    }

    /// `[server]`等の無い設定ファイルも、`[[plugins]]`だけを読む。相対パスは
    /// 設定ファイルのフォルダから（PR #854のレビュー）
    #[test]
    fn test_plugins_of() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        let plugins = plugins_of(
            "\u{feff}[[plugins]]\nname = \"a\"\ncommand = \"./bin/a\"\n",
            &path,
        )
        .unwrap();
        assert_eq!(plugins.len(), 1);
        assert_eq!(
            std::path::PathBuf::from(&plugins[0].command),
            folder.path().join("./bin/a")
        );
        assert!(plugins_of("", &path).unwrap().is_empty());
        assert!(plugins_of("[[plugins]\n", &path).is_err());
    }

    /// 止めたことを覚える、ツールの無いハンドラー
    struct Dummy(Arc<std::sync::atomic::AtomicBool>);

    #[async_trait::async_trait]
    impl McpHandler for Dummy {
        async fn initialize(
            &self,
            _params: crate::mcp::InitializeParams,
        ) -> Result<serde_json::Value, crate::mcp::McpError> {
            Ok(serde_json::json!({}))
        }
        async fn list_tools(&self) -> Result<Vec<crate::mcp::Tool>, crate::mcp::McpError> {
            Ok(vec![])
        }
        async fn call_tool(
            &self,
            _params: crate::mcp::ToolCallParams,
        ) -> Result<serde_json::Value, crate::mcp::McpError> {
            Ok(serde_json::json!({}))
        }
        async fn list_resources(&self) -> Result<Vec<crate::mcp::Resource>, crate::mcp::McpError> {
            Ok(vec![])
        }
        async fn read_resource(
            &self,
            _params: crate::mcp::ResourceReadParams,
        ) -> Result<serde_json::Value, crate::mcp::McpError> {
            Ok(serde_json::json!({}))
        }
        async fn shutdown(&self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// 起動し直すものは、止めてから同じ位置に置き直す。起動し直せなければ
    /// 一覧から外す。ほかのものの位置は変えない（PR #854のレビュー）
    #[tokio::test]
    async fn test_restart_keeps_the_order() {
        let folder = tempfile::tempdir().unwrap();
        let (mut reloader, registry) = reloader(folder.path(), NO_PLUGINS);
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        registry.add("plugin:a".to_string(), Arc::new(Dummy(stopped.clone())));
        registry.add("plugin:b".to_string(), Arc::new(Dummy(Arc::default())));
        reloader.applied = vec![plugin("a", "x"), plugin("b", "y")];
        let changes = changes(
            &reloader.applied.clone(),
            &[plugin("a", "mcp-rs-no-such-command-849"), plugin("b", "y")],
        );
        reloader.apply(changes, std::future::pending()).await;
        assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(registry.names(), vec!["plugin:b".to_string()]);
        assert!(registry
            .status()
            .plugin_failures
            .iter()
            .any(|(name, _)| name == "a"));
    }

    /// 止めると、確かめるのをやめる
    #[tokio::test]
    async fn test_reload_task_stops() {
        let folder = tempfile::tempdir().unwrap();
        let (reloader, _registry) = reloader(folder.path(), NO_PLUGINS);
        let task = reloader.spawn();
        tokio::time::timeout(Duration::from_secs(5), task.stop())
            .await
            .expect("the reload task did not stop");
    }
}
