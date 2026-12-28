//! mcp-rs自身の状態を返すツール（#434）
//!
//! AI（Claude Desktop・Claude Code等）が、ツールを呼ぶだけでバージョン・
//! ログと監査ログの書き込み先・設定ファイル・プラグインの状態を確かめられる
//! ようにする。パスワード・キー・トークン・環境変数の値は含めない。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::mcp::{Caller, McpHandler, Tool, ToolAnnotations};

/// ツール名
pub const STATUS_TOOL_NAME: &str = "mcp_rs_status";

static PROCESS_STARTED_AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// プロセスが起動した時刻。`main`の最初で呼んでおくと、その時刻になる
/// （呼ばれていなければ、最初に呼ばれた時刻）
pub fn process_started_at() -> Instant {
    *PROCESS_STARTED_AT.get_or_init(Instant::now)
}

/// 起動時に決まる、状態の表示に使う情報
#[derive(Debug, Clone)]
pub struct StatusInfo {
    /// 動作モード（`stdio`・`http`）
    pub mode: String,
    /// 読み込んだ設定ファイル（`None`は設定ファイルを使っていない）
    pub config_file: Option<PathBuf>,
    /// 設定ファイルが無いまま、設定なしで起動したときの案内（#667）
    pub missing_config_file: Option<String>,
    /// 設定ファイルに古い書き方が残っているときの案内（#658）
    pub config_notice: Option<String>,
    pub started_at: Instant,
    /// 使えない組み込みのハンドラー等（データベース等。名前、理由、#453）。
    /// 同じ名前のプラグインと取り違えないよう、プラグインと分ける（#910）
    pub handler_failures: Vec<(String, String)>,
    /// 起動できなかったプラグイン（名前、理由、#453）
    pub plugin_failures: Vec<(String, String)>,
    /// 新しい版があるかを、GitHubに問い合わせて確かめるか（#635）。STDIO
    /// モードで、`[server] check_updates`が`false`でないとき
    pub check_updates: bool,
}

impl Default for StatusInfo {
    fn default() -> Self {
        Self {
            mode: "unknown".to_string(),
            config_file: None,
            missing_config_file: None,
            config_notice: None,
            started_at: Instant::now(),
            handler_failures: Vec::new(),
            plugin_failures: Vec::new(),
            check_updates: false,
        }
    }
}

impl StatusInfo {
    /// HTTPモードで、認証していない呼び出し元か。ネットワーク越しの誰にでも
    /// サーバーの内部情報（ファイルのパス等）を見せないよう、バージョンだけを
    /// 返す
    fn is_unauthenticated_http(&self, caller: &Caller) -> bool {
        // `mode`を設定していなくても（ライブラリとして`set_status_info`を
        // 呼ばずにHTTPで使う等）、接続元のIPアドレスがあり、名前の無い
        // 呼び出し元には見せない（#746）
        (self.mode == "http" && caller.name.is_none()) || caller.is_unauthenticated_remote()
    }

