//! プラグイン（#394、段階1）
//!
//! 各プラグインは、別プロセスで動くMCPサーバー（標準入出力で行区切りの
//! JSON-RPCを話す）として起動する。mcp-rsはMCPクライアントとして接続し、
//! プラグインのツールを`<プラグイン名>__<ツール名>`の名前で中継する。
//!
//! 本体側でかける制御:
//! - 子プロセスに本体の環境変数を引き継がない（設定の`env`で明示した
//!   ものだけを渡す）。WordPressの認証情報等がプラグインに渡らないように
//!   するため
//! - ツール呼び出しのレート制限・監査ログ・タイムアウト・応答サイズの上限
//! - プラグインの標準エラー出力は本体のログに記録し、本体の標準出力
//!   （STDIOのJSON-RPC）には混ぜない
//! - プラグインが異常終了・無応答でも本体は落ちず、そのプラグインの
//!   ツールがエラーを返す（自動再起動はしない）
//!
//! 子プロセスとして起動した場合（段階1）は、ファイルシステム・
//! ネットワークを隔離しない。信頼できるプラグインにのみ使う。
//!
//! 設定に`container`を書くと、`docker run -i`でコンテナの中で起動する
//! （段階2、#411）。既定で、ネットワークなし・全ケーパビリティ削除・
//! ルートファイルシステム読み取り専用・メモリとプロセス数の上限付きで、
//! マウントは設定したものだけ（既定で読み取り専用）。通信は子プロセスと
//! 同じく標準入出力で、dockerコマンドが中継する。
//!
//! 設定に`kubernetes`を書くと、KubernetesのJobとして起動し、
//! `kubectl attach -i`で中継する（段階3、#413。`kubernetes.rs`）。
//!
//! ファイルの分け方（#867）: このファイルには`PluginHandler`と起動
//! （`start_plugins_until`等）を置く。`env`: 渡す環境変数と伏せる値、
//! `container`: `docker run`の引数と通信先の許可リストのプロキシ、
//! `cleanup`: 後片付け、`connection`: プラグインとのMCPの通信、
//! `kubernetes`: Kubernetesで動かす、`relay`: サイトへの中継の共通の形、
//! `wordpress`: WordPressへの中継、`api_sites`: ほかのサイトのAPIへの中継。

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::config::{PluginConfig, PluginContainerConfig};
use crate::plugin_trust::PluginTrust;

mod api_sites;
mod cleanup;
mod connection;
mod container;
mod env;
mod kubernetes;
mod relay;
mod wordpress;
#[cfg(test)]
pub(crate) use self::cleanup::CLEANUP_REGISTRY_TEST_LOCK;
use self::cleanup::*;
pub use self::cleanup::{wait_for_cleanups, CleanupReport};
use self::connection::*;
use self::container::*;
use self::env::*;
pub use self::env::{
    check_api_sites, check_env_references, check_keyring, check_wordpress_sites, env_warnings,
    same_env_name,
};
use self::relay::SiteRelay;
use crate::mcp::{
    InitializeParams, McpError, McpHandler, Resource, ResourceReadParams, Tool, ToolAnnotations,
    ToolCallParams, LATEST_PROTOCOL_VERSION,
};
use crate::security::{AuditCategory, AuditLevel, AuditLogEntry, AuditLogger, RateLimiter};
pub(crate) use api_sites::SITES_ENV_VAR as API_SITES_ENV_VAR;
pub(crate) use wordpress::SITES_ENV_VAR as WORDPRESS_SITES_ENV_VAR;

/// プラグインに使わせる、本体のサイト。WordPressのサイト（`wordpress_sites`、
/// #787）と、ほかのサイトのAPI（`api_sites`、#841）
#[derive(Clone, Default)]
pub struct PluginSites {
    wordpress: wordpress::WordPressSites,
    api: api_sites::ApiSites,
}

impl PluginSites {
    /// 設定ファイルから作る。資格情報は、本体が持つ（ほかのサイトのAPIキーは、
    /// ここでOSの資格情報ストアから読む）
    pub fn from_config(config: &crate::config::McpConfig) -> Self {
        Self {
            wordpress: wordpress::WordPressSites::from_config(config),
            api: api_sites::ApiSites::from_config(config),
        }
    }

    /// テスト用。WordPressのサイトだけ
    #[cfg(test)]
    pub(crate) fn from_list(sites: Vec<(String, crate::config::WordPressConfig)>) -> Self {
        Self {
            wordpress: wordpress::WordPressSites::from_list(sites),
            api: api_sites::ApiSites::default(),
        }
    }

    /// テスト用。ほかのサイトのAPIだけ
    #[cfg(test)]
    pub(crate) fn from_api_sites(api: api_sites::ApiSites) -> Self {
        Self {
            wordpress: wordpress::WordPressSites::default(),
            api,
        }
    }
}

/// プラグイン名とツール名の区切り
pub const TOOL_NAME_SEPARATOR: &str = "__";

const DEFAULT_CALL_TIMEOUT_SECS: u64 = 30;

const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;

const MAX_PLUGIN_NAME_LEN: usize = 64;

/// `tools/list`のページ数の上限（応答し続けるプラグインで止まらないように）
const MAX_TOOL_LIST_PAGES: usize = 100;

/// プラグインへの`initialize`で要求する版（#417）。プラグインが古い版で
/// 答えた場合も、そのまま使う（mcp-rsは古い版の項目も読める）
const PROTOCOL_VERSION: &str = LATEST_PROTOCOL_VERSION;

/// プラグインが答えてよい版。これ以外は、`notifications/initialized`を送る
/// 前に起動のエラーにする（仕様では、クライアントは切断すべき、#750）
const KNOWN_PLUGIN_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const RATE_LIMIT_CLIENT_ID: &str = "plugin-tool-calls";

/// 止めるときに、送っている途中のWordPressへの要求を待つ時間（#787）
const RELAY_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// プラグイン名を検証する。ツール名の前に付けるため、英小文字・数字・
/// `_`・`-`のみ。区切りと紛らわしい`__`は使えない。`_`で始まる・終わる
/// 名前も使えない（#543）: 例えば`fs_`のツール`fs___read`は、区切りの
/// `__`と合わせて`_`が3つ続き、別のプラグイン`fs`のツールの指定
/// （`tools = ["fs__*"]`）にも当たってしまう
pub fn validate_plugin_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_PLUGIN_NAME_LEN {
        return Err(format!(
            "plugin name must be 1 to {} characters",
            MAX_PLUGIN_NAME_LEN
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    {
        return Err(format!(
            "plugin name '{}' may only contain lowercase letters, digits, '_' and '-'",
            name
        ));
    }
    if name.contains(TOOL_NAME_SEPARATOR) {
        return Err(format!(
            "plugin name '{}' must not contain '{}'",
            name, TOOL_NAME_SEPARATOR
        ));
    }
    if name.starts_with('_') || name.ends_with('_') {
        return Err(format!(
            "plugin name '{}' must not start or end with '_'",
            name
        ));
    }
    Ok(())
}

/// MCPのツールの名前の長さの上限（2025-11-25の仕様の`SHOULD`）
const MAX_TOOL_NAME_LENGTH: usize = 128;

/// `tools/list`のツール（`raw`）が、tasks（2025-11-25）でしか呼べないか
/// （`execution.taskSupport`が`"required"`、#741）
fn requires_task(raw: &Value) -> bool {
    raw.pointer("/execution/taskSupport")
        .and_then(Value::as_str)
        == Some("required")
}

/// MCPのツールの名前の形か（#598）。英数字・`_`・`-`・`.`で、1〜128文字
/// （2025-11-25の仕様の`SHOULD`）。プラグインの名前を前に付けた名前で確かめる
fn is_valid_tool_name(name: &str) -> bool {
    (1..=MAX_TOOL_NAME_LENGTH).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// プラグインの設定を、起動せずに確かめる（`mcp-rs check`、#589）。
/// 起動するときと同じ確かめ方で、起動に使うコマンド（プロセスなら
/// `command`、コンテナなら`docker`等、Kubernetesなら`kubectl`等）を返す
pub fn launcher_program(config: &PluginConfig) -> Result<String, String> {
    validate_plugin_name(&config.name)?;
    match (&config.container, &config.kubernetes) {
        (Some(_), Some(_)) => Err("container and kubernetes cannot both be set".to_string()),
        (Some(container), None) => {
            // 起動するときと同じく、`env`の名前も確かめる（値は要らない。#697）
            let mut env_keys: Vec<&str> = config.env.keys().map(String::as_str).collect();
            env_keys.sort_unstable();
            container_launch(config, container, &env_keys, "check").map(|launch| launch.program)
        }
        (None, Some(kubernetes)) => {
            kubernetes::validate(config, kubernetes)?;
            Ok(kubernetes
                .kubectl_command
                .as_deref()
                .unwrap_or(kubernetes::DEFAULT_KUBECTL_COMMAND)
                .trim()
                .to_string())
        }
        (None, None) if config.command.trim().is_empty() => Err("command is empty".to_string()),
        (None, None) => Ok(config.command.clone()),
    }
}

/// 設定されたプラグインを起動する。起動できなかったプラグインは警告を
/// 出して飛ばし、本体の起動は続ける（そのプラグインのツールが使えない
/// だけにする）。ツール呼び出しは`audit_logger`に記録する（本体の他の
/// ハンドラーと同じものを渡す、#416）。
pub async fn start_plugins(
    configs: &[PluginConfig],
    audit_logger: Arc<AuditLogger>,
) -> Vec<(String, Arc<PluginHandler>)> {
    start_plugins_reporting_failures(configs, audit_logger)
        .await
        .0
}

/// `start_plugins`と同じ。起動できなかったプラグイン（名前、理由）も返す
/// （`mcp_rs_status`に出すため、#434）。
pub async fn start_plugins_reporting_failures(
    configs: &[PluginConfig],
    audit_logger: Arc<AuditLogger>,
) -> (Vec<(String, Arc<PluginHandler>)>, Vec<(String, String)>) {
    start_plugins_until(
        configs,
        audit_logger,
        &PluginSites::default(),
        std::future::pending(),
    )
    .await
}

/// `start_plugins_reporting_failures`と同じ。`stop`が終わったら（mcp-rsの
/// 終了の合図、#775）、起動の途中のプラグインをやめ、残りのプラグインは
/// 起動しない。やめたプラグインの子プロセスは止め、コンテナ・Kubernetesの
/// Job・Secretの後片付けを始める（起動の途中のfutureを落とすと、
/// `Connection`・`CleanupOnDrop`の破棄で始まる。終わるのは
/// `wait_for_cleanups`で待つ）。起動し終えたプラグインは返すので、呼ぶ側が
/// 止める（`McpServer::shutdown`）。
///
/// プラグインの起動（`start_timeout`の既定は30秒）を待ってから合図を見ると、
/// `docker stop`の猶予（既定は10秒）の内に後片付けを終えられないため
pub async fn start_plugins_until(
    configs: &[PluginConfig],
    audit_logger: Arc<AuditLogger>,
    sites: &PluginSites,
    stop: impl std::future::Future<Output = ()>,
) -> (Vec<(String, Arc<PluginHandler>)>, Vec<(String, String)>) {
    let mut stop = std::pin::pin!(stop);
    let mut started = Vec::new();
    let mut failed = Vec::new();
    let mut seen = HashSet::new();
    for config in configs {
        if !config.enabled.unwrap_or(true) {
            info!("Plugin '{}' is disabled", config.name);
            continue;
        }
        if !seen.insert(config.name.clone()) {
            warn!(
                "Plugin '{}' is not started: another plugin has the same name",
                config.name
            );
            failed.push((
                config.name.clone(),
                "another plugin has the same name".to_string(),
            ));
            continue;
        }
        // 未検証のプラグインを隔離せずに動かすことを、起動のたびに知らせる（#844）
        if let Some(warning) = unisolated_warning(config) {
            warn!("Plugin '{}': {}", config.name, warning);
        }
        if let Some(warning) = site_writes_warning(config) {
            warn!("Plugin '{}': {}", config.name, warning);
        }
        let start = PluginHandler::start_with_sites(config, audit_logger.clone(), sites);
        // 既に合図を受けていれば、起動しない
        let result = tokio::select! {
            biased;
            () = &mut stop => None,
            result = start => Some(result),
        };
        let Some(result) = result else {
            warn!(
                "Plugin '{}' was not started: mcp-rs is shutting down",
                config.name
            );
            failed.push((config.name.clone(), "mcp-rs is shutting down".to_string()));
            break;
        };
        match result {
            Ok(handler) => {
                // `started with N tools`は文書に書いた形。後ろに信頼度等を足す（#844）
                info!(
                    "Plugin '{}' started with {}",
                    config.name,
                    handler.summary()
                );
                started.push((config.name.clone(), Arc::new(handler)));
            }
            Err(e) => {
                warn!("Plugin '{}' is not available: {}", config.name, e);
                failed.push((config.name.clone(), e));
            }
        }
    }
    (started, failed)
}

/// 未検証のプラグインを、隔離せずに子プロセスで動かすときの注意（#844）。
/// それ以外は`None`
pub fn unisolated_warning(config: &PluginConfig) -> Option<String> {
    let trust = PluginTrust::of_config(config);
    (trust.is_unverified() && config.container.is_none() && config.kubernetes.is_none()).then(|| {
        format!(
            "the plugin is {} and runs as a process, without isolation: it can do anything the user running mcp-rs can (read and change files, use the network). Prefer running it in a container ([plugins.container])",
            trust.label()
        )
    })
}

/// プラグインに、`wordpress_sites`・`api_sites`のサイトへ`GET`以外を送らせるか
/// （#844）。信頼の一覧で許したもの（公式と、審査で許したコミュニティ）と、
/// 設定に`allow_site_writes = true`を書いたものだけ
pub fn allows_site_writes(config: &PluginConfig) -> bool {
    crate::plugin_trust::listed_site_writes(config) || config.allow_site_writes == Some(true)
}

/// 信頼の一覧で許していないプラグインに、`allow_site_writes = true`でサイトの
/// 変更を許したときの注意（#844）。それ以外は`None`
pub fn site_writes_warning(config: &PluginConfig) -> Option<String> {
    let trust = PluginTrust::of_config(config);
    let has_sites = !config.wordpress_sites.is_empty() || !config.api_sites.is_empty();
    let opted_in =
        !crate::plugin_trust::listed_site_writes(config) && config.allow_site_writes == Some(true);
    (has_sites && opted_in).then(|| {
        format!(
            "the plugin is {} and allow_site_writes = true lets it create, change and delete what the account of its sites (wordpress_sites, api_sites) can, with mcp-rs's credentials",
            trust.label()
        )
    })
}

/// プラグインが`initialize`で返した`serverInfo`の、表示に使う文字列（#844）。
/// 名前（`title`があればそれ）・版・`websiteUrl`。プラグインが決める値なので、
/// 制御文字を除き、渡した秘密の値（`secrets`）を伏せてから、長さを切る（切った
/// 後では、値の一部が残るため。PR #921のレビュー）。URLはhttp・httpsのものだけ
fn server_info_text(initialized: &Value, secrets: &[String]) -> Option<String> {
    let info = initialized.get("serverInfo")?;
    let printable = |text: &str| -> String { text.chars().filter(|c| !c.is_control()).collect() };
    // 秘密の値も、制御文字を除いた形で照合する。除いた文字列だけを伏せると、
    // 値に制御文字があるとき（`"begin\tvalue"`）に一致しない（PR #944のレビュー）。
    // URLは、解析の前に元の形でも伏せる
    let secrets: Vec<String> = secrets
        .iter()
        .flat_map(|secret| [secret.clone(), printable(secret)])
        .filter(|secret| !secret.is_empty())
        .collect();
    let field = |key: &str, max: usize| {
        info.get(key)
            .and_then(Value::as_str)
            .map(|text| truncate(redact_secrets(&printable(text), &secrets).trim(), max))
            .filter(|text| !text.is_empty())
    };
    let name = field("title", 80).or_else(|| field("name", 80))?;
    let mut text = format!("'{name}'");
    if let Some(version) = field("version", 40) {
        text.push_str(&format!(" {version}"));
    }
    let website = info
        .get("websiteUrl")
        .and_then(Value::as_str)
        .and_then(|url| url::Url::parse(redact_secrets(url, &secrets).trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"));
    if let Some(website) = website {
        let website = redact_secrets(website.as_str(), &secrets);
        text.push_str(&format!(" ({})", truncate(&website, 200)));
    }
    Some(text)
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_string(),
    }
}

/// プラグインのツールの結果（CallToolResult）から、仕様（2025-06-18・2025-11-25）で
/// 定義された項目だけを残す。クライアントと話している版に合わせて、さらに
/// 項目を除くのは`McpServer`（`call_tool_result_for_version`、#417）。
fn call_tool_result_for_client(plugin: &str, result: Value) -> Result<Value, McpError> {
    const KEPT_FIELDS: &[&str] = &["content", "structuredContent", "isError", "_meta"];

    let Value::Object(mut fields) = result else {
        return Err(McpError::ExternalApi(format!(
            "plugin '{}' returned an invalid tool result",
            plugin
        )));
    };
    fields.retain(|key, _| KEPT_FIELDS.contains(&key.as_str()));
    if !fields.get("content").is_some_and(Value::is_array) {
        return Err(McpError::ExternalApi(format!(
            "plugin '{}' returned a tool result without content",
            plugin
        )));
    }
    Ok(Value::Object(fields))
}

/// プラグイン1つ分の中継用ハンドラー
pub struct PluginHandler {
    name: String,
    connection: Mutex<Connection>,
    /// 名前空間付きのツール
    tools: Vec<Tool>,
    /// 名前空間付きのツール名 → プラグインでのツール名
    original_names: HashMap<String, String>,
    call_timeout: Duration,
    max_response_bytes: usize,
    rate_limiter: RateLimiter,
    audit_logger: Arc<AuditLogger>,
    /// 起動の仕方（`process`・`container`・`kubernetes`、#434の状態表示用）
    runtime: &'static str,
    /// ツールの「読み取りだけ」の印を、`@read_only`に使うか（#595）
    trust_annotations: bool,
    /// 信頼度（#844）
    trust: PluginTrust,
    /// プラグインが`initialize`で名乗った名前・版・URL（#844。表示用。
    /// プラグインの自己申告なので、信頼度には使わない）
    server: Option<String>,
    /// mcp-rsの終了で`true`にする（#673）。処理中の呼び出しをやめさせ、
    /// 接続のロックを空けて、子プロセス・コンテナを止められるようにする
    shutting_down: tokio::sync::watch::Sender<bool>,
}

impl PluginHandler {
    /// 子プロセス（またはコンテナ）を起動し、`initialize`・`tools/list`
    /// まで行う。監査ログはメモリにだけ残す（ファイルに書くには
    /// `start_with_audit_logger`）。
    pub async fn start(config: &PluginConfig) -> Result<Self, String> {
        Self::start_with_audit_logger(config, Arc::new(AuditLogger::with_defaults())).await
    }

    /// `start`と同じ。ツール呼び出しを`audit_logger`に記録する。
    pub async fn start_with_audit_logger(
        config: &PluginConfig,
        audit_logger: Arc<AuditLogger>,
    ) -> Result<Self, String> {
        Self::start_with_sites(config, audit_logger, &PluginSites::default()).await
    }

    /// `start_with_audit_logger`と同じ。`wordpress_sites`は、`sites`
    /// （本体で使っているWordPressのサイト）から選ぶ（#787）
    pub async fn start_with_sites(
        config: &PluginConfig,
        audit_logger: Arc<AuditLogger>,
        sites: &PluginSites,
    ) -> Result<Self, String> {
        validate_plugin_name(&config.name)?;
        if config.container.is_some() && config.kubernetes.is_some() {
            return Err("container and kubernetes cannot both be set".to_string());
        }
        if config.container.is_none()
            && config.kubernetes.is_none()
            && config.command.trim().is_empty()
        {
            return Err("command is empty".to_string());
        }
        let result = Self::start_inner(config, audit_logger, sites).await;
        result.map_err(|e| {
            if config.container.is_some() {
                format!(
                    "{} (docker's own message, if any, is in the log lines starting with \"[plugin {}]\". The image must be pulled beforehand with `docker pull`)",
                    e, config.name
                )
            } else if config.kubernetes.is_some() {
                format!(
                    "{} (kubectl's own message, if any, is in the log lines starting with \"[plugin {}]\")",
                    e, config.name
                )
            } else {
                e
            }
        })
    }

    async fn start_inner(
        config: &PluginConfig,
        audit_logger: Arc<AuditLogger>,
        sites: &PluginSites,
    ) -> Result<Self, String> {
        let call_timeout = Duration::from_secs(
            config
                .call_timeout_seconds
                .unwrap_or(DEFAULT_CALL_TIMEOUT_SECS),
        );
        let max_response_bytes = config
            .max_response_bytes
            .unwrap_or(DEFAULT_MAX_RESPONSE_BYTES);

        let mut env = plugin_env(config)?;
        // プラグインの標準エラーで伏せる値（#861）。本体が足すサイトの名前は
        // 秘密ではないので、足す前の値から作る。`env`に無い名前は、資格情報
        // ストアの項目から読んだ値なので、短くても伏せる。`args`の値も伏せる
        // （#909）
        let secrets = secrets_to_redact(
            &env,
            |name| !config.env.keys().any(|key| same_env_name(key, name)),
            &config.args,
        );
        // `wordpress_sites`（#787）・`api_sites`（#841）。資格情報は渡さず、
        // 使えるサイトの名前だけを知らせる
        let mut relays: Vec<Arc<dyn SiteRelay>> = Vec::new();
        let mut sites_env = Vec::new();
        if let Some(wordpress) =
            wordpress::PluginWordPress::for_plugin(config, &sites.wordpress, audit_logger.clone())?
        {
            sites_env.push((wordpress::SITES_ENV_VAR, wordpress.site_names()));
            relays.push(wordpress);
        }
        if let Some(api) =
            api_sites::PluginApi::for_plugin(config, &sites.api, audit_logger.clone())?
        {
            sites_env.push((api_sites::SITES_ENV_VAR, api.site_names()));
            relays.push(api);
        }
        for (name, site_names) in sites_env {
            if env.iter().any(|(key, _)| same_env_name(key, name)) {
                return Err(reserved_sites_env_error(name));
            }
            env.push((name.to_string(), site_names.join(",")));
        }
        env.sort();
        let mut cleanup = None;
        // `network = "allowlist"`の中継のプロキシ（#615）
        let mut egress_proxy = None;
        let mut start_timeout = call_timeout;
        let mut command = match (&config.container, &config.kubernetes) {
            (None, Some(kubernetes)) => {
                let prepared = kubernetes::prepare(config, kubernetes, &env).await?;
                start_timeout = prepared.start_timeout;
                cleanup = Some(prepared.cleanup);
                prepared.command
            }
            (None, None) => {
                let mut command = Command::new(&config.command);
                command.args(&config.args).env_clear();
                for key in INHERITED_ENV_VARS {
                    if let Ok(value) = std::env::var(key) {
                        command.env(key, value);
                    }
                }
                command.envs(env);
                if let Some(dir) = &config.working_dir {
                    command.current_dir(dir);
                }
                command
            }
            (Some(container), _) => {
                let env_keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
                let instance = uuid::Uuid::new_v4().simple().to_string();
                let launch = container_launch(config, container, &env_keys, &instance[..12])?;
                info!(
                    "Plugin '{}' runs in container '{}' (image '{}', network '{}')",
                    config.name,
                    launch.container_name,
                    container.image.trim(),
                    container
                        .network
                        .as_deref()
                        .unwrap_or(DEFAULT_CONTAINER_NETWORK)
                );
                let docker_env = docker_cli_env();
                if let Some(egress) = &launch.egress {
                    // 内部のネットワーク・プロキシ・プラグインのコンテナを、まとめて
                    // 消す。用意の途中で失敗・中断しても残さない（#615）
                    // 1つずつ消す（PR #828のレビュー。1つのコマンドでまとめて消すと、
                    // 既に消えたものの「無い」の文面で、ほかの本当の失敗を見落とす）。
                    // 前が失敗しても、続けて実行する
                    let step = |args: &[&str], then: Option<Box<Cleanup>>| Cleanup {
                        program: launch.program.clone(),
                        args: args.iter().map(|arg| arg.to_string()).collect(),
                        env: docker_env.clone(),
                        ignore_already_removed: true,
                        then,
                    };
                    let networks = step(
                        &["network", "rm", &egress.network],
                        Some(Box::new(step(
                            &["network", "rm", &egress.outside_network],
                            None,
                        ))),
                    );
                    let proxy = step(&["rm", "-f", &egress.proxy_name], Some(Box::new(networks)));
                    let guard = CleanupOnDrop::new(step(
                        &["rm", "-f", &launch.container_name],
                        Some(Box::new(proxy)),
                    ));
                    info!(
                        "Plugin '{}' can reach only {} (network '{}', through the egress proxy '{}')",
                        config.name,
                        container.allowed_hosts.as_deref().unwrap_or_default().join(", "),
                        egress.network,
                        egress.proxy_name
                    );
                    // ネットワークを作るところから、待ち受けを始めるまでの全体に
                    // 期限を付ける（PR #828のレビュー。`docker network create`が
                    // 返らないと、起動が止まったままになる）。期限切れでは、
                    // プロキシの子プロセスを止め、`guard`が後片付けを始める
                    egress_proxy = Some(
                        tokio::time::timeout(
                            start_timeout,
                            start_egress_proxy(
                                &config.name,
                                &launch.program,
                                &docker_env,
                                egress,
                                start_timeout,
                            ),
                        )
                        .await
                        .map_err(|_| {
                            format!(
                                "the egress proxy did not start within {} seconds",
                                start_timeout.as_secs()
                            )
                        })??,
                    );
                    cleanup = Some(guard.disarm());
                }
                let mut command = Command::new(&launch.program);
                command
                    .args(&launch.args)
                    .env_clear()
                    .envs(docker_env.clone())
                    // `--env=NAME`の値は、dockerコマンドの環境変数から渡る
                    .envs(env);
                if cleanup.is_none() {
                    cleanup = Some(Cleanup {
                        program: launch.program,
                        args: vec!["rm".into(), "-f".into(), launch.container_name],
                        env: docker_env,
                        ignore_already_removed: true,
                        then: None,
                    });
                }
                command
            }
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            // コンソールウィンドウを開かない（CREATE_NO_WINDOW）
            command.creation_flags(0x0800_0000);
        }

        let program = command
            .as_std()
            .get_program()
            .to_string_lossy()
            .into_owned();
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                // Kubernetesでは、Job等を作った後に失敗しうる
                if let Some(cleanup) = cleanup {
                    cleanup.run();
                }
                return Err(format!("could not start '{}': {}", program, e));
            }
        };
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            if let Some(cleanup) = cleanup {
                cleanup.run();
            }
            return Err("could not open the plugin's standard input/output".to_string());
        };
        let stderr_tail = spawn_stderr_logger(config.name.clone(), stderr, secrets.clone());

        let mut connection = Connection {
            plugin: config.name.clone(),
            child,
            stdin,
            stdout: BufReader::new(stdout),
            line: Vec::new(),
            discarding: false,
            next_id: 1,
            stopped: None,
            failed: false,
            // 起動に失敗して`connection`を破棄するときも、コンテナ・Jobを消す
            cleanup,
            started: false,
            egress_proxy,
            relays,
            read_only_call: false,
            site_writes: allows_site_writes(config),
            stderr_tail,
        };

        let (raw_tools, server) = match tokio::time::timeout(
            start_timeout,
            Self::handshake(&mut connection, max_response_bytes, &secrets),
        )
        .await
        {
            Ok(Ok(answer)) => {
                connection.started = true;
                answer
            }
            Ok(Err(e)) => {
                connection.kill();
                return Err(e.to_string());
            }
            Err(_) => {
                connection.kill();
                return Err(format!(
                    "the plugin did not finish starting within {} seconds",
                    start_timeout.as_secs()
                ));
            }
        };

        let mut tools = Vec::new();
        let mut original_names = HashMap::new();
        for raw in raw_tools {
            let Some(original) = raw.get("name").and_then(Value::as_str) else {
                warn!(
                    "Plugin '{}' listed a tool without a name (ignored)",
                    config.name
                );
                continue;
            };
            let name = format!("{}{}{}", config.name, TOOL_NAME_SEPARATOR, original);
            // MCPのツールの名前の形（#598）。空白・制御文字・`*`等の入った
            // 名前は、ログ・監査ログ・ツールの制限の名前の指定を乱すので使わない
            if !is_valid_tool_name(&name) {
                warn!(
                    "Plugin '{}' listed tool {:?}, whose name is not a valid MCP tool name (letters, digits, '_', '-' and '.', at most {} characters with the plugin name) (ignored)",
                    config.name,
                    original.chars().take(80).collect::<String>(),
                    MAX_TOOL_NAME_LENGTH
                );
                continue;
            }
            if original_names.contains_key(&name) {
                warn!(
                    "Plugin '{}' listed tool '{}' twice (ignored the second)",
                    config.name, original
                );
                continue;
            }
            // tasks（2025-11-25）でしか呼べないツールは、使えない（#741）。
            // mcp-rsはtasksを実装しておらず、`task`無しの`tools/call`は断られる
            if requires_task(&raw) {
                warn!(
                    "Plugin '{}' listed tool '{}', which can only be called as a task (execution.taskSupport = \"required\"); mcp-rs does not support tasks (ignored)",
                    config.name, original
                );
                continue;
            }
            let description = raw.get("description").and_then(Value::as_str).unwrap_or("");
            tools.push(Tool {
                name: name.clone(),
                // どのプラグインのツールかを、AIと利用者が見分けられるようにする
                description: format!("[plugin: {}] {}", config.name, description)
                    .trim_end()
                    .to_string(),
                input_schema: raw
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object" })),
                // 新しい版の項目（#417）。クライアントと話している版に
                // 無い項目は、`McpServer`が除く
                title: raw.get("title").and_then(Value::as_str).map(str::to_string),
                output_schema: raw.get("outputSchema").filter(|v| v.is_object()).cloned(),
                annotations: raw
                    .get("annotations")
                    .and_then(|v| serde_json::from_value::<ToolAnnotations>(v.clone()).ok()),
            });
            original_names.insert(name, original.to_string());
        }

        Ok(Self {
            name: config.name.clone(),
            connection: Mutex::new(connection),
            tools,
            original_names,
            call_timeout,
            max_response_bytes,
            rate_limiter: RateLimiter::new(config.rate_limit.clone().unwrap_or_default()),
            audit_logger,
            trust_annotations: config.trust_annotations.unwrap_or(false),
            trust: PluginTrust::of_config(config),
            server,
            shutting_down: tokio::sync::watch::channel(false).0,
            runtime: if config.container.is_some() {
                "container"
            } else if config.kubernetes.is_some() {
                "kubernetes"
            } else {
                "process"
            },
        })
    }

    async fn handshake(
        connection: &mut Connection,
        max_bytes: usize,
        secrets: &[String],
    ) -> Result<(Vec<Value>, Option<String>), McpError> {
        // `wordpress_sites`・`api_sites`があれば、使えるサイトを知らせる
        // （#787・#841）
        let experimental: serde_json::Map<String, Value> = connection
            .relays
            .iter()
            .map(|relay| {
                let (name, value) = relay.capability();
                (name.to_string(), value)
            })
            .collect();
        let capabilities = if experimental.is_empty() {
            json!({})
        } else {
            json!({ "experimental": experimental })
        };
        let initialized = connection
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": capabilities,
                    "clientInfo": {
                        "name": "mcp-rs",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                max_bytes,
            )
            .await?;
        let version = initialized
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("");
        // 知らない版なら、`notifications/initialized`を送る前にやめる（#750）
        if !KNOWN_PLUGIN_PROTOCOL_VERSIONS.contains(&version) {
            return Err(McpError::ExternalApi(format!(
                "plugin '{}' answered with MCP protocol version '{}', which mcp-rs does not support (supported: {})",
                connection.plugin,
                truncate(&redact_secrets(version, secrets), 64),
                KNOWN_PLUGIN_PROTOCOL_VERSIONS.join(", ")
            )));
        }
        debug!(
            "Plugin '{}' uses MCP protocol version {}",
            connection.plugin, version
        );
        let server = server_info_text(&initialized, secrets);
        connection.notify("notifications/initialized").await?;

        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_LIST_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let result = connection.request("tools/list", params, max_bytes).await?;
            if let Some(page) = result.get("tools").and_then(Value::as_array) {
                tools.extend(page.iter().cloned());
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_string);
            if cursor.is_none() {
                return Ok((tools, server));
            }
        }
        warn!(
            "Plugin '{}' returned more than {} pages of tools; the rest are ignored",
            connection.plugin, MAX_TOOL_LIST_PAGES
        );
        Ok((tools, server))
    }

    async fn audit_tool_call(
        &self,
        tool_name: &str,
        result: &Result<Value, McpError>,
        started: std::time::Instant,
    ) {
        // 子プロセスが`isError: true`の結果を返したときも、失敗として記録する
        // （#750）。中継する結果は変えない
        let tool_error = result
            .as_ref()
            .is_ok_and(|value| value.get("isError") == Some(&Value::Bool(true)));
        let success = result.is_ok() && !tool_error;
        // STDIOで取り消した呼び出し（#766）。プラグインは処理を続けているか
        // もしれないので、失敗ではなく取り消しとして残す
        let cancelled =
            matches!(result, Err(McpError::Other(message)) if message == PLUGIN_CALL_CANCELLED);
        let status = if success {
            "SUCCESS"
        } else if cancelled {
            "CANCELLED"
        } else {
            "FAILURE"
        };
        let mut entry = AuditLogEntry::new(
            if success {
                AuditLevel::Info
            } else if cancelled {
                AuditLevel::Warning
            } else {
                AuditLevel::Error
            },
            AuditCategory::DataAccess,
            format!("Plugin tool call: {} - {}", tool_name, status),
        )
        .with_action(format!("plugin:{}", self.name), tool_name.to_string())
        .with_result(status.to_string());
        if let Err(e) = result {
            entry = entry.add_metadata("error".to_string(), e.to_string());
        } else if tool_error {
            entry = entry.add_metadata(
                "error".to_string(),
                "the tool returned a result with isError: true".to_string(),
            );
        }
        // 呼び出し元と所要時間（#55）
        let entry = crate::mcp::audit_tool_call_context(entry, started);
        if let Err(e) = self.audit_logger.log(entry).await {
            warn!("Failed to write audit log entry for {}: {}", tool_name, e);
        }
    }

    async fn forward_tool_call(
        &self,
        original: &str,
        read_only: bool,
        arguments: Option<HashMap<String, Value>>,
    ) -> Result<Value, McpError> {
        let params = json!({
            "name": original,
            "arguments": arguments.unwrap_or_default()
        });
        let mut shutting_down = self.shutting_down.subscribe();
        // STDIOの取り消し（#766）。HTTP等では`None`
        let mut cancel = crate::mcp::call_cancellation();
        let call = tokio::time::timeout(self.call_timeout, async {
            // 前の呼び出しを待つ間に取り消されたら、送らずにやめる
            let mut connection = match cancel.as_mut() {
                Some(cancel) => tokio::select! {
                    biased;
                    connection = self.connection.lock() => connection,
                    _ = cancel.cancelled() => return Err(plugin_call_cancelled()),
                },
                None => self.connection.lock().await,
            };
            connection.read_only_call = read_only;
            connection
                .request_cancellable(
                    "tools/call",
                    params,
                    self.max_response_bytes,
                    cancel.as_mut(),
                )
                .await
        });
        // mcp-rsの終了では、応答を待たずにやめる（#673）。待っている間は
        // 接続がロックされ、`shutdown`がプラグインを止められないため
        let result = tokio::select! {
            biased;
            _ = shutting_down.wait_for(|stopping| *stopping) => {
                Err(self.shutting_down_error())
            }
            result = call => result.unwrap_or_else(|_| {
                // 期限の直前にプラグインとの通信が切れ、その理由を集めている
                // 間に期限が来た。期限切れではなく、止まったことを返す（#910）
                if let Ok(connection) = self.connection.try_lock() {
                    if let Some(reason) = connection.stopped.as_ref().filter(|_| connection.failed) {
                        return Err(connection.not_running_error(reason));
                    }
                }
                Err(McpError::ExternalApi(format!(
                    "plugin '{}' did not respond within {} seconds",
                    self.name,
                    self.call_timeout.as_secs()
                )))
            }),
        }?;

        call_tool_result_for_client(&self.name, result)
    }

    fn shutting_down_error(&self) -> McpError {
        McpError::ExternalApi(format!(
            "plugin '{}' was stopped because mcp-rs is shutting down",
            self.name
        ))
    }

    /// 起動のログ・`mcp-rs check`に出す要約（#844）。ツールの数・動かし方・
    /// 信頼度・プラグインが名乗った名前
    pub(crate) fn summary(&self) -> String {
        let mut text = format!(
            "{} tools, {}, {}",
            self.tools.len(),
            self.runtime,
            self.trust.label()
        );
        if let Some(server) = &self.server {
            text.push_str(&format!("; it calls itself {server}"));
        }
        text
    }

    #[cfg(test)]
    fn audit_logger(&self) -> &AuditLogger {
        &self.audit_logger
    }
}