    /// `initialize`の`instructions`に書く、起動できなかったプラグイン等の案内
    /// （#897）。以前は、そのツールが黙って一覧から消えるだけだった。理由は
    /// 書かず（パス等を含みうる）、`mcp_rs_status`で見るよう案内する。認証して
    /// いないHTTPの呼び出し元と、使えるツールを制限した呼び出し元（ほかの
    /// ハンドラーの状態を見せない、#596）には書かない。同じ名前の設定が
    /// 重なって2つ目だけ起動しなかったときは、1つ目が動いている間は、使えない
    /// とは書かない（PR #899のレビュー）。1つ目が後で止まれば書く（#910）
    pub(crate) async fn startup_failure_instructions(
        &self,
        caller: &Caller,
        handlers: &[(String, Arc<dyn McpHandler>)],
    ) -> Option<String> {
        if self.is_unauthenticated_http(caller) || caller.access != crate::mcp::ToolAccess::All {
            return None;
        }
        // 重なりで起動しないのはプラグインだけ。プラグインは`plugin:<名前>`で
        // 登録されるので、その名前とだけ比べる。組み込みのハンドラー
        // （`wordpress`等）と同じ名前のプラグインを、同じものとみなさない
        // （PR #899のレビュー）
        // 組み込みの失敗は、プラグインが動いているかに関わらず書く（#910）
        let mut names: Vec<&str> = Vec::new();
        for (name, _) in &self.handler_failures {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
        for (name, _) in &self.plugin_failures {
            if names.contains(&name.as_str()) {
                continue;
            }
            let plugin = handlers
                .iter()
                .find(|(handler, _)| handler.strip_prefix("plugin:") == Some(name.as_str()));
            let running = match plugin {
                Some((_, handler)) => handler.is_running().await,
                None => false,
            };
            if !running {
                names.push(name);
            }
        }
        if names.is_empty() {
            return None;
        }
        Some(format!(
            "These mcp-rs plugins or handlers failed to start or have stopped, so their tools are not available: {}. Call {} to see why, and tell the user if they ask for one of those tools.",
            names.join(", "),
            STATUS_TOOL_NAME
        ))
    }
}

/// ツールの定義
pub fn status_tool() -> Tool {
    Tool {
        name: STATUS_TOOL_NAME.to_string(),
        title: Some("mcp-rs status".to_string()),
        description: "Show the status of the mcp-rs server itself: version, mode, protocol \
                      version, config file, where the log and audit log are written, and the \
                      state of each handler and plugin. Use it to check the installed version \
                      or to find the log files."
            .to_string(),
        input_schema: serde_json::json!({ "type": "object", "properties": {} }),
        annotations: Some(ToolAnnotations {
            read_only_hint: Some(true),
            open_world_hint: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 状態の本文（テキスト）を作る
pub async fn render_status(
    info: &StatusInfo,
    protocol_version: &str,
    caller: &Caller,
    audit_logger: Option<&crate::security::AuditLogger>,
    handlers: &[(String, Arc<dyn McpHandler>)],
) -> String {
    let mut lines = vec![format!("mcp-rs {}", env!("CARGO_PKG_VERSION"))];
    if info.is_unauthenticated_http(caller) {
        lines.push(
            "Other details are shown only to authenticated callers in HTTP mode (set auth_enabled or [transport.http.oauth])."
                .to_string(),
        );
        return lines.join("\n");
    }

    lines.push(format!("Mode: {}", info.mode));
    lines.push(format!(
        "Protocol version: {} ({})",
        protocol_version,
        crate::mcp::protocol_era(protocol_version)
    ));
    lines.push(format!(
        "Supported protocol versions: {}",
        crate::mcp::all_supported_protocol_versions().join(", ")
    ));
    // 新しい版（#635）。問い合わせは、プロセスで最初の1回だけ
    if info.check_updates {
        let status = crate::update_check::check_once().await;
        lines.push(format!(
            "Update check: {}",
            status.describe(crate::update_check::InstallMethod::current())
        ));
    } else if info.mode == "stdio" {
        lines.push("Update check: off ([server] check_updates = false)".to_string());
    }
    lines.push(format!(
        "OS: {} ({})",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    lines.push(format!("Process ID: {}", std::process::id()));
    lines.push(format!("Instance: {}", crate::logging::instance_id()));
    lines.push(format!(
        "Uptime: {}",
        format_duration(info.started_at.elapsed())
    ));
    if let Some(name) = &caller.name {
        lines.push(format!("Caller: {}", name));
    }
    // 使えるツールを制限した呼び出し元には、設定ファイル・ログの場所、
    // ほかのハンドラー・プラグインの状態（失敗の理由）を見せない（#596）
    if caller.access != crate::mcp::ToolAccess::All {
        lines.push(
            "Other details (the config file, the logs, and the handlers) are shown only to callers that may use every tool."
                .to_string(),
        );
        return lines.join("\n");
    }
    lines.push(format!(
        "Config file: {}",
        match (&info.config_file, &info.missing_config_file) {
            (Some(path), _) => path.display().to_string(),
            // 設定なしで起動した（#667）。直し方を出す
            (None, Some(message)) => format!(
                "none. {message}, then restart mcp-rs (or the client). Until then, only mcp_rs_status is available"
            ),
            (None, None) => "none (built-in defaults)".to_string(),
        }
    ));
    if let Some(notice) = &info.config_notice {
        lines.push(format!("Config file note: {notice}"));
    }
    lines.push(format!("Log: {}", log_status()));
    lines.push(format!(
        "Audit log: {}",
        audit_log_status(audit_logger).await
    ));

    lines.push("Handlers:".to_string());
    if handlers.is_empty() {
        lines.push("- none".to_string());
    }
    for (name, handler) in handlers {
        let summary = handler.status().await;
        lines.push(match summary {
            Some(summary) => format!("- {}: {}", name, summary),
            None => format!("- {}", name),
        });
    }
    if !info.handler_failures.is_empty() || !info.plugin_failures.is_empty() {
        lines.push("Handlers and plugins that failed to start:".to_string());
        for (name, reason) in info.handler_failures.iter().chain(&info.plugin_failures) {
            lines.push(format!("- {}: {}", name, reason));
        }
    }
    lines.join("\n")
}

fn log_status() -> String {
    match crate::logging::current_log_destination() {
        Some(destination) => destination.detailed_status(),
        None => "file output is disabled (logging to stderr only)".to_string(),
    }
}

async fn audit_log_status(audit_logger: Option<&crate::security::AuditLogger>) -> String {
    let Some(audit_logger) = audit_logger else {
        return "not configured".to_string();
    };
    match audit_logger.file_path() {
        Some(path) => match audit_logger.check_file_output().await {
            Ok(()) => path.to_string(),
            Err(e) => format!(
                "{} (cannot be written: {}; entries are kept in memory only)",
                path, e
            ),
        },
        None => "memory only (no file; see [audit] in the config file)".to_string(),
    }
}

fn format_duration(duration: Duration) -> String {
    let secs = duration.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{}h {}m {}s", h, m, s)
    } else if m > 0 {
        format!("{}m {}s", m, s)
    } else {
        format!("{}s", s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_duration() {
        assert_eq!(format_duration(Duration::from_secs(5)), "5s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m 5s");
        assert_eq!(format_duration(Duration::from_secs(3725)), "1h 2m 5s");
    }

    #[test]
    fn test_status_tool_is_read_only() {
        let tool = status_tool();
        assert_eq!(tool.name, STATUS_TOOL_NAME);
        assert_eq!(tool.annotations.and_then(|a| a.read_only_hint), Some(true));
    }

    #[tokio::test]
    async fn test_unauthenticated_http_sees_only_the_version() {
        let info = StatusInfo {
            mode: "http".to_string(),
            config_file: Some(PathBuf::from("C:/secret/place/mcp-config.toml")),
            ..Default::default()
        };
        let text = render_status(&info, "2025-06-18", &Caller::unrestricted(), None, &[]).await;
        assert!(text.starts_with(&format!("mcp-rs {}", env!("CARGO_PKG_VERSION"))));
        assert!(!text.contains("secret"), "{}", text);

        // 認証した呼び出し元・STDIOには、すべて見せる
        let caller = Caller::new("api_key:admin", crate::mcp::ToolAccess::All);
        let text = render_status(&info, "2025-06-18", &caller, None, &[]).await;
        assert!(text.contains("C:/secret/place/mcp-config.toml"), "{}", text);
        assert!(text.contains("Caller: api_key:admin"), "{}", text);
        let stdio = StatusInfo {
            mode: "stdio".to_string(),
            ..info
        };
        let text = render_status(&stdio, "2024-11-05", &Caller::unrestricted(), None, &[]).await;

        // 使えるツールを制限した呼び出し元には、設定ファイル等を見せない（#596）
        let restricted = Caller::new(
            "api_key:reader",
            crate::mcp::ToolAccess::from_patterns(Some(&["@read_only".to_string()])).unwrap(),
        );
        let limited = render_status(&stdio, "2024-11-05", &restricted, None, &[]).await;
        assert!(limited.contains("Caller: api_key:reader"), "{limited}");
        assert!(!limited.contains("Config file"), "{limited}");
        assert!(!limited.contains("Log:"), "{limited}");
        assert!(!limited.contains("Handlers"), "{limited}");
        assert!(limited.contains("shown only to callers that may use every tool"));
        assert!(text.contains("Mode: stdio"), "{}", text);
        assert!(text.contains("Protocol version: 2024-11-05"), "{}", text);
        assert!(!text.contains("Caller:"), "{}", text);

        // `mode`を設定していなくても（`unknown`）、接続元のIPアドレスがあり、
        // 認証していない呼び出し元には、バージョンだけ（#746）
        let unknown = StatusInfo {
            mode: "unknown".to_string(),
            ..stdio
        };
        let remote = Caller::unrestricted().with_ip_address(Some("192.0.2.1".to_string()));
        let text = render_status(&unknown, "2025-06-18", &remote, None, &[]).await;
        assert!(!text.contains("secret"), "{text}");
        let local = render_status(&unknown, "2025-06-18", &Caller::unrestricted(), None, &[]).await;
        assert!(local.contains("C:/secret/place/mcp-config.toml"), "{local}");
    }

    /// 設定なしで起動したとき、設定ファイルが無いことと直し方を出す（#667）
    #[tokio::test]
    async fn test_missing_config_file_is_explained() {
        let info = StatusInfo {
            mode: "stdio".to_string(),
            missing_config_file: Some(
                "no config file: run `mcp-rs init` to create /home/u/.config/mcp-rs/config.toml, or pass one with --config <absolute path>".to_string(),
            ),
            ..Default::default()
        };
        let text = render_status(&info, "2025-06-18", &Caller::unrestricted(), None, &[]).await;
        assert!(text.contains("Config file: none. no config file"), "{text}");
        assert!(text.contains("mcp-rs init"), "{text}");
        assert!(text.contains("--config"), "{text}");
        assert!(text.contains("only mcp_rs_status is available"), "{text}");
    }

    #[tokio::test]
    async fn test_audit_log_status() {
        assert_eq!(audit_log_status(None).await, "not configured");
        let memory = crate::security::AuditLogger::with_defaults();
        assert!(audit_log_status(Some(&memory))
            .await
            .starts_with("memory only"));
        let dir = std::env::temp_dir().join(format!("mcp-rs-status-{}", uuid::Uuid::new_v4()));
        let path = dir.join("audit.log");
        let logger = crate::security::AuditLogger::new(crate::security::AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        });
        assert_eq!(
            audit_log_status(Some(&logger)).await,
            path.to_string_lossy()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