#[async_trait]
impl McpHandler for PluginHandler {
    async fn initialize(&self, _params: InitializeParams) -> Result<Value, McpError> {
        // プラグインとのinitializeは起動時に済ませている
        Ok(json!({}))
    }

    async fn list_tools(&self) -> Result<Vec<Tool>, McpError> {
        // 異常終了した後も一覧には残し、呼び出し時に理由を返す
        Ok(self.tools.clone())
    }

    fn trusts_read_only_hints(&self) -> bool {
        self.trust_annotations
    }

    async fn call_tool(&self, params: ToolCallParams) -> Result<Value, McpError> {
        // STDIOの取り消し（`notifications/cancelled`）で、途中で止めさせない
        // （PR #765のレビュー）。送信の途中で止めると、`WriteInProgress`が
        // 接続ごと止め、監査ログも残らない。取り消しは、止めずに知らせを
        // 受ける（#766）: まだ送っていなければ送らず、送り終えていれば、
        // プラグインに`notifications/cancelled`を伝えて、応答を待たずに
        // 終える。どちらも監査ログに残す
        if !crate::mcp::keep_call_from_being_aborted() {
            return Err(McpError::Other(
                "the tool call was cancelled before it started".to_string(),
            ));
        }
        let started = std::time::Instant::now();
        let Some(original) = self.original_names.get(&params.name) else {
            return Err(McpError::ToolNotFound(params.name));
        };

        let result = match self
            .rate_limiter
            .check_rate_limit(RATE_LIMIT_CLIENT_ID)
            .await
        {
            Err(e) => {
                warn!("Plugin '{}' tool call rate limited: {}", self.name, e);
                Err(McpError::Other(format!("Rate limit exceeded: {}", e)))
            }
            Ok(_) => {
                // プラグインが「読み取りだけ」と印を付けたツール（#787）
                let read_only = self
                    .tools
                    .iter()
                    .find(|tool| tool.name == params.name)
                    .and_then(|tool| tool.annotations.as_ref())
                    .and_then(|annotations| annotations.read_only_hint)
                    == Some(true);
                self.forward_tool_call(original, read_only, params.arguments)
                    .await
            }
        };
        // プラグインのツールは何をするか本体には分からないため、すべて記録する
        self.audit_tool_call(&params.name, &result, started).await;
        result
    }

    async fn status(&self) -> Option<String> {
        // 呼び出しの最中は接続がロックされている。待たずに「動作中」とする
        let state = match self.connection.try_lock() {
            Ok(mut connection) => match &connection.stopped {
                Some(reason) => format!("stopped ({})", reason),
                None => match connection.child.try_wait() {
                    // 呼び出しの間に終わっていた。理由（終了コードと標準
                    // エラーの最後の行）を残し、ログにも書く（PR #899の
                    // レビュー）
                    Ok(Some(exit)) => {
                        let lines = connection
                            .stderr_tail
                            .last_lines(connection::EXIT_DETAILS_WAIT)
                            .await;
                        let reason = connection::describe_exit(Some(exit), &lines);
                        connection.stop(reason.clone());
                        format!("stopped ({})", reason)
                    }
                    _ => "running".to_string(),
                },
            },
            Err(_) => "running (a call is in progress)".to_string(),
        };
        let server = self
            .server
            .as_deref()
            .map(|server| format!("; it calls itself {server}"))
            .unwrap_or_default();
        Some(format!(
            "plugin '{}' ({}, {}): {}, {} tools{}",
            self.name,
            self.runtime,
            self.trust.label(),
            state,
            self.tools.len(),
            server
        ))
    }

    async fn is_running(&self) -> bool {
        // 呼び出しの最中は、動いているとする（`status`と同じ）
        match self.connection.try_lock() {
            Ok(mut connection) => {
                connection.stopped.is_none() && !matches!(connection.child.try_wait(), Ok(Some(_)))
            }
            Err(_) => true,
        }
    }

    async fn list_resources(&self) -> Result<Vec<Resource>, McpError> {
        // 段階1はツールのみ中継する
        Ok(Vec::new())
    }

    async fn read_resource(&self, params: ResourceReadParams) -> Result<Value, McpError> {
        Err(McpError::ResourceNotFound(params.uri))
    }

    async fn shutdown(&self) {
        // 処理中の呼び出しをやめさせてから、接続のロックを取る（#673）
        self.shutting_down.send_replace(true);
        let mut connection = self.connection.lock().await;
        if connection.stopped.is_none() {
            // 後片付け（`docker rm -f`等）は`Cleanup::run`が始め、終了は
            // `wait_for_cleanups`で待つ
            connection.kill();
            connection.stopped = Some("mcp-rs is shutting down".to_string());
        }
        let relays = connection.relays.clone();
        drop(connection);
        // 送り終えていないサイトへの要求を、監査ログに残すまで待つ
        // （#787・#841、PR #856のレビュー）
        futures::future::join_all(
            relays
                .iter()
                .map(|relay| relay.wait_until_idle(RELAY_SHUTDOWN_TIMEOUT)),
        )
        .await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::PluginKubernetesConfig;

    /// `path`にファイルを作るコマンド
    /// （このテストのバイナリを`test_touch_main`だけ動かす。シェルを通さない
    /// ので、パスに空白等があってもよい。PR #698のレビュー）
    pub(super) fn touch_cleanup(path: &std::path::Path) -> Cleanup {
        Cleanup {
            program: std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            args: vec![
                "--exact".to_string(),
                "plugin_proxy::tests::test_touch_main".to_string(),
                "--ignored".to_string(),
                "--test-threads=1".to_string(),
            ],
            env: vec![(
                TEST_TOUCH_ENV.to_string(),
                path.to_string_lossy().into_owned(),
            )],
            ignore_already_removed: false,
            then: None,
        }
    }

    pub(super) const TEST_TOUCH_ENV: &str = "MCP_RS_TEST_TOUCH";

    /// `touch_cleanup`から動かすとき（`MCP_RS_TEST_TOUCH`があるとき）だけ、
    /// そのパスのファイルに1行足す（何回動いたかを数えられる）
    #[test]
    #[ignore]
    fn test_touch_main() {
        use std::io::Write as _;
        if let Some(path) = std::env::var_os(TEST_TOUCH_ENV) {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            file.write_all(b"ran\n").unwrap();
        }
    }

    /// ファイルの行数（無ければ0）
    pub(super) fn count_lines(path: &std::path::Path) -> usize {
        std::fs::read_to_string(path)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    /// ファイルが`lines`行になるまで、最長10秒待つ
    pub(super) fn wait_for_lines(path: &std::path::Path, lines: usize) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if count_lines(path) >= lines {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        count_lines(path) >= lines
    }

    /// 終了コードを返すコマンド（Windowsでは`cmd /c exit N`）
    pub(super) fn exit_cleanup(code: u8) -> Cleanup {
        #[cfg(windows)]
        let (program, args) = ("cmd", vec!["/c".to_string(), format!("exit {}", code)]);
        #[cfg(not(windows))]
        let (program, args) = ("sh", vec!["-c".to_string(), format!("exit {}", code)]);
        Cleanup {
            program: program.to_string(),
            args,
            env: Vec::new(),
            ignore_already_removed: false,
            then: None,
        }
    }

    pub(super) const TEST_PLUGIN_ENV: &str = "MCP_RS_TEST_PLUGIN";

    /// テスト用のプラグインが`initialize`で答える版（省略時は`PROTOCOL_VERSION`）
    pub(super) const TEST_PLUGIN_VERSION_ENV: &str = "MCP_RS_TEST_PLUGIN_VERSION";

    /// テスト用のプラグインが`initialize`に答えるまで待つミリ秒（#775）
    pub(super) const TEST_PLUGIN_START_DELAY_ENV: &str = "MCP_RS_TEST_PLUGIN_START_DELAY_MS";

    /// テスト用のプラグインが`initialize`の最中に、`mcp-rs/wordpress/request`を
    /// 送る（#787。ツールの呼び出しの外では断られること）
    pub(super) const TEST_PLUGIN_WP_INIT_ENV: &str = "MCP_RS_TEST_PLUGIN_WP_INIT";

    /// テスト用のプラグインが、`noisy`に「読み取りだけ」の印を付ける
    pub(super) const TEST_PLUGIN_NOISY_READ_ONLY_ENV: &str = "MCP_RS_TEST_PLUGIN_NOISY_READ_ONLY";

    /// テスト用のプラグインが、何も答えずに標準エラーへ書いて終わる（#897）
    pub(super) const TEST_PLUGIN_EXIT_AT_START_ENV: &str = "MCP_RS_TEST_PLUGIN_EXIT_AT_START";

    /// テスト用のMCPサーバー。このテストバイナリ自身をプラグインとして
    /// 起動し、この関数だけを実行させる（`--exact`・`--ignored`）。通常の
    /// テスト実行では、環境変数が無いのですぐに終わる。
    #[test]
    #[ignore]
    fn test_plugin_server_main() {
        use std::io::{BufRead, Write};

        if std::env::var(TEST_PLUGIN_ENV).ok().as_deref() != Some("1") {
            return;
        }
        eprintln!("test plugin started");
        if std::env::var(TEST_PLUGIN_EXIT_AT_START_ENV).is_ok() {
            // 設定の誤りで止まるプラグイン（`server-filesystem`にフォルダーが無い等）
            eprintln!("Warning: cannot use the folder (token-value)");
            eprintln!("Error: None of the specified directories are accessible");
            std::process::exit(3);
        }
        let stdin = std::io::stdin();
        let mut lines = stdin.lock().lines();
        let mut out = std::io::stdout();
        // テストランナーが標準出力に書いた"test ... "の行を終わらせる
        // （終わらせないと、最初の応答が同じ行に続いてJSONとして読めない）
        out.write_all(b"\n").unwrap();
        out.flush().unwrap();
        let mut send = |value: Value| {
            let mut text = value.to_string();
            text.push('\n');
            out.write_all(text.as_bytes()).unwrap();
            out.flush().unwrap();
        };
        let text_result = |text: String| json!({ "content": [{ "type": "text", "text": text }] });

        // 受け取った`notifications/cancelled`の`requestId`（#766）
        let mut cancels: Vec<Value> = Vec::new();
        // `initialize`で受け取った`capabilities`と、その最中に送った
        // `mcp-rs/wordpress/request`への答え（#787）
        let mut init_capabilities = Value::Null;
        let mut init_reply = Value::Null;
        while let Some(Ok(line)) = lines.next() {
            let request: Value = serde_json::from_str(&line).unwrap();
            let Some(id) = request.get("id").cloned() else {
                if request["method"] == json!("notifications/cancelled") {
                    cancels.push(request["params"]["requestId"].clone());
                }
                continue; // 通知
            };
            let method = request["method"].as_str().unwrap_or("");
            let result = match method {
                "initialize" => {
                    if let Some(ms) = std::env::var(TEST_PLUGIN_START_DELAY_ENV)
                        .ok()
                        .and_then(|ms| ms.parse().ok())
                    {
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                    init_capabilities = request["params"]["capabilities"].clone();
                    if std::env::var(TEST_PLUGIN_WP_INIT_ENV).is_ok() {
                        send(json!({
                            "jsonrpc": "2.0",
                            "id": "init-wp",
                            "method": "mcp-rs/wordpress/request",
                            "params": { "method": "GET", "path": "/wp-json/" }
                        }));
                        init_reply = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
                    }
                    json!({
                    // 知らない版で答えるプラグインのテスト（#750）
                    "protocolVersion": std::env::var(TEST_PLUGIN_VERSION_ENV)
                        .unwrap_or_else(|_| PROTOCOL_VERSION.to_string()),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "test-plugin", "version": "1.0.0" }
                    })
                }
                "tools/list" => {
                    let tool = |name: &str| {
                        let mut tool = json!({
                            "name": name,
                            "description": format!("{} tool", name),
                            "inputSchema": { "type": "object" }
                        });
                        if name == "noisy" && std::env::var(TEST_PLUGIN_NOISY_READ_ONLY_ENV).is_ok()
                        {
                            tool["annotations"] = json!({ "readOnlyHint": true });
                        }
                        if name == "echo" {
                            // 新しい版（2025-06-18）の項目
                            tool["title"] = json!("Echo");
                            tool["outputSchema"] = json!({ "type": "object" });
                            tool["annotations"] = json!({ "readOnlyHint": true });
                        }
                        tool
                    };
                    // ページ分けを確かめるため、2ページに分ける
                    if request["params"]["cursor"] == json!("page2") {
                        json!({ "tools": [
                            tool("big"),
                            tool("exit"),
                            tool("noisy"),
                            tool("fail"),
                            tool("toolerror"),
                            tool("slowbig"),
                            tool("raw"),
                            tool("cancels")
                        ] })
                    } else {
                        json!({
                            "tools": [tool("echo"), tool("env"), tool("sleep")],
                            "nextCursor": "page2"
                        })
                    }
                }
                "tools/call" => {
                    let args = &request["params"]["arguments"];
                    match request["params"]["name"].as_str().unwrap_or("") {
                        "echo" => {
                            // 新しい仕様のサーバーと同じく、structuredContentも返す
                            let text = args["text"].as_str().unwrap_or("").to_string();
                            json!({
                                "content": [{ "type": "text", "text": text }],
                                "structuredContent": { "content": text },
                                "isError": false,
                                "_meta": { "note": "kept" },
                                "somethingElse": 1
                            })
                        }
                        "env" => {
                            let mut keys: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
                            keys.sort();
                            text_result(keys.join(","))
                        }
                        "sleep" => {
                            let ms = args["ms"].as_u64().unwrap_or(0);
                            std::thread::sleep(Duration::from_millis(ms));
                            text_result("slept".to_string())
                        }
                        "big" => {
                            text_result("x".repeat(args["bytes"].as_u64().unwrap_or(0) as usize))
                        }
                        "exit" if args.get("after_reply").is_some() => {
                            // 答えてから、呼び出しの無い間に止まる（PR #899の
                            // レビュー）
                            eprintln!("Error: lost the connection to the database");
                            send(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": text_result("bye".to_string())
                            }));
                            std::process::exit(4)
                        }
                        // 出力だけを閉じ、プロセスは残る（#910）
                        "exit" if args.get("close_output").is_some() => {
                            std::thread::sleep(Duration::from_millis(300));
                            close_stdout();
                            std::thread::sleep(Duration::from_secs(60));
                            return;
                        }
                        "exit" => std::process::exit(3),
                        "cancels" => text_result(Value::Array(cancels.clone()).to_string()),
                        "toolerror" => json!({
                            "content": [{ "type": "text", "text": "tool failed" }],
                            "isError": true
                        }),
                        "slowbig" => {
                            // 期限の切れた後に届く、上限を超える応答（#750）
                            let ms = args["ms"].as_u64().unwrap_or(0);
                            std::thread::sleep(Duration::from_millis(ms));
                            text_result("x".repeat(args["bytes"].as_u64().unwrap_or(0) as usize))
                        }
                        "raw" => {
                            // 改行を除いてちょうど`bytes`バイトの応答を、LFか
                            // CRLFで終えて送る（#750）
                            let bytes = args["bytes"].as_u64().unwrap_or(0) as usize;
                            let line = |text: String| {
                                json!({ "jsonrpc": "2.0", "id": id, "result": text_result(text) })
                                    .to_string()
                            };
                            let padding = bytes.saturating_sub(line(String::new()).len());
                            let mut text = line("x".repeat(padding));
                            assert_eq!(text.len(), bytes);
                            text.push_str(if args["crlf"] == json!(true) {
                                "\r\n"
                            } else {
                                "\n"
                            });
                            let mut raw = std::io::stdout();
                            raw.write_all(text.as_bytes()).unwrap();
                            raw.flush().unwrap();
                            continue;
                        }
                        "fail" => {
                            send(json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32000, "message": "something went wrong" }
                            }));
                            continue;
                        }
                        "noisy" if args.get("wordpress").is_some() => {
                            // `mcp-rs/wordpress/request`を送り、答えをそのまま返す（#787）。
                            // `requestId`は、受け取った`tools/call`の`id`（#859）。
                            // `request_id_offset`で、ほかの呼び出しの`id`にする
                            // `relay_method`で、ほかの中継（`mcp-rs/api/request`、#841）に送る
                            let mut params = args["wordpress"].clone();
                            let offset = args["request_id_offset"].as_i64().unwrap_or(0);
                            params["requestId"] = json!(id.as_i64().unwrap() + offset);
                            let method = args["relay_method"]
                                .as_str()
                                .unwrap_or("mcp-rs/wordpress/request");
                            send(json!({
                                "jsonrpc": "2.0",
                                "id": "wp-1",
                                "method": method,
                                "params": params
                            }));
                            let reply: Value =
                                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
                            text_result(reply.to_string())
                        }
                        // 答えない（期限切れのまま残る呼び出し。PR #856のレビュー）
                        "noisy" if args.get("noanswer").is_some() => continue,
                        "noisy" if args.get("init").is_some() => text_result(
                            json!({ "capabilities": init_capabilities, "reply": init_reply })
                                .to_string(),
                        ),
                        "noisy" => {
                            // JSONでない行・通知・プラグインからのリクエストを
                            // 挟んでから応答する
                            {
                                let mut raw = std::io::stdout();
                                raw.write_all(b"this is not json\n").unwrap();
                                raw.flush().unwrap();
                            }
                            send(
                                json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": {} }),
                            );
                            send(
                                json!({ "jsonrpc": "2.0", "id": "srv-1", "method": "sampling/createMessage", "params": {} }),
                            );
                            let reply: Value =
                                serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
                            let ok = reply["id"] == json!("srv-1")
                                && reply["error"]["code"] == json!(-32601);
                            text_result(format!("noisy done, reply ok: {}", ok))
                        }
                        other => text_result(format!("unknown {}", other)),
                    }
                }
                _ => json!({}),
            };
            send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        }
    }

    /// テスト用のプラグイン（このテストのバイナリ）の設定。`mcp-rs check`の
    /// テスト（#589）でも使う
    pub(crate) fn test_plugin_config(name: &str) -> PluginConfig {
        let exe = std::env::current_exe().unwrap();
        let mut env = HashMap::new();
        env.insert(TEST_PLUGIN_ENV.to_string(), "1".to_string());
        // 書いた値のまま渡す（`${...}`は、v0.33.0で使えなくした。#866）
        env.insert("PLUGIN_TOKEN".to_string(), "token-value".to_string());
        PluginConfig {
            name: name.to_string(),
            command: exe.to_string_lossy().into_owned(),
            args: vec![
                "--exact".to_string(),
                "plugin_proxy::tests::test_plugin_server_main".to_string(),
                "--ignored".to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            env,
            keyring: None,
            working_dir: None,
            container: None,
            kubernetes: None,
            enabled: None,
            call_timeout_seconds: Some(10),
            max_response_bytes: Some(4096),
            rate_limit: None,
            trust_annotations: None,
            wordpress_sites: Vec::new(),
            api_sites: Vec::new(),
            allow_site_writes: None,
        }
    }

    pub(super) async fn call(
        handler: &PluginHandler,
        tool: &str,
        args: Value,
    ) -> Result<Value, McpError> {
        let arguments = args
            .as_object()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        handler
            .call_tool(ToolCallParams {
                name: tool.to_string(),
                arguments,
            })
            .await
    }

    pub(super) fn text(result: &Value) -> &str {
        result["content"][0]["text"].as_str().unwrap()
    }

    #[test]
    fn test_call_tool_result_for_client() {
        let filtered = call_tool_result_for_client(
            "p",
            json!({
                "content": [{ "type": "text", "text": "[FILE] test.txt" }],
                "structuredContent": { "content": "[FILE] test.txt" }
            }),
        )
        .unwrap();
        // structuredContentは残す（クライアントの版に合わせて除くのはMcpServer）
        assert_eq!(
            filtered,
            json!({
                "content": [{ "type": "text", "text": "[FILE] test.txt" }],
                "structuredContent": { "content": "[FILE] test.txt" }
            })
        );

        for invalid in [
            json!("text"),
            json!({}),
            json!({ "content": "not an array" }),
        ] {
            assert!(call_tool_result_for_client("p", invalid).is_err());
        }
    }

    #[test]
    fn test_validate_plugin_name() {
        for ok in ["example", "my-plugin", "tool_1", "a", "a-", "-a"] {
            assert!(validate_plugin_name(ok).is_ok(), "{}", ok);
        }
        for bad in [
            "",
            "Example",
            "my plugin",
            "a__b",
            // #543: `fs_`のツール`fs___read`は、`fs__*`にも当たる
            "fs_",
            "_fs",
            "_",
            "日本語",
            "a.b",
            &"a".repeat(65),
        ] {
            assert!(validate_plugin_name(bad).is_err(), "{}", bad);
        }
    }

    #[tokio::test]
    async fn test_plugin_tools_are_namespaced_and_calls_are_relayed() {
        let handler = PluginHandler::start(&test_plugin_config("demo"))
            .await
            .unwrap();

        // 2ページ分のツールが、名前空間付きで並ぶ
        let names: Vec<String> = handler
            .list_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            names,
            vec![
                "demo__echo",
                "demo__env",
                "demo__sleep",
                "demo__big",
                "demo__exit",
                "demo__noisy",
                "demo__fail",
                "demo__toolerror",
                "demo__slowbig",
                "demo__raw",
                "demo__cancels"
            ]
        );
        let tools = handler.list_tools().await.unwrap();
        assert_eq!(tools[0].description, "[plugin: demo] echo tool");
        // 新しい版の項目も中継する（#417）
        assert_eq!(tools[0].title.as_deref(), Some("Echo"));
        assert_eq!(tools[0].output_schema, Some(json!({ "type": "object" })));
        assert_eq!(
            tools[0].annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
        assert!(tools[1].annotations.is_none());

        let result = call(&handler, "demo__echo", json!({ "text": "hello" }))
            .await
            .unwrap();
        assert_eq!(text(&result), "hello");
        // CallToolResultの項目だけを返す（仕様に無い項目は除く）
        let mut keys: Vec<&String> = result.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["_meta", "content", "isError", "structuredContent"]
        );

        // プラグインのエラー応答は、ツールのエラーとして返す
        let error = call(&handler, "demo__fail", json!({})).await.unwrap_err();
        assert!(
            error.to_string().contains("something went wrong"),
            "{}",
            error
        );

        // 名前空間の無い名前・他のプラグインの名前は受け付けない
        assert!(matches!(
            call(&handler, "echo", json!({})).await,
            Err(McpError::ToolNotFound(_))
        ));

        // すべての呼び出しを監査ログに記録する
        let entries = handler.audit_logger().get_all_entries().await;
        assert_eq!(entries.len(), 2);
    }

    /// STDIOで取り消した呼び出しは、プラグインに、プロキシの`id`で
    /// `notifications/cancelled`を伝え、応答を待たずに終える（#766）。監査
    /// ログには`CANCELLED`と残る。後から届く応答は、次の呼び出しで読み飛ばす
    #[tokio::test]
    async fn test_cancelled_call_is_relayed_to_the_plugin() {
        let handler = PluginHandler::start(&test_plugin_config("cancel"))
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let (cancel, running) =
            crate::mcp::run_as_stdio_call(call(&handler, "cancel__sleep", json!({ "ms": 1500 })));
        let (result, ()) = tokio::join!(running, async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(cancel());
        });
        let error = result
            .expect("a plugin call is not aborted midway")
            .unwrap_err();
        assert!(error.to_string().contains(PLUGIN_CALL_CANCELLED), "{error}");
        // 応答（1.5秒後）を待たずに終わる
        assert!(started.elapsed() < Duration::from_millis(1200));

        // 次の呼び出しは、取り消した呼び出しの遅れた応答を読み飛ばす
        let result = call(&handler, "cancel__echo", json!({ "text": "after" }))
            .await
            .unwrap();
        assert_eq!(text(&result), "after");
        let result = call(&handler, "cancel__cancels", json!({})).await.unwrap();
        let cancels: Vec<Value> = serde_json::from_str(text(&result)).unwrap();
        // プロキシが割り当てた`id`（`initialize`・2ページの`tools/list`の後の
        // 4番目）。クライアントの`id`（`1`）ではない（PR #826のレビュー）
        assert_eq!(cancels, vec![json!(4)]);

        let entries = handler.audit_logger().get_all_entries().await;
        assert!(
            entries
                .iter()
                .any(|e| e.message == "Plugin tool call: cancel__sleep - CANCELLED"),
            "{:?}",
            entries.iter().map(|e| &e.message).collect::<Vec<_>>()
        );
    }

    /// 前の呼び出しを待っている間に取り消した呼び出しは、プラグインに送らない
    /// （#766）
    #[tokio::test]
    async fn test_call_cancelled_before_sending_is_not_sent() {
        let handler = PluginHandler::start(&test_plugin_config("queued"))
            .await
            .unwrap();
        let (cancel, waiting) =
            crate::mcp::run_as_stdio_call(call(&handler, "queued__echo", json!({ "text": "x" })));
        let (first, second, ()) = tokio::join!(
            call(&handler, "queued__sleep", json!({ "ms": 800 })),
            async {
                // 先の呼び出しが接続を使ってから、待ち始める
                tokio::time::sleep(Duration::from_millis(100)).await;
                waiting.await
            },
            async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert!(cancel());
            }
        );
        assert_eq!(text(&first.unwrap()), "slept");
        let error = second.unwrap().unwrap_err();
        assert!(error.to_string().contains(PLUGIN_CALL_CANCELLED), "{error}");
        let result = call(&handler, "queued__cancels", json!({})).await.unwrap();
        assert_eq!(text(&result), "[]");
    }

    #[tokio::test]
    async fn test_plugin_gets_only_configured_environment_variables() {
        let handler = PluginHandler::start(&test_plugin_config("envcheck"))
            .await
            .unwrap();
        let result = call(&handler, "envcheck__env", json!({})).await.unwrap();
        let mut keys: Vec<&str> = text(&result)
            .split(',')
            .filter(|k| !INHERITED_ENV_VARS.iter().any(|i| i.eq_ignore_ascii_case(k)))
            .collect();
        keys.sort();
        // 本体の環境変数（PATH等）は渡らず、設定したものだけが渡る
        assert_eq!(keys, vec![TEST_PLUGIN_ENV, "PLUGIN_TOKEN"]);
    }

    #[tokio::test]
    async fn test_noise_notifications_and_plugin_requests_are_handled() {
        let handler = PluginHandler::start(&test_plugin_config("noisy"))
            .await
            .unwrap();
        let result = call(&handler, "noisy__noisy", json!({})).await.unwrap();
        assert_eq!(text(&result), "noisy done, reply ok: true");
    }

    /// `wordpress_sites`のプラグイン（#787）。サイトの名前は`initialize`と
    /// 環境変数で知り、`mcp-rs/wordpress/request`は、ツールの呼び出しの最中
    /// だけ受け付ける。サイトの`/wp-json/`の外は、送らずに断る
    #[tokio::test]
    async fn test_wordpress_sites_are_relayed_only_during_a_tool_call() {
        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"\nusername = \"user\"\npassword = \"secret\"\nenabled = true\n",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![
            ("blog".to_string(), site.clone()),
            ("shop".to_string(), site),
        ]);
        let mut config = test_plugin_config("wp");
        config.wordpress_sites = vec!["shop".to_string()];
        config
            .env
            .insert(TEST_PLUGIN_WP_INIT_ENV.to_string(), "1".to_string());
        let audit_logger = Arc::new(AuditLogger::with_defaults());
        let handler = PluginHandler::start_with_sites(&config, audit_logger.clone(), &sites)
            .await
            .unwrap();

        // `initialize`で使えるサイトを知り、その最中に送った要求は断られる
        let result = call(&handler, "wp__noisy", json!({ "init": true }))
            .await
            .unwrap();
        let init: Value = serde_json::from_str(text(&result)).unwrap();
        assert_eq!(
            init["capabilities"],
            json!({ "experimental": { "mcp-rs/wordpress": { "sites": ["shop"] } } })
        );
        assert_eq!(init["reply"]["id"], json!("init-wp"));
        assert_eq!(init["reply"]["error"]["code"], json!(-32600), "{init}");

        // 環境変数でも、サイトの名前だけを知る（資格情報は渡さない）
        let result = call(&handler, "wp__env", json!({})).await.unwrap();
        let keys = text(&result);
        assert!(
            keys.split(',').any(|key| key == "MCP_RS_WORDPRESS_SITES"),
            "{keys}"
        );
        assert!(!keys.contains("PASSWORD"), "{keys}");

        // ツールの呼び出しの最中は、確かめてから送る。`/wp-json/`の外・
        // 使わせていないサイトは、送らずに断る
        for (request, expected) in [
            (
                json!({ "method": "GET", "path": "/wp-login.php" }),
                "path must start with /wp-json/",
            ),
            (
                json!({ "site": "blog", "method": "GET", "path": "/wp-json/" }),
                "cannot use the WordPress site 'blog'",
            ),
        ] {
            let result = call(&handler, "wp__noisy", json!({ "wordpress": request }))
                .await
                .unwrap();
            let reply: Value = serde_json::from_str(text(&result)).unwrap();
            assert_eq!(reply["id"], json!("wp-1"));
            assert_eq!(reply["error"]["code"], json!(-32602), "{reply}");
            let message = reply["error"]["message"].as_str().unwrap();
            assert!(message.contains(expected), "{message}");
        }
        handler.shutdown().await;
    }

    /// `api_sites`のプラグイン（#841）。WordPressのサイトと一緒に使え、
    /// `initialize`と環境変数で、それぞれのサイトの名前を知る。
    /// `mcp-rs/api/request`は、`path_prefix`の外・使わせていないサイトなら、
    /// 送らずに断る。読み取りだけの印のツールからは`GET`だけ
    #[tokio::test]
    async fn test_api_sites_are_relayed() {
        let store = api_sites::tests::store_with_key("blog", "https://example.microcms.io");
        let mut blog = api_sites::tests::site_config("https://example.microcms.io", "blog");
        blog.path_prefix = Some("/api/v1/".to_string());
        let api = api_sites::ApiSites::from_sites(
            &[
                ("blog", blog),
                (
                    "news",
                    api_sites::tests::site_config("https://example.microcms.io", "blog"),
                ),
            ],
            &store,
        );
        let mut wordpress: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"\nusername = \"user\"\npassword = \"secret\"\n",
        )
        .unwrap();
        wordpress.enabled = Some(true);
        let sites = PluginSites {
            wordpress: wordpress::WordPressSites::from_list(vec![("shop".to_string(), wordpress)]),
            api,
        };
        let mut config = test_plugin_config("cms");
        config.wordpress_sites = vec!["shop".to_string()];
        config.api_sites = vec!["blog".to_string()];
        config
            .env
            .insert(TEST_PLUGIN_WP_INIT_ENV.to_string(), "1".to_string());
        let handler = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .unwrap();

        let result = call(&handler, "cms__noisy", json!({ "init": true }))
            .await
            .unwrap();
        let init: Value = serde_json::from_str(text(&result)).unwrap();
        assert_eq!(
            init["capabilities"],
            json!({ "experimental": {
                "mcp-rs/wordpress": { "sites": ["shop"] },
                "mcp-rs/api": { "sites": ["blog"] }
            } })
        );
        let result = call(&handler, "cms__env", json!({})).await.unwrap();
        let keys = text(&result);
        assert!(
            keys.split(',').any(|key| key == "MCP_RS_API_SITES"),
            "{keys}"
        );

        for (request, expected) in [
            (
                json!({ "method": "GET", "path": "/admin/" }),
                "path must start with /api/v1/",
            ),
            (
                json!({ "site": "news", "method": "GET", "path": "/api/v1/x" }),
                "cannot use the API site 'news'",
            ),
            (
                json!({ "method": "GET", "path": "/api/v1/x", "headers": {} }),
                "unknown parameter 'headers'",
            ),
        ] {
            let result = call(
                &handler,
                "cms__noisy",
                json!({ "wordpress": request, "relay_method": "mcp-rs/api/request" }),
            )
            .await
            .unwrap();
            let reply: Value = serde_json::from_str(text(&result)).unwrap();
            assert_eq!(reply["error"]["code"], json!(-32602), "{reply}");
            let message = reply["error"]["message"].as_str().unwrap();
            assert!(message.contains(expected), "{message}");
        }
        handler.shutdown().await;
    }

    /// `api_sites`は、設定ファイルにあり、APIキーのあるサイトだけ。
    /// `MCP_RS_API_SITES`を`env`に書いたプラグインも起動しない（#841）
    #[tokio::test]
    async fn test_api_sites_must_be_configured() {
        let store = api_sites::tests::store_with_key("blog", "https://example.microcms.io");
        let api = api_sites::ApiSites::from_sites(
            &[(
                "blog",
                api_sites::tests::site_config("https://example.microcms.io", "blog"),
            )],
            &store,
        );
        let sites = PluginSites::from_api_sites(api);
        let mut config = test_plugin_config("cms");
        config.api_sites = vec!["shop".to_string()];
        let e = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .err()
        .unwrap();
        assert!(e.contains("api_sites: 'shop' is not in [api_sites]"), "{e}");
        assert!(check_api_sites(&config, &sites).is_err());

        config.api_sites = vec!["blog".to_string()];
        assert!(check_api_sites(&config, &sites).is_ok());
        config
            .env
            .insert("MCP_RS_API_SITES".to_string(), "other".to_string());
        let e = check_api_sites(&config, &sites).unwrap_err();
        assert!(
            e.contains("MCP_RS_API_SITES is set by mcp-rs for api_sites"),
            "{e}"
        );
        let e = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .err()
        .unwrap();
        assert!(e.contains("MCP_RS_API_SITES is set by mcp-rs"), "{e}");
    }

    /// プラグインの要求は、`requestId`が今のツール呼び出しのときだけ中継する
    /// （#859）。答えずに期限切れになった呼び出し（取り消しで応答を返さない
    /// プラグインと同じ）の後も、次の呼び出しの要求は中継し、前の呼び出しの
    /// `requestId`の要求は断る
    #[tokio::test]
    async fn test_wordpress_request_is_bound_to_its_call() {
        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"
username = \"user\"
password = \"secret\"
",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![("blog".to_string(), site)]);
        let mut config = test_plugin_config("wpbound");
        config.wordpress_sites = vec!["blog".to_string()];
        config.call_timeout_seconds = Some(1);
        let handler = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .unwrap();
        let error = call(&handler, "wpbound__noisy", json!({ "noanswer": true }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not respond"), "{error}");
        let reply = |result: Result<Value, McpError>| -> Value {
            serde_json::from_str(text(&result.unwrap())).unwrap()
        };
        let wordpress = json!({ "method": "GET", "path": "/wp-admin/" });
        // 今の呼び出しの`requestId`: 確かめに進む（`/wp-json/`の外なので断る）
        let checked = reply(
            call(
                &handler,
                "wpbound__noisy",
                json!({ "wordpress": wordpress }),
            )
            .await,
        );
        assert_eq!(checked["error"]["code"], json!(-32602), "{checked}");
        // 前の呼び出しの`requestId`: 中継しない
        let refused = reply(
            call(
                &handler,
                "wpbound__noisy",
                json!({ "wordpress": wordpress, "request_id_offset": -1 }),
            )
            .await,
        );
        assert_eq!(refused["error"]["code"], json!(-32600), "{refused}");
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains("requestId must be"), "{message}");
        handler.shutdown().await;
    }

    /// 「読み取りだけ」の印のツールからは、WordPressへ`GET`だけを送る
    /// （PR #856のレビュー）。`trust_annotations`を付けても同じ
    #[tokio::test]
    async fn test_read_only_tool_can_only_get() {
        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"\nusername = \"user\"\npassword = \"secret\"\n",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![("blog".to_string(), site)]);
        let mut config = test_plugin_config("wpro");
        config.wordpress_sites = vec!["blog".to_string()];
        config.trust_annotations = Some(true);
        config
            .env
            .insert(TEST_PLUGIN_NOISY_READ_ONLY_ENV.to_string(), "1".to_string());
        let handler = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .unwrap();
        let reply = |result: Result<Value, McpError>| -> Value {
            serde_json::from_str(text(&result.unwrap())).unwrap()
        };
        // `POST`は、送らずに断る
        let refused = reply(
            call(
                &handler,
                "wpro__noisy",
                json!({ "wordpress": { "method": "POST", "path": "/wp-json/wp/v2/posts", "body": {} } }),
            )
            .await,
        );
        assert_eq!(refused["error"]["code"], json!(-32600), "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("only GET"),
            "{refused}"
        );
        // `GET`は、確かめに進む（ここでは`/wp-json/`の外なので、確かめで断る）
        let checked = reply(
            call(
                &handler,
                "wpro__noisy",
                json!({ "wordpress": { "method": "GET", "path": "/wp-admin/" } }),
            )
            .await,
        );
        assert_eq!(checked["error"]["code"], json!(-32602), "{checked}");
        handler.shutdown().await;
    }

    /// 未検証のプラグインは、`allow_site_writes = true`が無ければ、サイトへ
    /// `GET`だけを送る（#844）
    #[tokio::test]
    async fn test_unverified_plugin_writes_need_allow_site_writes() {
        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"\nusername = \"user\"\npassword = \"secret\"\n",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![("blog".to_string(), site)]);
        let reply = |result: Result<Value, McpError>| -> Value {
            serde_json::from_str(text(&result.unwrap())).unwrap()
        };
        for allow in [None, Some(false), Some(true)] {
            let mut config = test_plugin_config("wpwrite");
            config.wordpress_sites = vec!["blog".to_string()];
            config.allow_site_writes = allow;
            let handler = PluginHandler::start_with_sites(
                &config,
                Arc::new(AuditLogger::with_defaults()),
                &sites,
            )
            .await
            .unwrap();
            // `/wp-json/`の外への`POST`: 許されていれば、確かめに進んで断る
            let result = reply(
                call(
                    &handler,
                    "wpwrite__noisy",
                    json!({ "wordpress": { "method": "POST", "path": "/wp-admin/", "body": {} } }),
                )
                .await,
            );
            let message = result["error"]["message"].as_str().unwrap_or_default();
            if allow == Some(true) {
                assert_eq!(result["error"]["code"], json!(-32602), "{result}");
                assert!(!message.contains("unverified"), "{result}");
            } else {
                assert_eq!(result["error"]["code"], json!(-32600), "{result}");
                assert!(message.contains("allow_site_writes = true"), "{result}");
            }
            // `GET`は、どれでも確かめに進む
            let checked = reply(
                call(
                    &handler,
                    "wpwrite__noisy",
                    json!({ "wordpress": { "method": "GET", "path": "/wp-admin/" } }),
                )
                .await,
            );
            assert_eq!(checked["error"]["code"], json!(-32602), "{checked}");
            handler.shutdown().await;
        }
    }

    /// 未検証のプラグインにサイトの変更を許したときだけ注意する（#844）
    #[test]
    fn test_site_writes_warning() {
        let mut config = test_plugin_config("p");
        config.allow_site_writes = Some(true);
        // サイトが無ければ、許しても何も変えられない
        assert_eq!(site_writes_warning(&config), None);
        config.api_sites = vec!["mastodon".to_string()];
        let warning = site_writes_warning(&config).unwrap();
        assert!(warning.contains("unverified"), "{warning}");
        assert!(warning.contains("allow_site_writes = true"), "{warning}");
        assert!(allows_site_writes(&config));
        config.allow_site_writes = None;
        assert_eq!(site_writes_warning(&config), None);
        assert!(!allows_site_writes(&config));
    }

    /// `wordpress_sites`の無いプラグインは、今までどおり、要求を断る（#787）
    #[tokio::test]
    async fn test_wordpress_request_without_sites_is_not_supported() {
        let handler = PluginHandler::start(&test_plugin_config("nowp"))
            .await
            .unwrap();
        let result = call(
            &handler,
            "nowp__noisy",
            json!({ "wordpress": { "method": "GET", "path": "/wp-json/" } }),
        )
        .await
        .unwrap();
        let reply: Value = serde_json::from_str(text(&result)).unwrap();
        assert_eq!(reply["error"]["code"], json!(-32601), "{reply}");
        handler.shutdown().await;
    }

    /// `wordpress_sites`に、本体で使っていないサイトを書いたプラグインは
    /// 起動しない。`MCP_RS_WORDPRESS_SITES`を`env`に書いたものも（#787）
    #[tokio::test]
    async fn test_wordpress_sites_must_be_in_use() {
        let mut config = test_plugin_config("wpmissing");
        config.wordpress_sites = vec!["blog".to_string()];
        let e = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &PluginSites::default(),
        )
        .await
        .err()
        .unwrap();
        assert!(e.contains("'blog' is not a WordPress site in use"), "{e}");

        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"\nusername = \"user\"\npassword = \"secret\"\n",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![("blog".to_string(), site)]);
        config
            .env
            .insert("MCP_RS_WORDPRESS_SITES".to_string(), "other".to_string());
        let e = PluginHandler::start_with_sites(
            &config,
            Arc::new(AuditLogger::with_defaults()),
            &sites,
        )
        .await
        .err()
        .unwrap();
        assert!(e.contains("MCP_RS_WORDPRESS_SITES is set by mcp-rs"), "{e}");
    }

    #[tokio::test]
    async fn test_timeout_returns_error_and_later_calls_still_work() {
        let mut config = test_plugin_config("slow");
        config.call_timeout_seconds = Some(1);
        let handler = PluginHandler::start(&config).await.unwrap();

        let error = call(&handler, "slow__sleep", json!({ "ms": 1500 }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("did not respond"), "{}", error);

        // 遅れて届いた応答は読み飛ばし、次の呼び出しの応答を返す
        let result = call(&handler, "slow__echo", json!({ "text": "after" }))
            .await
            .unwrap();
        assert_eq!(text(&result), "after");
    }

    #[tokio::test]
    async fn test_shutdown_stops_plugin_shared_with_dispatcher() {
        // HTTPモードのように、`dispatcher`がハンドラーを共有していても、
        // `McpServer::shutdown`でプラグインが止まる（#673）
        let handler = Arc::new(
            PluginHandler::start(&test_plugin_config("down"))
                .await
                .unwrap(),
        );
        let mut server = crate::mcp::McpServer::new();
        server.add_handler("down".to_string(), handler.clone());
        let _dispatcher = server.dispatcher();

        // 処理中の呼び出しは、応答を待たずにエラーで終わる
        let in_flight = {
            let handler = handler.clone();
            tokio::spawn(async move { call(&handler, "down__sleep", json!({ "ms": 20000 })).await })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        tokio::time::timeout(Duration::from_secs(5), server.shutdown())
            .await
            .expect("shutdown should not wait for the call in progress");
        let error = tokio::time::timeout(Duration::from_secs(5), in_flight)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("shutting down"), "{}", error);

        let status = handler.status().await.unwrap();
        assert!(
            status.contains("stopped (mcp-rs is shutting down)"),
            "{}",
            status
        );
        let error = call(&handler, "down__echo", json!({ "text": "late" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("shutting down"), "{}", error);

        // プラグインのプロセスが実際に終わる（`dispatcher`が残っていても）
        // （PR #675のレビュー）
        let exited = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(Some(_)) = handler.connection.lock().await.child.try_wait() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(exited.is_ok(), "the plugin process is still running");

        // 2回目は何もしない
        server.shutdown().await;
        drop(_dispatcher);
    }

    #[tokio::test]
    async fn test_oversized_response_returns_error_and_later_calls_still_work() {
        let handler = PluginHandler::start(&test_plugin_config("big"))
            .await
            .unwrap();
        let error = call(&handler, "big__big", json!({ "bytes": 10000 }))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("max_response_bytes"),
            "{}",
            error
        );

        let result = call(&handler, "big__echo", json!({ "text": "fine" }))
            .await
            .unwrap();
        assert_eq!(text(&result), "fine");
    }

    #[tokio::test]
    async fn test_exited_plugin_returns_errors_but_keeps_its_tools() {
        let handler = PluginHandler::start(&test_plugin_config("crash"))
            .await
            .unwrap();
        let error = call(&handler, "crash__exit", json!({})).await.unwrap_err();
        assert!(error.to_string().contains("exited"), "{}", error);

        let error = call(&handler, "crash__echo", json!({ "text": "x" }))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not running"), "{}", error);
        assert_eq!(handler.list_tools().await.unwrap().len(), 11);
    }

    /// このプロセスの標準出力を閉じる（テスト用のプラグインから呼ぶ）
    fn close_stdout() {
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
            // SAFETY: テスト用のプロセスは、この後に標準出力を使わない
            drop(unsafe { OwnedHandle::from_raw_handle(std::io::stdout().as_raw_handle()) });
        }
        #[cfg(unix)]
        {
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            // SAFETY: テスト用のプロセスは、この後に標準出力を使わない
            drop(unsafe { OwnedFd::from_raw_fd(std::io::stdout().as_raw_fd()) });
        }
    }

    /// 止まった理由を集めている間に期限が来ても、期限切れではなく、止まった
    /// ことを返す（#910）
    #[tokio::test]
    async fn test_plugin_that_stops_just_before_the_deadline_is_not_a_timeout() {
        let mut config = test_plugin_config("closing");
        config.call_timeout_seconds = Some(1);
        let handler = PluginHandler::start(&config).await.unwrap();
        assert!(handler.is_running().await);
        let error = call(&handler, "closing__exit", json!({ "close_output": true }))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("is not running (the plugin process exited)"),
            "{error}"
        );
        assert!(!handler.is_running().await);
    }

    /// 状態に、動かし方・信頼度・プラグインが名乗った名前を出す（#844）
    #[tokio::test]
    async fn test_status_shows_trust_and_server() {
        let handler = PluginHandler::start(&test_plugin_config("named"))
            .await
            .unwrap();
        let status = handler.status().await.unwrap();
        assert!(
            status.starts_with("plugin 'named' (process, unverified): running, "),
            "{status}"
        );
        assert!(
            status.ends_with("; it calls itself 'test-plugin' 1.0.0"),
            "{status}"
        );
    }

    /// `serverInfo`は、制御文字を除いて長さを切り、URLはhttp・httpsだけ出す（#844）
    #[test]
    fn test_server_info_text() {
        let text = |info: Value| server_info_text(&json!({ "serverInfo": info }), &[]);
        assert_eq!(
            text(json!({
                "name": "example-server",
                "title": "Example\nServer\u{1b}[31m",
                "version": "1.2.0",
                "websiteUrl": "https://example.com/docs"
            })),
            Some("'ExampleServer[31m' 1.2.0 (https://example.com/docs)".to_string())
        );
        assert_eq!(
            text(json!({ "name": "only-name", "websiteUrl": "javascript:alert(1)" })),
            Some("'only-name'".to_string())
        );
        assert_eq!(
            text(json!({ "name": "x".repeat(100), "version": "" })),
            Some(format!("'{}…'", "x".repeat(80)))
        );
        assert_eq!(text(json!({ "version": "1" })), None);
        assert_eq!(text(json!({ "name": " \t " })), None);
        assert_eq!(server_info_text(&json!({}), &[]), None);
    }

    /// プラグインが、渡された秘密の値を`serverInfo`に入れても伏せる。制御文字を
    /// 挟んだ値も、切って一部だけ残る値も出さない（PR #921のレビュー）
    #[test]
    fn test_server_info_text_hides_secrets() {
        let secrets = vec!["sk-secret-value".to_string()];
        let text = server_info_text(
            &json!({ "serverInfo": {
                "name": format!("{}sk-secret-\u{7}value", "n".repeat(70)),
                "version": "sk-secret-value",
                "websiteUrl": "https://example.com/?key=sk-secret-value"
            }}),
            &secrets,
        )
        .unwrap();
        assert!(!text.contains("sk-secret"), "{text}");
        assert_eq!(
            text,
            format!("'{}***' *** (https://example.com/?key=***)", "n".repeat(70))
        );
        // 秘密の値に制御文字があっても、除いた形で伏せる（PR #944のレビュー）
        let text = server_info_text(
            &json!({ "serverInfo": { "name": "begin\tprivate-value", "version": "begin\tprivate-value" } }),
            &["begin\tprivate-value".to_string(), "\u{7}".to_string()],
        )
        .unwrap();
        assert_eq!(text, "'***' ***");
        // 制御文字を除いた値が、ほかの値の一部でも、残りを出さない（PR #946の
        // レビュー）
        let text = server_info_text(
            &json!({ "serverInfo": { "name": "abcdefg" } }),
            &["abc\t\tdef".to_string(), "abcdefg".to_string()],
        )
        .unwrap();
        assert_eq!(text, "'***'");
        // 一部だけが重なる値も、`*`だけの値がいくつあっても、1度だけ伏せる
        let text = server_info_text(
            &json!({ "serverInfo": { "name": "prefixXlonger" } }),
            &["prefix\tX".to_string(), "Xlonger".to_string()],
        )
        .unwrap();
        assert_eq!(text, "'***'");
        let stars: Vec<String> = (0..20).map(|n| format!("*{}", "\t".repeat(n))).collect();
        let text = server_info_text(&json!({ "serverInfo": { "name": "*" } }), &stars).unwrap();
        assert_eq!(text, "'***'");
    }

    /// 未検証のプラグインを子プロセスで動かすときだけ注意する（#844）
    #[test]
    fn test_unisolated_warning() {
        let process = test_plugin_config("p");
        let warning = unisolated_warning(&process).unwrap();
        assert!(warning.contains("unverified"), "{warning}");
        assert!(warning.contains("[plugins.container]"), "{warning}");
        let mut container = process.clone();
        container.container = Some(PluginContainerConfig {
            image: "ghcr.io/example/p@sha256:0123".to_string(),
            network: None,
            mounts: Vec::new(),
            memory: None,
            cpus: None,
            pids_limit: None,
            read_only: None,
            user: None,
            docker_command: None,
            allowed_hosts: None,
            egress_proxy_image: None,
            allow_unisolated_gateway: None,
        });
        assert_eq!(unisolated_warning(&container), None);
    }

    /// 呼び出しの無い間に止まったプラグインも、状態に終了コードと標準エラーの
    /// 最後の行を出し、次の呼び出しにも同じ理由を返す（PR #899のレビュー）
    #[tokio::test]
    async fn test_status_shows_why_an_idle_plugin_stopped() {
        let handler = PluginHandler::start(&test_plugin_config("idle"))
            .await
            .unwrap();
        let result = call(&handler, "idle__exit", json!({ "after_reply": true }))
            .await
            .unwrap();
        assert_eq!(text(&result), "bye");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let status = loop {
            let status = handler.status().await.unwrap();
            if status.contains("stopped") || std::time::Instant::now() > deadline {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert!(
            status.contains("stopped (the plugin process exited ("),
            "{status}"
        );
        assert!(status.contains("4"), "{status}");
        assert!(
            status.contains("its last error output: test plugin started | Error: lost the connection to the database"),
            "{status}"
        );
        let error = call(&handler, "idle__echo", json!({ "text": "x" }))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("lost the connection to the database"),
            "{error}"
        );
    }

    #[test]
    fn test_stderr_tail_line_fits_the_limit_with_the_ellipsis() {
        let short = "a".repeat(connection::STDERR_TAIL_LINE_CHARS);
        assert_eq!(connection::tail_line(&short), short);
        let long = "あ".repeat(connection::STDERR_TAIL_LINE_CHARS + 1);
        let kept = connection::tail_line(&long);
        assert_eq!(kept.chars().count(), connection::STDERR_TAIL_LINE_CHARS);
        assert!(kept.ends_with('…'), "{kept}");
    }

    /// 子プロセスが`isError: true`の結果を返したら、結果はそのまま中継し、
    /// 監査ログには`FAILURE`と記録する（#750）
    #[tokio::test]
    async fn test_tool_error_result_is_audited_as_failure() {
        let handler = PluginHandler::start(&test_plugin_config("toolerr"))
            .await
            .unwrap();
        let result = call(&handler, "toolerr__toolerror", json!({}))
            .await
            .unwrap();
        assert_eq!(result["isError"], json!(true));
        assert_eq!(text(&result), "tool failed");
        call(&handler, "toolerr__echo", json!({ "text": "ok" }))
            .await
            .unwrap();

        let entries = handler.audit_logger().get_all_entries().await;
        let results: Vec<Option<&str>> = entries.iter().map(|e| e.result.as_deref()).collect();
        assert_eq!(results, vec![Some("FAILURE"), Some("SUCCESS")]);
        assert_eq!(entries[0].level, AuditLevel::Error);
    }

    /// 起動の途中で止まったプラグインは、終了コードと標準エラーの最後の行を
    /// 理由に書く。標準エラーの秘密の値は伏せる（#897）
    #[tokio::test]
    async fn test_exit_at_start_reports_exit_code_and_error_output() {
        let mut config = test_plugin_config("gone");
        config
            .env
            .insert(TEST_PLUGIN_EXIT_AT_START_ENV.to_string(), "1".to_string());
        let error = match PluginHandler::start(&config).await {
            Ok(_) => panic!("the plugin should not start"),
            Err(error) => error,
        };
        assert!(error.contains("the plugin process exited ("), "{error}");
        assert!(error.contains("3"), "{error}");
        assert!(
            error.contains("its last error output: test plugin started | Warning: cannot use the folder (***) | Error: None of the specified directories are accessible"),
            "{error}"
        );
        assert!(!error.contains("token-value"), "{error}");
    }

    /// 起動の途中で止める合図を受けたら、起動を待たずにやめ、残りの
    /// プラグインも起動しない（#775）。合図の前に起動し終えたものは返す
    #[tokio::test]
    async fn test_start_plugins_until_stops_a_slow_start() {
        let first = test_plugin_config("first");
        let mut slow = test_plugin_config("slow");
        slow.env
            .insert(TEST_PLUGIN_START_DELAY_ENV.to_string(), "20000".to_string());
        slow.call_timeout_seconds = Some(60);
        let rest = test_plugin_config("rest");
        let audit_logger = Arc::new(AuditLogger::with_defaults());

        let started_at = std::time::Instant::now();
        let (started, failed) = start_plugins_until(
            &[first, slow, rest],
            audit_logger,
            &PluginSites::default(),
            // 1つ目が起動し、2つ目の`initialize`を待っている間に合図を受ける
            tokio::time::sleep(Duration::from_secs(3)),
        )
        .await;
        // 2つ目の起動（20秒）を待たない
        assert!(
            started_at.elapsed() < Duration::from_secs(10),
            "{:?}",
            started_at.elapsed()
        );
        let names: Vec<&str> = started.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["first"]);
        assert_eq!(
            failed,
            vec![("slow".to_string(), "mcp-rs is shutting down".to_string())]
        );
        for (_, handler) in started {
            handler.shutdown().await;
        }

        // 既に合図を受けていれば、1つも起動しない
        let (started, failed) = start_plugins_until(
            &[test_plugin_config("never")],
            Arc::new(AuditLogger::with_defaults()),
            &PluginSites::default(),
            std::future::ready(()),
        )
        .await;
        assert!(started.is_empty());
        assert_eq!(failed.len(), 1);
    }

    /// 知らない版で答えるプラグインは、起動のエラーにする（#750）
    #[tokio::test]
    async fn test_plugin_with_unknown_protocol_version_fails_to_start() {
        let mut config = test_plugin_config("unknownver");
        config.env.insert(
            TEST_PLUGIN_VERSION_ENV.to_string(),
            "2099-01-01".to_string(),
        );
        let error = PluginHandler::start(&config).await.err().unwrap();
        // 版は`env`で渡した値なので、伏せて出す（PR #921のレビュー）
        assert!(error.contains("protocol version '***'"), "{}", error);
        assert!(!error.contains("2099-01-01"), "{}", error);
        assert!(error.contains("does not support"), "{}", error);

        // 知っている古い版なら起動する
        let mut config = test_plugin_config("oldver");
        config.env.insert(
            TEST_PLUGIN_VERSION_ENV.to_string(),
            "2024-11-05".to_string(),
        );
        assert!(PluginHandler::start(&config).await.is_ok());
    }

    #[tokio::test]
    async fn test_start_plugins_skips_plugins_that_cannot_start() {
        let missing = PluginConfig {
            command: "mcp-rs-surely-missing-plugin-command".to_string(),
            ..test_plugin_config("missing")
        };
        let bad_name = test_plugin_config("Bad Name");
        let disabled = PluginConfig {
            enabled: Some(false),
            ..test_plugin_config("disabled")
        };
        let good = test_plugin_config("good");
        let duplicate = test_plugin_config("good");

        let started = start_plugins(
            &[missing, bad_name, disabled, good, duplicate],
            Arc::new(AuditLogger::with_defaults()),
        )
        .await;
        let names: Vec<&str> = started.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["good"]);
    }

    #[tokio::test]
    async fn test_plugin_that_is_not_an_mcp_server_fails_to_start() {
        // 応答しないプロセス（テストバイナリを、存在しないテスト名で起動
        // すると、何も出力せずに終わる）
        let mut config = test_plugin_config("notmcp");
        config.args = vec!["--exact".to_string(), "no_such_test".to_string()];
        config.call_timeout_seconds = Some(5);
        let error = PluginHandler::start(&config).await.err().unwrap();
        // プロセスが終わるのと、`initialize`を書き込むのの、どちらが先かで
        // 文が変わる（終わった後に書くと、パイプが閉じている）
        assert!(
            error.contains("exited") || error.contains("not running"),
            "{}",
            error
        );
    }

    pub(super) fn container_config(image: &str) -> PluginContainerConfig {
        PluginContainerConfig {
            image: image.to_string(),
            network: None,
            mounts: Vec::new(),
            memory: None,
            cpus: None,
            pids_limit: None,
            read_only: None,
            user: None,
            docker_command: None,
            allowed_hosts: None,
            egress_proxy_image: None,
            allow_unisolated_gateway: None,
        }
    }

    pub(super) fn container_plugin_config(
        name: &str,
        container: PluginContainerConfig,
    ) -> PluginConfig {
        PluginConfig {
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            container: Some(container),
            ..test_plugin_config(name)
        }
    }

    pub(super) fn mount_source() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    /// `mcp-rs check`（`launcher_program`）も、起動するときと同じく`env`の
    /// 名前を確かめる（#697）
    #[test]
    fn test_launcher_program_checks_container_env_names() {
        let mut config = container_plugin_config("tool", container_config("example/image"));
        config
            .env
            .insert("API_KEY".to_string(), "api-key-value".to_string());
        assert!(launcher_program(&config).is_ok());
        config
            .env
            .insert("DOCKER_HOST".to_string(), "tcp://example:2375".to_string());
        let error = launcher_program(&config).unwrap_err();
        assert!(error.contains("DOCKER_HOST"), "{error}");
    }

    /// 実際のDockerでの隔離の確認。Docker（Linuxコンテナ）が必要なため、
    /// `MCP_RS_DOCKER_TESTS=1`のときだけ実行する（CIのLinuxで実行する）。
    pub(super) const DOCKER_TEST_IMAGE: &str = "python:3.12-alpine";

    pub(super) const DOCKER_TEST_SERVER: &str = r#"
import json, os, socket, sys

def reply(i, result):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "result": result}) + "\n")
    sys.stdout.flush()

def attempt(action):
    try:
        action()
        return "ok"
    except Exception:
        return "blocked"

def write(path):
    with open(path, "w") as f:
        f.write("x")

def read(path):
    try:
        with open(path) as f:
            return f.read()
    except Exception:
        return None

def connect_api():
    # Kubernetes内では、APIサーバー（クラスタ内の通信先）に接続してみる
    host = os.environ.get("KUBERNETES_SERVICE_HOST")
    if not host:
        return "n/a"
    port = int(os.environ.get("KUBERNETES_SERVICE_PORT", "443"))
    return attempt(lambda: socket.create_connection((host, port), timeout=3).close())

for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    method = message.get("method")
    if method == "initialize":
        reply(message["id"], {"protocolVersion": "2024-11-05", "capabilities": {"tools": {}},
                              "serverInfo": {"name": "docker-test", "version": "1"}})
    elif method == "tools/list":
        reply(message["id"], {"tools": [{"name": "probe", "inputSchema": {"type": "object"}}]})
    elif method == "tools/call":
        cap_eff = [l.split()[1] for l in open("/proc/self/status") if l.startswith("CapEff")][0]
        probe = {
            "env": sorted(os.environ),
            "token": os.environ.get("PLUGIN_TOKEN"),
            "network": attempt(lambda: socket.create_connection(("1.1.1.1", 53), timeout=3).close()),
            "write_root": attempt(lambda: write("/probe")),
            "write_tmp": attempt(lambda: write("/tmp/probe")),
            "network_api": connect_api(),
            "read_mount": read("/data/hello.txt"),
            "write_mount": attempt(lambda: write("/data/probe")),
            "cap_eff": cap_eff,
            "uid": os.getuid(),
            "sa_token": os.path.exists("/var/run/secrets/kubernetes.io/serviceaccount/token"),
        }
        reply(message["id"], {"content": [{"type": "text", "text": json.dumps(probe)}]})
    else:
        reply(message["id"], {})
"#;

    pub(super) fn docker_tests_enabled() -> bool {
        std::env::var("MCP_RS_DOCKER_TESTS").ok().as_deref() == Some("1")
    }

    pub(super) fn docker_containers_with_label(plugin: &str) -> String {
        let output = std::process::Command::new("docker")
            .args([
                "ps",
                "-a",
                "-q",
                "--filter",
                &format!("label={}={}", CONTAINER_LABEL, plugin),
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub(super) fn kubernetes_plugin_config(
        name: &str,
        kubernetes: PluginKubernetesConfig,
    ) -> PluginConfig {
        PluginConfig {
            command: String::new(),
            args: Vec::new(),
            env: HashMap::new(),
            kubernetes: Some(kubernetes),
            ..test_plugin_config(name)
        }
    }

    pub(super) fn kubernetes_config(image: &str) -> PluginKubernetesConfig {
        PluginKubernetesConfig {
            image: image.to_string(),
            namespace: None,
            context: None,
            network: None,
            memory: None,
            cpu: None,
            run_as_user: None,
            read_only: None,
            image_pull_policy: None,
            start_timeout_seconds: None,
            kubectl_command: None,
            allowed_hosts: None,
            egress_proxy_image: None,
        }
    }

    #[tokio::test]
    async fn test_kubernetes_plugin_without_kubectl_fails_to_start_with_hint() {
        let mut kubernetes = kubernetes_config("example/image");
        kubernetes.kubectl_command = Some("mcp-rs-surely-missing-kubectl-command".to_string());
        let error = PluginHandler::start(&kubernetes_plugin_config("nokubectl", kubernetes))
            .await
            .err()
            .unwrap();
        assert!(error.contains("could not start"), "{}", error);
        assert!(error.contains("kubectl's own message"), "{}", error);
    }

    #[tokio::test]
    async fn test_plugin_with_both_container_and_kubernetes_is_rejected() {
        let mut config = kubernetes_plugin_config("both", kubernetes_config("example/image"));
        config.container = Some(container_config("example/image"));
        let error = PluginHandler::start(&config).await.err().unwrap();
        assert!(error.contains("cannot both be set"), "{}", error);
    }

    /// 実際のKubernetesでの隔離の確認。kubectlで使えるクラスタ（CIでは
    /// kind）が必要なため、`MCP_RS_K8S_TESTS=1`のときだけ実行する。
    pub(super) fn kubernetes_tests_enabled() -> bool {
        std::env::var("MCP_RS_K8S_TESTS").ok().as_deref() == Some("1")
    }

    pub(super) fn kubernetes_resources_with_label(plugin: &str) -> String {
        let output = std::process::Command::new("kubectl")
            .args([
                "get",
                "jobs,secrets",
                "-o",
                "name",
                &format!("--selector={}={}", CONTAINER_LABEL, plugin),
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub(super) async fn start_kubernetes_probe(name: &str, network: Option<&str>) -> PluginHandler {
        let mut kubernetes = kubernetes_config(DOCKER_TEST_IMAGE);
        kubernetes.network = network.map(str::to_string);
        kubernetes.image_pull_policy = Some("IfNotPresent".to_string());
        let mut config = kubernetes_plugin_config(name, kubernetes);
        config.command = "python".to_string();
        config.args = vec![
            "-u".to_string(),
            "-c".to_string(),
            DOCKER_TEST_SERVER.to_string(),
        ];
        config
            .env
            .insert("PLUGIN_TOKEN".to_string(), "secret-value".to_string());
        config.call_timeout_seconds = Some(30);
        PluginHandler::start(&config).await.unwrap()
    }

    pub(super) async fn probe(handler: &PluginHandler, name: &str) -> Value {
        let result = call(handler, &format!("{}__probe", name), json!({}))
            .await
            .unwrap();
        serde_json::from_str(text(&result)).unwrap()
    }

    #[tokio::test]
    async fn test_kubernetes_plugin_is_isolated() {
        if !kubernetes_tests_enabled() {
            return;
        }
        let (isolated, allowed) = tokio::join!(
            start_kubernetes_probe("k8snone", None),
            start_kubernetes_probe("k8sallow", Some("allow"))
        );

        let result = probe(&isolated, "k8snone").await;
        eprintln!("probe (network = none): {}", result);
        assert_eq!(result["token"], json!("secret-value"));
        let env: Vec<&str> = result["env"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for (host_key, _) in std::env::vars() {
            if host_key.starts_with("CARGO") || host_key.starts_with("MCP_RS") {
                assert!(!env.contains(&host_key.as_str()), "{} leaked", host_key);
            }
        }
        // NetworkPolicyで、外に出られない。Podが動くノード自体への通信
        // （kindでは同じノードのAPIサーバー）を止めるかはネットワーク
        // プラグイン次第のため、ここでは確かめない
        assert_eq!(result["network"], json!("blocked"));
        assert_eq!(result["write_root"], json!("blocked"));
        assert_eq!(result["write_tmp"], json!("ok"));
        assert_eq!(result["cap_eff"], json!("0000000000000000"));
        assert_eq!(result["uid"], json!(65532));
        assert_eq!(result["sa_token"], json!(false));

        // network = "allow"なら通信できる（拒否がNetworkPolicyによることの確認）
        let result = probe(&allowed, "k8sallow").await;
        eprintln!("probe (network = allow): {}", result);
        assert_eq!(result["network"], json!("ok"));

        // Secretは、作る時点から同じプラグインのJobが所有者（#700）
        for plugin in ["k8snone", "k8sallow"] {
            let get = |kind: &str, jsonpath: &str| {
                let output = std::process::Command::new("kubectl")
                    .args([
                        "get",
                        kind,
                        "-o",
                        &format!("jsonpath={}", jsonpath),
                        &format!("--selector={}={}", CONTAINER_LABEL, plugin),
                    ])
                    .output()
                    .unwrap();
                String::from_utf8_lossy(&output.stdout).trim().to_string()
            };
            let owner = get(
                "secrets",
                "{.items[0].metadata.ownerReferences[0].kind}/{.items[0].metadata.ownerReferences[0].name}/{.items[0].metadata.ownerReferences[0].uid}",
            );
            let job = get(
                "jobs",
                "Job/{.items[0].metadata.name}/{.items[0].metadata.uid}",
            );
            assert!(job.len() > "Job//".len(), "no job for {}", plugin);
            assert_eq!(owner, job, "owner of the secret for {}", plugin);
        }

        // 止めると、JobとSecretも残らない
        assert!(!kubernetes_resources_with_label("k8snone").is_empty());
        drop(isolated);
        drop(allowed);
        for plugin in ["k8snone", "k8sallow"] {
            let mut remaining = String::new();
            for _ in 0..60 {
                remaining = kubernetes_resources_with_label(plugin);
                if remaining.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            assert!(remaining.is_empty(), "left for {}: {}", plugin, remaining);
        }
    }

    /// tasksでしか呼べないツールだけを除く（#741）
    #[test]
    fn test_requires_task() {
        assert!(requires_task(
            &json!({ "name": "t", "execution": { "taskSupport": "required" } })
        ));
        for tool in [
            json!({ "name": "t" }),
            json!({ "name": "t", "execution": {} }),
            json!({ "name": "t", "execution": { "taskSupport": "optional" } }),
            json!({ "name": "t", "execution": { "taskSupport": "forbidden" } }),
        ] {
            assert!(!requires_task(&tool), "{tool}");
        }
    }

    #[test]
    fn test_is_valid_tool_name() {
        for ok in [
            "fs__read_file",
            "a",
            "x.y-z_1",
            &"a".repeat(MAX_TOOL_NAME_LENGTH),
        ] {
            assert!(is_valid_tool_name(ok), "{ok}");
        }
        for bad in [
            "",
            "fs__read file",
            "fs__read\nfile",
            "fs__*",
            "fs__読む",
            "fs__a/b",
            &"a".repeat(MAX_TOOL_NAME_LENGTH + 1),
        ] {
            assert!(!is_valid_tool_name(bad), "{bad:?}");
        }
    }
}
