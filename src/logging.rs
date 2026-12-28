use anyhow::Result;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tracing::{Event, Subscriber};
use tracing_appender::non_blocking;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::{ChronoLocal, FormatTime};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, FormattedFields};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{fmt, layer::SubscriberExt, EnvFilter};

mod local_rolling;
use local_rolling::LocalRollingAppender;

/// ログファイル名の先頭（`mcp-rs.log.YYYY-MM-DD`）
const LOG_FILE_PREFIX: &str = "mcp-rs.log";

/// このプロセスの起動時刻（ローカル時刻）。最初に呼んだ時点で決まり、以後は
/// 同じ値を返す（`init_logging`が起動の直後に呼ぶ）。起動時の見出しの行の
/// `started at`と`instance_id`の両方に、この1つの時刻を使う。
///
/// ライブラリとして使い、`init_logging`を呼ばない場合は、最初に監査ログを
/// 記録した時刻等、最初に呼ばれた時刻になる。
fn started_at() -> &'static chrono::DateTime<chrono::Local> {
    static STARTED_AT: OnceLock<chrono::DateTime<chrono::Local>> = OnceLock::new();
    STARTED_AT.get_or_init(chrono::Local::now)
}

/// このプロセスを示すID（`<pid>-<起動時刻>`、例: `70580-20261110T130333`。
/// 起動時刻は`started_at`）。以後は同じ値を返す。
///
/// 通常のログの起動時の見出しの行、監査ログの各記録（`metadata.instance`）、
/// `mcp_rs_status`に出し、2つのログを突き合わせられるようにする。
/// Claude Desktopはmcp-rsを2つのプロセスとして起動することがあり、
/// Windowsはpidを使い回すので、pidだけでは再起動をまたいで取り違える（#468）。
pub fn instance_id() -> &'static str {
    static INSTANCE_ID: OnceLock<String> = OnceLock::new();
    INSTANCE_ID.get_or_init(|| {
        format!(
            "{}-{}",
            std::process::id(),
            started_at().format("%Y%m%dT%H%M%S")
        )
    })
}

/// ログのタイムスタンプをローカル時刻・ミリ秒3桁・タイムゾーン付きで
/// 出力するフォーマッター（例: `2026-10-10T16:43:13.227+09:00`）。
/// デフォルトのUTC・マイクロ秒表記より人間が読みやすいため使う。
fn local_time_timer() -> ChronoLocal {
    ChronoLocal::new("%Y-%m-%dT%H:%M:%S%.3f%:z".to_string())
}

/// 各ログ行に`[pid N]`を必ず含めるカスタムフォーマッター。
///
/// Claude Desktopが同じ設定のmcp-rsを複数同時に起動することがあり
/// （実例: 同じログファイルに複数PIDの出力が混在していた）、どの行が
/// どのプロセスのものか区別できる必要がある。`tracing_subscriber`の
/// 既定フォーマッターにはプロセスID表示の仕組みがないため、
/// `FormatEvent`を自前実装する。表示項目・順序は既定の`Format<Full>`に
/// 揃え、レベルの直後に`[pid N]`を挿入する。
struct PidFormatter {
    timer: ChronoLocal,
}

impl<S, N> FormatEvent<S, N> for PidFormatter
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result {
        let meta = event.metadata();

        self.timer.format_time(&mut writer)?;
        write!(writer, "  ")?;

        let level_str = match *meta.level() {
            tracing::Level::TRACE => "TRACE",
            tracing::Level::DEBUG => "DEBUG",
            tracing::Level::INFO => " INFO",
            tracing::Level::WARN => " WARN",
            tracing::Level::ERROR => "ERROR",
        };
        if writer.has_ansi_escapes() {
            let color = match *meta.level() {
                tracing::Level::TRACE => "35",
                tracing::Level::DEBUG => "34",
                tracing::Level::INFO => "32",
                tracing::Level::WARN => "33",
                tracing::Level::ERROR => "31",
            };
            write!(writer, "\x1b[{}m{}\x1b[0m ", color, level_str)?;
        } else {
            write!(writer, "{} ", level_str)?;
        }

        write!(writer, "[pid {}] ", std::process::id())?;

        let current_thread = std::thread::current();
        match current_thread.name() {
            Some(name) => write!(writer, "{} ", name)?,
            None => write!(writer, "{:0>2?} ", current_thread.id())?,
        }

        if let Some(scope) = ctx.event_scope() {
            let mut seen = false;
            for span in scope.from_root() {
                write!(writer, "{}", span.metadata().name())?;
                seen = true;

                let ext = span.extensions();
                if let Some(fields) = ext.get::<FormattedFields<N>>() {
                    if !fields.is_empty() {
                        write!(writer, "{{{}}}", fields)?;
                    }
                }
                write!(writer, ":")?;
            }
            if seen {
                writer.write_char(' ')?;
            }
        }

        write!(writer, "{}: ", meta.target())?;

        match (meta.file(), meta.line()) {
            (Some(file), Some(line)) => write!(writer, "{}:{}: ", file, line)?,
            (Some(file), None) => write!(writer, "{}: ", file)?,
            _ => {}
        }

        ctx.format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// `[pid N]`入りのカスタムフォーマッターを、ローカル時刻タイマー付きで
/// 構築する。
fn pid_formatter() -> PidFormatter {
    PidFormatter {
        timer: local_time_timer(),
    }
}

/// ログ設定
#[derive(Debug, Clone)]
pub struct LogConfig {
    /// ログレベル (trace, debug, info, warn, error)
    pub level: String,
    /// ログディレクトリ
    pub log_dir: PathBuf,
    /// ファイルローテーション設定
    pub rotation: LogRotation,
    /// ログ保持ポリシー
    pub retention: LogRetention,
    /// コンソール出力有効
    pub console_enabled: bool,
    /// ファイル出力有効
    pub file_enabled: bool,
    /// モジュール別ログ分離設定
    pub module_separation: ModuleSeparation,
}

#[derive(Debug, Clone)]
pub enum LogRotation {
    /// 日次ローテーション
    Daily,
    /// 時間毎ローテーション
    Hourly,
    /// ローテーションなし
    Never,
}

#[derive(Debug, Clone)]
pub enum LogRetention {
    /// アプリケーションは削除しない（OS/ログ管理ツール任せ - 推奨）
    External,
    /// 指定日数後に自動削除（開発・テスト環境用）
    Days(u32),
    /// 最大ファイル数を保持（簡易環境用）
    Count(u32),
    /// 最大ディスク使用量を制限（リソース制約環境用）
    Size(u64), // bytes
}

#[derive(Debug, Clone)]
pub enum ModuleSeparation {
    /// 単一ファイル（mcp-rs.log）。既定（#898）
    Single,
    /// モジュール別ファイル分離（開発中。今は単一ファイルに書く）
    /// - mcp-core.log: MCP サーバー基本動作
    /// - wordpress.log: WordPress ハンドラー
    /// - database.log: データベース関連
    /// - transport.log: HTTP/WebSocket 通信
    /// - security.log: セキュリティ監査
    Separated,
    /// ハイブリッド（概要＋詳細分離。開発中。今は単一ファイルに書く）
    /// - mcp-summary.log: エラー・警告の概要
    /// - モジュール別ログ: 詳細情報
    Hybrid,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            log_dir: primary_log_dir_candidate(),
            rotation: LogRotation::Daily,
            retention: LogRetention::External, // 業界標準：外部ツール任せ
            console_enabled: true,
            file_enabled: true,
            // 分離ログはまだ作っていないので、既定は単一ファイル（#898）
            module_separation: ModuleSeparation::Single,
        }
    }
}

impl LogConfig {
    /// 設定からログ設定を作成
    pub fn from_server_config(server_config: &crate::config::ServerConfig) -> Self {
        let mut config = Self::default();

        if let Some(ref level) = server_config.log_level {
            config.level = level.clone();
        }

        // ログ保持ポリシーを設定
        if let Some(ref retention_config) = server_config.log_retention {
            config.retention = parse_retention_config(retention_config);
        }

        // ログモジュール分離を設定
        if let Some(ref module_config) = server_config.log_module {
            config.module_separation = parse_module_separation_config(module_config);
        }

        config
    }

    /// カスタムログディレクトリを設定
    pub fn with_log_dir<P: Into<PathBuf>>(mut self, dir: P) -> Self {
        self.log_dir = dir.into();
        self
    }

    /// ローテーション設定
    pub fn with_rotation(mut self, rotation: LogRotation) -> Self {
        self.rotation = rotation;
        self
    }

    /// 保持ポリシー設定
    pub fn with_retention(mut self, retention: LogRetention) -> Self {
        self.retention = retention;
        self
    }

    /// コンソール出力制御
    pub fn with_console(mut self, enabled: bool) -> Self {
        self.console_enabled = enabled;
        self
    }

    /// ファイル出力制御
    pub fn with_file(mut self, enabled: bool) -> Self {
        self.file_enabled = enabled;
        self
    }

    /// モジュール分離設定
    pub fn with_module_separation(mut self, separation: ModuleSeparation) -> Self {
        self.module_separation = separation;
        self
    }
}

/// ログディレクトリの第一候補を返す（書き込み可否は未検証）。
/// 実際の書き込み試行、および失敗時のフォールバックは
/// `resolve_log_destination`が`init_logging`実行時に行う。
///
/// 優先順位：
/// 1. wingetで入れたとき（#634）は、ユーザー領域（`user_log_dir`）。wingetは
///    `AppData`の下に入れるので、`user_log_dir`に書いたパスの仮想化に当たる
/// 2. 実行ファイルと同じディレクトリの logs フォルダ
/// 3. （実行ファイルパスが取得できない場合）カレントディレクトリの logs フォルダ
fn primary_log_dir_candidate() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| log_dir_for_exe(&exe, user_log_dir()))
        .unwrap_or_else(|| PathBuf::from("logs"))
}

/// 実行ファイルの場所から決まる、ログのディレクトリ
fn log_dir_for_exe(exe: &std::path::Path, user_log_dir: Option<PathBuf>) -> Option<PathBuf> {
    use crate::update_check::InstallMethod;
    let next_to_exe = || exe.parent().map(|dir| dir.join("logs"));
    if InstallMethod::detect(exe) == InstallMethod::Winget {
        user_log_dir.or_else(next_to_exe)
    } else {
        next_to_exe()
    }
}

/// ユーザー領域のログディレクトリ（Windowsは`%USERPROFILE%\.mcp-rs\logs`、
/// それ以外は`$XDG_STATE_HOME/mcp-rs/logs`か`~/.local/state/mcp-rs/logs`）。
/// 環境変数が無い場合はNone。
///
/// `C:\Program Files\...`のように実行ファイルが昇格権限の場所に
/// インストールされ、非昇格プロセス（例: Claude Desktop経由のMCP
/// サーバー起動）からは書き込めないケースを主な対象とする。
///
/// Windowsでは`%LOCALAPPDATA%`のような既知フォルダーは**使わない**。
/// Claude Desktop（MSIXパッケージ）から起動された子プロセスの場合、
/// `AppData`配下への実ファイルI/Oは`AppData\Local\Packages\<パッケージ>\
/// LocalCache\...`へ透過的にリダイレクトされることがあり（パス仮想化）、
/// プロセス自身の`create_dir_all`/`OpenOptions::open`/`fs::metadata`は
/// すべて成功したように見えても、表示したパスには実ファイルが存在しない
/// という事態が起きる（同一プロセス内の自己検証では検出できない）。
/// `%USERPROFILE%`直下はこの既知フォルダー仮想化の対象外のため、こちらを
/// 使う。
fn user_log_dir() -> Option<PathBuf> {
    user_state_dir().map(|dir| dir.join("logs"))
}

/// 監査ログの既定のフォルダ（#474）。通常のログ（`user_log_dir`）と同じ
/// ユーザー領域の`audit`（Windowsは`%USERPROFILE%\.mcp-rs\audit`）。
/// 環境変数が無い場合はNone。
pub fn user_audit_dir() -> Option<PathBuf> {
    user_state_dir().map(|dir| dir.join("audit"))
}

/// mcp-rsのユーザー領域（Windowsは`%USERPROFILE%\.mcp-rs`、それ以外は
/// `$XDG_STATE_HOME/mcp-rs`か`~/.local/state/mcp-rs`）。AppDataを避ける
/// 理由は`user_log_dir`のとおり。
fn user_state_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(|user_profile| PathBuf::from(user_profile).join(".mcp-rs"))
    }

    #[cfg(not(windows))]
    {
        unix_state_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
    }
}

/// Windows以外の`user_state_dir`。`XDG_STATE_HOME`は、空か相対パスなら
/// 使わない（#741。XDG Base Directoryの仕様のとおり。使うと、ログ・監査
/// ログの既定の場所が、作業フォルダで変わる）
#[cfg_attr(windows, allow(dead_code))]
fn unix_state_dir(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    match xdg_state_home.map(PathBuf::from) {
        Some(xdg_state) if xdg_state.is_absolute() => Some(xdg_state.join("mcp-rs")),
        _ => home.map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("mcp-rs")
        }),
    }
}

/// 通常の出力先に書き込めなかった場合に試す候補ディレクトリ（優先順）。
/// 先頭はユーザー領域（`user_log_dir`）。
///
/// 一時フォルダ（`mcp-rs/logs`）は、Windowsでだけ使う（#543）。Windowsの
/// `%TEMP%`は利用者ごとだが、Unix系の`/tmp`は全員で共有する。ほかの利用者が
/// 先に`/tmp/mcp-rs`を作ると、ログを読まれたり、リンクで別のファイルへ
/// 追記させられたりするため
fn fallback_log_dir_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    candidates.extend(user_log_dir());
    candidates.push(PathBuf::from("logs"));
    #[cfg(windows)]
    candidates.push(std::env::temp_dir().join("mcp-rs").join("logs"));

    candidates
}

/// `rotation`と今のローカル時刻から、ログファイル名を求める
/// （`LocalRollingAppender`と同じ`local_rolling::file_name_for`を使う）。
fn resolved_log_filename(rotation: &LogRotation) -> String {
    local_rolling::file_name_for(
        LOG_FILE_PREFIX,
        rotation,
        &chrono::Local::now().naive_local(),
    )
}

/// 起動時に確定した、実際に使われているログ出力先の状態。
/// `init_logging`がファイル出力有効時に一度だけ設定し、以後は
/// プロセス全体から`current_log_destination`で参照できる
/// （`wordpress_health_check`等の診断用途）。
#[derive(Debug, Clone)]
pub struct LogDestination {
    /// 実際に書き込みに使っているログディレクトリ
    /// （どの候補ディレクトリにも書き込めなかった場合はNone）
    pub dir: Option<PathBuf>,
    /// ファイル名の再計算に使うローテーション設定
    pub rotation: LogRotation,
    /// 第一候補への書き込みに失敗し、別の候補へフォールバックした場合、
    /// 最初に失敗した候補とその理由（フォールバックが発生しなかった
    /// 場合はNone）
    pub fallback_reason: Option<String>,
    /// writer（`LocalRollingAppender`）が今書いているファイルのパス。
    /// writerは書き込むときに切り替えるので、日付が変わった直後で
    /// まだ何も書いていない間は、前の日のファイルのまま
    active_file: Option<Arc<Mutex<PathBuf>>>,
}

impl LogDestination {
    /// 今書き込んでいるログファイルのパスを返す。writerと共有している
    /// パスを使い、無い場合（テスト等）は今のローカル時刻から求める。
    pub fn current_file_path(&self) -> Option<PathBuf> {
        let dir = self.dir.as_ref()?;
        if let Some(active) = &self.active_file {
            return Some(
                active
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone(),
            );
        }
        Some(dir.join(resolved_log_filename(&self.rotation)))
    }

    /// stderrへの起動時告知向けの短い要約文字列（決定内容のみ。
    /// ファイルの実在性等はまだ確認できていない起動直後の時点のため
    /// 含めない）。
    pub fn summary(&self) -> String {
        match (self.current_file_path(), &self.fallback_reason) {
            (Some(path), Some(reason)) => format!("{} (fallback: {})", path.display(), reason),
            (Some(path), None) => path.display().to_string(),
            (None, _) => {
                "disabled (no writable location found; logging to stderr only)".to_string()
            }
        }
    }

    /// `wordpress_health_check`向けの詳細な状態文字列。呼び出し時点で
    /// 実際にファイルシステムを確認し、実在性・サイズ・最終書き込み時刻を
    /// 含める。ファイルが見つからない場合は、書き込みは成功したように
    /// 見えてもOSレベルのパスリダイレクト（例: MSIXのパス仮想化）等で
    /// 実際には別の場所に書かれている可能性がある旨を明示する。
    pub fn detailed_status(&self) -> String {
        let Some(path) = self.current_file_path() else {
            return "disabled (no writable location found; logging to stderr only)".to_string();
        };

        let mut clauses = Vec::new();
        if let Some(reason) = &self.fallback_reason {
            clauses.push(format!("fallback: {}", reason));
        }

        match fs::metadata(&path) {
            Ok(metadata) => {
                clauses.push("exists".to_string());
                clauses.push(format!("{:.1} KB", metadata.len() as f64 / 1024.0));
                if let Ok(modified) = metadata.modified() {
                    let local: chrono::DateTime<chrono::Local> = modified.into();
                    clauses.push(format!("last write {}", local.format("%Y-%m-%d %H:%M:%S")));
                }
            }
            Err(e) => {
                clauses.push(format!(
                    "MISSING on disk ({}) — the process reported a successful write, \
                     but no file exists at this path; this can happen under OS-level path \
                     redirection (e.g. MSIX app-container virtualization of known folders)",
                    e
                ));
            }
        }

        format!("{} ({})", path.display(), clauses.join(", "))
    }
}

static LOG_DESTINATION: OnceLock<LogDestination> = OnceLock::new();

/// 現在のログ出力先の状態を取得する。ファイル出力が無効、または
/// `init_logging`がまだ実行されていない場合はNone。
pub fn current_log_destination() -> Option<LogDestination> {
    LOG_DESTINATION.get().cloned()
}

/// `mcp-rs check`（#565）: ログを書く場所を、起動するときと同じ候補・順で
/// 決めて返す。書けるかは、起動するときと同じく、実際に見出しの行を書いて
/// 確かめる。見出しは`checked`にして、起動したと読まれないようにする
pub fn check_log_destination(config: &LogConfig) -> LogDestination {
    resolve_log_destination(config, "checked").1
}

/// 実際に使うログ出力先を解決する。`config.log_dir`への書き込みに
/// 失敗した場合は`fallback_log_dir_candidates()`を順に試す。
/// 成功した候補には起動マーカー行（`write_startup_marker`）を書き込む。
/// 全候補が失敗した場合は`(None, ...)`を返し、呼び出し側はコンソール
/// 出力のみへ縮退する。
///
/// `config.log_dir`が既定値（実行ファイルのフォルダの`logs`）の場合は、
/// ユーザー領域（`user_log_dir`）も通常の出力先として扱う。Program Files
/// にインストールした場合、実行ファイルのフォルダに書き込めないのは
/// 正常な状態なので、ユーザー領域を使ってもフォールバックとして報告
/// しない（#441）。`event`は見出しの行に書く言葉（`started`等）
fn resolve_log_destination(
    config: &LogConfig,
    event: &str,
) -> (Option<LocalRollingAppender>, LogDestination) {
    let mut candidates = vec![config.log_dir.clone()];
    if config.log_dir == primary_log_dir_candidate() {
        candidates.extend(user_log_dir());
    }
    let normal_count = candidates.len();
    for dir in fallback_log_dir_candidates() {
        if !candidates.contains(&dir) {
            candidates.push(dir);
        }
    }

    resolve_log_destination_from_candidates(&candidates, normal_count, &config.rotation, event)
}

/// `resolve_log_destination`の候補探索ロジック本体。候補リストを引数で
/// 渡せるようにしてあるのは単体テストのため。
///
/// 先頭の`normal_count`個の候補は通常の出力先で、どれを使っても
/// フォールバックとして報告しない。それより後ろの候補を使った場合は、
/// 最後の通常の候補に書き込めなかった理由を`fallback_reason`に記録する。
///
/// 各候補について、`create_dir_all` → ファイルをappendモードで開く →
/// 起動マーカー行を書いてflush → `fs::metadata`で実際にファイルが
/// 存在し中身が空でないことを確認、の全てに成功した場合のみ、その候補を
/// 採用する。途中の失敗（書き込み不可、またはOSは成功と報告したのに
/// ファイルが見当たらない）は次の候補へ進む判断材料とする。
fn resolve_log_destination_from_candidates(
    candidates: &[PathBuf],
    normal_count: usize,
    rotation: &LogRotation,
    event: &str,
) -> (Option<LocalRollingAppender>, LogDestination) {
    // 失敗した候補ごとに1件ずつ記録する（添字は候補の添字と一致する）
    let mut failures: Vec<String> = Vec::new();
    let normal_count = normal_count.max(1);
    let fallback_reason =
        |failures: &[String]| failures.get(normal_count - 1).or(failures.last()).cloned();

    for (i, dir) in candidates.iter().enumerate() {
        if let Err(e) = ensure_log_dir(dir) {
            failures.push(format!("{} is not writable: {}", dir.display(), e));
            continue;
        }

        let mut appender = match build_file_appender(dir, rotation, LOG_FILE_PREFIX) {
            Ok(appender) => appender,
            Err(e) => {
                failures.push(format!("{} is not writable: {}", dir.display(), e));
                continue;
            }
        };

        if let Err(e) = write_startup_marker(&mut appender, event) {
            failures.push(format!(
                "{} accepted the write but it could not be verified: {}",
                dir.display(),
                e
            ));
            continue;
        }

        let destination = LogDestination {
            dir: Some(dir.clone()),
            rotation: rotation.clone(),
            fallback_reason: if i < normal_count {
                None
            } else {
                fallback_reason(&failures)
            },
            active_file: Some(appender.active_path()),
        };
        return (Some(appender), destination);
    }

    (
        None,
        LogDestination {
            dir: None,
            rotation: rotation.clone(),
            fallback_reason: fallback_reason(&failures),
            active_file: None,
        },
    )
}

/// ログファイルの見出しの行（末尾に改行を含む）。起動したとき（`started`）と、
/// 日付でファイルを切り替えたとき（`continued`、#472）に書く。どのファイルも
/// 単独で、どのプロセス（instance）の記録かが分かるようにする。時刻は他の
/// ログの行と同じ表記（ローカル時刻・ミリ秒3桁・タイムゾーン付き）にする。
fn header_line(event: &str, at: &chrono::DateTime<chrono::Local>, path: &Path) -> String {
    format!(
        "=== mcp-rs {} {} at {} / pid {} / instance {} / log: {} ===\n",
        env!("CARGO_PKG_VERSION"),
        event,
        at.format("%Y-%m-%dT%H:%M:%S%.3f%:z"),
        std::process::id(),
        instance_id(),
        path.display()
    )
}

/// 今回のプロセス起動を示すマーカー行をログファイルに書き込み、
/// `fs::metadata`で実際にディスク上にファイルが存在し中身が空でないかを
/// 確認する。ローテーションにより同じファイルへ複数回分の起動ログが
/// 積み重なるため、どこからが今回の起動分かを人間が目視で判別できる
/// ようにする（ファイルの先頭バイトという意味ではなく、今回の書き込みの
/// 先頭）。
///
/// 注意: このreadback確認は同一プロセス内で行うため、OSレベルで透過的に
/// 行われるパスリダイレクト（例: MSIXのパス仮想化）までは検出できない
/// （書き込みと読み込みの双方が同じようにリダイレクトされ、見かけ上は
/// 一貫して成功するため）。このケースへの対策は
/// `fallback_log_dir_candidates`側でAppData配下を避けること。
fn write_startup_marker(appender: &mut LocalRollingAppender, event: &str) -> std::io::Result<()> {
    // 先に書き先を決め、その名前を行に入れる（PR #745のレビュー。書く時に
    // 切り替わると、行の`log:`が実際のファイルと違ってしまう）。決めた書き先に
    // 直接書き、その間にもう一度切り替えない（#774）
    let written = appender.write_marker(|path| header_line(event, started_at(), path))?;

    // 書いたファイルで確かめる（#744）
    let metadata = fs::metadata(written)?;
    if metadata.len() == 0 {
        return Err(std::io::Error::other(
            "file exists but is empty after a successful write+flush",
        ));
    }

    Ok(())
}

/// ログディレクトリを確保する。Unix系では、新しく作るフォルダを本人だけが
/// 使える権限（700）で作る（#543、監査ログと同じ）。既にあるフォルダの
/// 権限は変えない
fn ensure_log_dir(dir: &Path) -> Result<()> {
    if !dir.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
    }
    Ok(())
}

/// ログファイル用のwriter（ローカル時刻で切り替える）を作る。
///
/// ディレクトリに書き込めない場合（例: `C:\Program Files\...\logs`を
/// 非昇格プロセスから使う場合）は、パニックせず`Err`を返す。呼び出し側は
/// 次の候補を試すか、コンソール出力だけにする。
fn build_file_appender(
    log_dir: &Path,
    rotation: &LogRotation,
    filename_prefix: &str,
) -> std::io::Result<LocalRollingAppender> {
    Ok(
        LocalRollingAppender::new(log_dir, rotation, filename_prefix)?
            .with_rollover_header(Box::new(|at, path| header_line("continued", at, path))),
    )
}

/// モジュール識別子
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Module {
    /// MCPサーバーコア（接続、基本処理）
    Core,
    /// WordPressハンドラー
    WordPress,
    /// データベース関連
    Database,
    /// Transport層（HTTP/WebSocket通信）
    Transport,
    /// セキュリティ・監査
    Security,
    /// プラグインシステム
    Plugin,
    /// 概要ログ（Hybridモード用）
    Summary,
}

impl Module {
    /// モジュールのログファイル名を取得
    pub fn log_filename(&self) -> &'static str {
        match self {
            Module::Core => "mcp-core.log",
            Module::WordPress => "wordpress.log",
            Module::Database => "database.log",
            Module::Transport => "transport.log",
            Module::Security => "security.log",
            Module::Plugin => "plugin.log",
            Module::Summary => "mcp-summary.log",
        }
    }

    /// モジュール名を取得
    pub fn name(&self) -> &'static str {
        match self {
            Module::Core => "mcp-core",
            Module::WordPress => "wordpress",
            Module::Database => "database",
            Module::Transport => "transport",
            Module::Security => "security",
            Module::Plugin => "plugin",
            Module::Summary => "summary",
        }
    }
}

/// ログシステムを初期化
/// ログシステムを初期化する。戻り値の`WorkerGuard`は、ファイル出力が
/// 非同期書き込み（`non_blocking`）で初期化された場合に`Some`になる。
/// **呼び出し側はこれをプロセス終了までどこかの変数に保持し続ける必要
/// がある**（`let _ = init_logging(...)?;`のように捨ててはならない）。
/// `WorkerGuard`がdropされるとバックグラウンドの書き込みスレッドが
/// 終了し、以後`tracing::info!`等の呼び出しは実際にはファイルへ
/// 書き込まれなくなる（チャンネルの受信側が既に存在しないため）。
pub fn init_logging(config: &LogConfig) -> Result<Option<WorkerGuard>> {
    // 起動時刻（見出しの行とinstance_idで使う）を、起動の直後に決めておく
    let _ = instance_id();

    // EnvFilterを作成
    let env_filter = EnvFilter::try_new(&config.level).unwrap_or_else(|_| EnvFilter::new("info"));

    // 先に全体のsubscriberを設定する。ログファイルの書き先は、設定できて
    // から決める（#760、PR #770のレビュー）。既にsubscriberがある（ライブラリ
    // として使うホストが設定済み）なら、起動マーカーを書かず、出力先も公開
    // せずにエラーを返す。以前は`.init()`がpanicし、使わない出力先に起動
    // マーカーが残り、`LOG_DESTINATION`も公開された。設定できるかは、
    // 実際に設定した結果で決める（`tracing::dispatcher::has_been_set`は、
    // `with_default`等で一時的に使っただけでも`true`になる）
    let file_slot = FileSlot::default();
    install_subscriber(config, env_filter, &file_slot)?;
    // ファイル出力が有効な場合のみ、実際に書き込み可能なディレクトリを
    // フォールバック込みで解決する。結果はファイル書き込みに失敗する
    // ケースも含めて必ずstderrへ告知し、プロセス全体から参照できる
    // グローバル状態にも記録する（wordpress_health_check等の診断用途）。
    let guard = if config.file_enabled {
        let (mut appender, destination) = resolve_log_destination(config, "started");
        eprintln!("[mcp-rs] log file: {}", destination.summary());
        // 切り替えるたびにも、保持ポリシーを適用する（#759）
        if let Some(hook) = destination
            .dir
            .as_deref()
            .and_then(|dir| retention_on_rollover(config, dir))
        {
            appender = appender.map(|appender| appender.with_rollover_hook(hook));
        }
        let _ = LOG_DESTINATION.set(destination);
        match appender {
            Some(appender) => {
                // `guard`はここで即座にdropしてはならない。dropするとバック
                // グラウンドの書き込みスレッドが終了し、以後のログ出力が
                // 実際にはファイルへ届かなくなる。呼び出し元（最終的には
                // `main`）がプロセス終了まで保持する。
                let (writer, guard) = non_blocking(appender);
                file_slot.set(FileTarget::File(writer));
                Some(guard)
            }
            None => {
                // どの候補ディレクトリにも書き込めなかった場合
                // （resolve_log_destinationが既にstderrへ告知済み）。ログ
                // 出力自体を失わないよう、コンソール出力に縮退させる
                // （コンソールにも出すなら、ファイルの分は捨てる）
                file_slot.set(if config.console_enabled {
                    FileTarget::Discard
                } else {
                    FileTarget::Stderr
                });
                None
            }
        }
    } else {
        None
    };

    // 書き先（ファイル・stderrへの縮退）を決めてから知らせる。決める前の
    // ログは、ファイルには届かない（PR #899のレビュー）
    match (config.file_enabled, &config.module_separation) {
        (true, ModuleSeparation::Separated) => {
            tracing::warn!("モジュール別分離ログは開発中です。暫定的に単一ファイルを使用します。")
        }
        (true, ModuleSeparation::Hybrid) => {
            tracing::warn!("ハイブリッドログは開発中です。暫定的に単一ファイルを使用します。")
        }
        _ => {}
    }
    if let Some(unknown) = UNKNOWN_SEPARATION
        .lock()
        .ok()
        .and_then(|mut unknown| unknown.take())
    {
        tracing::warn!(
            "server.log_module.separation = {:?} は知らない値です。単一ファイル（\"single\"）にします（選べる値: \"single\", \"separated\", \"hybrid\"）",
            unknown
        );
    }

    tracing::info!("📝 ログシステム初期化完了");
    match current_log_destination() {
        Some(destination) => tracing::info!("📂 ログ出力先: {}", destination.summary()),
        None => tracing::info!(
            "📂 ログディレクトリ（設定値）: {}",
            config.log_dir.display()
        ),
    }
    tracing::info!("📊 ログレベル: {}", config.level);
    tracing::info!("💻 コンソール出力: {}", config.console_enabled);
    tracing::info!("📄 ファイル出力: {}", config.file_enabled);
    tracing::info!(
        "🗂️  ログ保持ポリシー: {}",
        format_retention_policy(&config.retention)
    );
    tracing::info!(
        "🏗️  モジュール分離: {}",
        format_module_separation(&config.module_separation)
    );

    // ログ削除ポリシーを適用（External以外、かつ実際に書き込み先が
    // 解決できた場合のみ。解決できなかった場合は対象ディレクトリがない）
    if let Some(destination) = current_log_destination() {
        let active = destination.current_file_path();
        if let Some(log_dir) = destination.dir {
            if let Err(e) = apply_retention_policy(config, &log_dir, active.as_deref()) {
                tracing::warn!("ログ保持ポリシー適用に失敗: {}", e);
            }
        }
    }

    Ok(guard)
}

/// ログ統計情報を取得
pub fn get_log_stats(log_dir: &Path) -> Result<LogStats> {
    let mut stats = LogStats::default();

    if !log_dir.exists() {
        return Ok(stats);
    }

    for entry in fs::read_dir(log_dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("mcp-rs") && name.ends_with(".log") {
                    if let Ok(metadata) = entry.metadata() {
                        stats.file_count += 1;
                        stats.total_size += metadata.len();

                        if let Ok(modified) = metadata.modified() {
                            if stats.last_modified.is_none()
                                || stats
                                    .last_modified
                                    .as_ref()
                                    .map(|t| modified > *t)
                                    .unwrap_or(false)
                            {
                                stats.last_modified = Some(modified);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(stats)
}

#[derive(Debug, Default)]
pub struct LogStats {
    pub file_count: usize,
    pub total_size: u64,
    pub last_modified: Option<std::time::SystemTime>,
}

impl LogStats {
    pub fn format_size(&self) -> String {
        const UNITS: &[&str] = &["B", "KB", "MB", "GB"];
        let mut size = self.total_size as f64;
        let mut unit_index = 0;

        while size >= 1024.0 && unit_index < UNITS.len() - 1 {
            size /= 1024.0;
            unit_index += 1;
        }

        format!("{:.2} {}", size, UNITS[unit_index])
    }
}

/// 保持ポリシーの説明文を生成
fn format_retention_policy(retention: &LogRetention) -> String {
    match retention {
        LogRetention::External => "外部管理（推奨）".to_string(),
        LogRetention::Days(days) => format!("{}日後自動削除", days),
        LogRetention::Count(count) => format!("最大{}ファイル保持", count),
        LogRetention::Size(bytes) => {
            let mb = *bytes as f64 / (1024.0 * 1024.0);
            format!("最大{:.1}MB保持", mb)
        }
    }
}

/// ログ保持ポリシーを適用する。`log_dir`には実際に書き込みに使われている
/// ディレクトリ（フォールバックが発生していればその先）を渡す必要がある
/// （`config.log_dir`は第一候補にすぎず、そこへの書き込みが失敗して
/// 他のディレクトリへフォールバックしている場合がある）。`active`は今
/// 書いているファイルで、消さず、`Count`・`Size`の数・大きさにも数えない
/// （#755。消すと、プロセスは開いたファイルに書き続けるが、そのパスから
/// 読めなくなる）。
///
/// 今の期間（日・時）と1つ前の期間のファイルも、同じく扱う（#759）。同じ
/// フォルダを使う別のプロセスは、自分のファイル（`active`）とは別の、今の
/// 期間のファイルに書いていることや、切り替えの後にまだ書いておらず、前の
/// 期間のファイルを開いたままのことがあるため
fn apply_retention_policy(config: &LogConfig, log_dir: &Path, active: Option<&Path>) -> Result<()> {
    // 始めた時刻は、保護する名前を決める前に1度だけ取り、同じ時刻で、その後に
    // 書かれたファイルも除く（PR #761のレビュー。間に期間の境目を越えて、新しい
    // 期間のファイルに書かれても消さない）
    let started = std::time::SystemTime::now();
    let protected = protected_log_names(active, &chrono::DateTime::<chrono::Local>::from(started));
    // 最近（1期間の間）書かれたファイルも消さない（PR #761のレビュー）。
    // 切り替えに失敗した別のプロセスは、古い期間のファイルに書き続けるため。
    // ほかのプロセスが使っているかは、ファイルの更新時刻でしか分からない
    let keep_since = started - recent_write_window(&config.rotation);
    match &config.retention {
        LogRetention::External => {
            // 外部管理なので何もしない（推奨アプローチ）
            Ok(())
        }
        LogRetention::Days(days) => {
            cleanup_old_logs_by_age(log_dir, *days, &protected, started, keep_since)
        }
        LogRetention::Count(max_count) => {
            cleanup_old_logs_by_count(log_dir, *max_count, &protected, keep_since)
        }
        LogRetention::Size(max_bytes) => {
            cleanup_old_logs_by_size(log_dir, *max_bytes, &protected, keep_since)
        }
    }
}

/// ファイルを切り替えるたびに、保持ポリシーを別のスレッドで適用する関数
/// （#759。起動したときだけでは、長く動き続けると古いログがたまる）。
/// `External`では何もしない
fn retention_on_rollover(
    config: &LogConfig,
    log_dir: &Path,
) -> Option<local_rolling::RolloverHook> {
    if matches!(config.retention, LogRetention::External) {
        return None;
    }
    let config = config.clone();
    let log_dir = log_dir.to_path_buf();
    Some(Box::new(move |active: &Path| {
        spawn_retention(&config, &log_dir, active);
    }))
}

/// 保持ポリシーを別のスレッドで適用する（ログを書く処理を止めないように）。
/// スレッドを作れなければNone
fn spawn_retention(
    config: &LogConfig,
    log_dir: &Path,
    active: &Path,
) -> Option<std::thread::JoinHandle<()>> {
    let (config, log_dir, active) = (config.clone(), log_dir.to_path_buf(), active.to_path_buf());
    std::thread::Builder::new()
        .name("mcp-rs-log-retention".to_string())
        .spawn(move || {
            if let Err(e) = apply_retention_policy(&config, &log_dir, Some(&active)) {
                tracing::warn!("ログ保持ポリシー適用に失敗: {}", e);
            }
        })
        .ok()
}

/// 今（`now`）と1つ前の期間のファイルの名前（#759）。同じフォルダを使う別の
/// プロセスは、別の`rotation`かもしれないので、どの形（`Never`・日・時）も
/// 出す。前の日は暦で1日戻す（夏時間の切り替えの日は24時間でないため）。前の
/// 時は、1時間前の名前が今と同じ（夏時間が終わる日に同じ時を2度通る）なら、
/// 2時間前の名前にする
fn period_log_names<Tz: chrono::TimeZone>(now: &chrono::DateTime<Tz>) -> Vec<String> {
    let name = |rotation: &LogRotation, time: &chrono::NaiveDateTime| {
        local_rolling::file_name_for(LOG_FILE_PREFIX, rotation, time)
    };
    let hour = |time: &chrono::DateTime<Tz>| name(&LogRotation::Hourly, &time.naive_local());
    let local_now = now.naive_local();
    let this_hour = hour(now);
    let previous_hour = [1, 2]
        .into_iter()
        .map(|hours| hour(&(now.clone() - chrono::Duration::hours(hours))))
        .find(|name| *name != this_hour);
    let mut names = vec![
        name(&LogRotation::Never, &local_now),
        name(&LogRotation::Daily, &local_now),
    ];
    names.extend(
        local_now
            .checked_sub_days(chrono::Days::new(1))
            .map(|previous_day| name(&LogRotation::Daily, &previous_day)),
    );
    names.push(this_hour);
    names.extend(previous_hour);
    names
}

/// 保持の処理で消さないファイルの名前: 今書いているファイル（`active`）と、
/// 今（`now`）と1つ前の期間のファイル（[`period_log_names`]。#759）
fn protected_log_names<Tz: chrono::TimeZone>(
    active: Option<&Path>,
    now: &chrono::DateTime<Tz>,
) -> Vec<String> {
    let mut names = period_log_names(now);
    names.extend(
        active
            .and_then(|active| active.file_name())
            .and_then(|name| name.to_str())
            .map(str::to_string),
    );
    names
}

/// 保持の処理で、消す・数える対象のファイルか（#759）。このロガーが作る名前の
/// 通常のファイル（シンボリックリンク・フォルダは除く）で、消さないファイル
/// （`protected`）でないもの
fn is_retention_candidate(entry: &fs::DirEntry, protected: &[String]) -> bool {
    let name = entry.file_name();
    let Some(name) = name.to_str() else {
        return false;
    };
    entry.file_type().is_ok_and(|kind| kind.is_file())
        && is_log_file(name)
        && !protected.iter().any(|p| p == name)
}

/// 日数ベースでログファイルを削除
fn cleanup_old_logs_by_age(
    log_dir: &Path,
    max_days: u32,
    protected: &[String],
    started: std::time::SystemTime,
    keep_since: std::time::SystemTime,
) -> Result<()> {
    use std::time::Duration;

    let cutoff_time = started - Duration::from_secs(max_days as u64 * 24 * 60 * 60);
    let mut removed_count = 0;

    for entry in fs::read_dir(log_dir)? {
        let entry = entry?;
        let path = entry.path();

        if is_retention_candidate(&entry, protected) {
            if let Ok(metadata) = entry.metadata() {
                if let Ok(modified) = metadata.modified() {
                    if modified < cutoff_time && !written_since(modified, keep_since) {
                        match remove_old_log(&path, keep_since) {
                            Ok(true) => {
                                removed_count += 1;
                                tracing::debug!("古いログファイル削除: {}", path.display());
                            }
                            Ok(false) => {}
                            Err(e) => {
                                tracing::warn!("ログファイル削除失敗: {} - {}", path.display(), e)
                            }
                        }
                    }
                }
            }
        }
    }

    if removed_count > 0 {
        tracing::info!(
            "🗑️  古いログファイル{}個削除（{}日より古い）",
            removed_count,
            max_days
        );
    }

    Ok(())
}

/// ファイル数ベースでログファイルを削除
fn cleanup_old_logs_by_count(
    log_dir: &Path,
    max_count: u32,
    protected: &[String],
    started: std::time::SystemTime,
) -> Result<()> {
    let mut log_files = Vec::new();

    for entry in fs::read_dir(log_dir)? {
        let entry = entry?;
        let path = entry.path();

        if is_retention_candidate(&entry, protected) {
            if let Ok(metadata) = entry.metadata() {
                if let Ok(modified) = metadata.modified() {
                    if !written_since(modified, started) {
                        log_files.push((path, modified));
                    }
                }
            }
        }
    }

    // 更新日時でソート（新しい順）
    log_files.sort_by_key(|b| std::cmp::Reverse(b.1));

    let mut removed_count = 0;

    // 最大数を超えた古いファイルを削除
    for (path, _) in log_files.iter().skip(max_count as usize) {
        match remove_old_log(path, started) {
            Ok(true) => {
                removed_count += 1;
                tracing::debug!("古いログファイル削除: {}", path.display());
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("ログファイル削除失敗: {} - {}", path.display(), e),
        }
    }

    if removed_count > 0 {
        tracing::info!(
            "🗑️  古いログファイル{}個削除（最大{}個保持）",
            removed_count,
            max_count
        );
    }

    Ok(())
}

/// サイズベースでログファイルを削除
fn cleanup_old_logs_by_size(
    log_dir: &Path,
    max_bytes: u64,
    protected: &[String],
    started: std::time::SystemTime,
) -> Result<()> {
    let mut log_files = Vec::new();
    let mut total_size = 0u64;

    for entry in fs::read_dir(log_dir)? {
        let entry = entry?;
        let path = entry.path();

        if is_retention_candidate(&entry, protected) {
            if let Ok(metadata) = entry.metadata() {
                if let Ok(modified) = metadata.modified() {
                    if written_since(modified, started) {
                        continue;
                    }
                    let size = metadata.len();
                    log_files.push((path, modified, size));
                    total_size += size;
                }
            }
        }
    }

    if total_size <= max_bytes {
        return Ok(()); // サイズ制限内
    }

    // 更新日時でソート（新しい順）
    log_files.sort_by_key(|b| std::cmp::Reverse(b.1));

    let mut current_size = 0u64;
    let mut removed_count = 0;

    for (path, _, size) in log_files.iter() {
        if current_size + size <= max_bytes {
            current_size += size;
        } else {
            // サイズ制限を超えるファイルを削除
            match remove_old_log(path, started) {
                Ok(true) => {
                    removed_count += 1;
                    tracing::debug!("古いログファイル削除: {}", path.display());
                }
                Ok(false) => {}
                Err(e) => tracing::warn!("ログファイル削除失敗: {} - {}", path.display(), e),
            }
        }
    }

    if removed_count > 0 {
        let mb_limit = max_bytes as f64 / (1024.0 * 1024.0);
        tracing::info!(
            "🗑️  古いログファイル{}個削除（{:.1}MB制限）",
            removed_count,
            mb_limit
        );
    }

    Ok(())
}

/// 古いログファイルを消す。集めた後に書かれていれば（`keep_since`の後に
/// 更新されていれば）消さずに`false`（PR #761のレビュー。集めてから消すまでに、
/// 切り替えに失敗した別のプロセスが書くことがある）。確かめてから消すまでの
/// 短い間に書かれるのは防げない（プロセスの間で書き込みと排他していないため）
fn remove_old_log(path: &Path, keep_since: std::time::SystemTime) -> std::io::Result<bool> {
    let modified = fs::metadata(path)?.modified()?;
    if written_since(modified, keep_since) {
        return Ok(false);
    }
    fs::remove_file(path)?;
    Ok(true)
}

/// 保持の処理で、最近書かれたとして消さない長さ（PR #761のレビュー）。
/// 切り替えの1期間（`Hourly`は1時間、ほかは1日）。それより長く書かれて
/// いないファイルは、使っているプロセスがあっても消す（次に書くときに、
/// そのプロセスは新しいファイルに切り替える）
///
/// 既知の制限（#774）: 別のプロセスが1期間より長く書かず、その後に新しい
/// ファイルを開けない（ディスク・フォルダの問題）と、そのプロセスは消された
/// ファイルに書き続け（Unix系）、その記録は残らない。今の期間と1つ前の期間の
/// ファイルは消さず、開けない状態はふつう両方のプロセスに起きるので、
/// プロセスの間の排他（ロックファイル等）は入れていない
fn recent_write_window(rotation: &LogRotation) -> std::time::Duration {
    match rotation {
        LogRotation::Hourly => std::time::Duration::from_secs(60 * 60),
        LogRotation::Daily | LogRotation::Never => std::time::Duration::from_secs(24 * 60 * 60),
    }
}

/// 保持の処理を始めた（`started`）後に書かれたファイルか（PR #756の
/// レビュー）。`active`は始めに1度だけ読むので、処理の間に日付が変わって
/// 新しいファイルに切り替わると、そのファイルは`active`と違う。新しく
/// 書かれたファイルは、今書いているものなので消さず、数えない
fn written_since(modified: std::time::SystemTime, started: std::time::SystemTime) -> bool {
    modified >= started
}

/// このロガーが作るログファイルの名前か（#759。`mcp-rs-backup.log`等、
/// 名前が似た別のファイルは消さない）
fn is_log_file(name: &str) -> bool {
    local_rolling::is_file_name_of(LOG_FILE_PREFIX, name)
}

/// ログファイルの書き先（#760、PR #770のレビュー）。全体のsubscriberを
/// 設定してから、`init_logging`が決めて入れる。入るまでのログは捨てる
#[derive(Clone, Default)]
struct FileSlot(Arc<OnceLock<FileTarget>>);

/// [`FileSlot`]に入れる書き先
enum FileTarget {
    /// ログファイル（非同期書き込み）
    File(tracing_appender::non_blocking::NonBlocking),
    /// 書けるログファイルが無く、コンソールにも出さないとき（標準エラー出力。
    /// 標準出力はSTDIOモードのMCPのJSON-RPCの流れ。#755）
    Stderr,
    /// 書けるログファイルが無く、コンソールには別に出すとき
    Discard,
}

impl FileSlot {
    fn set(&self, target: FileTarget) {
        let _ = self.0.set(target);
    }
}

/// [`FileSlot`]の`make_writer`が返す書き手
enum SlotWriter {
    File(tracing_appender::non_blocking::NonBlocking),
    Stderr(std::io::Stderr),
    Discard,
}

impl std::io::Write for SlotWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            SlotWriter::File(writer) => writer.write(buf),
            SlotWriter::Stderr(writer) => writer.write(buf),
            SlotWriter::Discard => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            SlotWriter::File(writer) => writer.flush(),
            SlotWriter::Stderr(writer) => writer.flush(),
            SlotWriter::Discard => Ok(()),
        }
    }
}

impl<'a> fmt::MakeWriter<'a> for FileSlot {
    type Writer = SlotWriter;

    fn make_writer(&'a self) -> Self::Writer {
        match self.0.get() {
            Some(FileTarget::File(writer)) => SlotWriter::File(writer.clone()),
            Some(FileTarget::Stderr) => SlotWriter::Stderr(std::io::stderr()),
            Some(FileTarget::Discard) | None => SlotWriter::Discard,
        }
    }
}

/// 全体のsubscriberを設定できなかったとき（既にある等）のエラー（#760）
fn subscriber_init_error(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("failed to set the global tracing subscriber: {e}")
}

/// `subscriber`を全体のsubscriberに設定し、`log`クレートの記録も`tracing`に
/// 流す（PR #770のレビュー）。`try_init()`は、subscriberを設定した後に`log`の
/// 橋渡しを設定し、その失敗（使う側が既に`log`のloggerを設定している等）も
/// エラーにするので、subscriberが残ったまま`init_logging`が途中で戻り、
/// ファイルの書き先が決まらなくなっていた。橋渡しの失敗は警告だけにする
/// （この時点ではファイルの書き先がまだ無いので、標準エラー出力に直接書く）
fn set_global_subscriber<S>(subscriber: S) -> Result<()>
where
    S: tracing::Subscriber + Send + Sync + 'static,
{
    tracing::subscriber::set_global_default(subscriber).map_err(subscriber_init_error)?;
    if let Err(e) = tracing_log::LogTracer::init() {
        eprintln!("[mcp-rs] warning: records of the `log` crate are not logged: {e}");
    }
    Ok(())
}

/// 設定に従って、全体のsubscriberを組み立てて設定する。ファイルへの出力は
/// `file_slot`に書く（書き先は、設定できてから`init_logging`が入れる）。
/// コンソール（標準エラー出力。標準出力はSTDIOモードのMCPのJSON-RPCの流れ。
/// #755）とファイルは別々のlayerにし、ファイル側だけ`.with_ansi(false)`に
/// する（1つのlayerに束ねると、ファイルにエスケープコードが混入する）。
/// モジュール別分離・ハイブリッドは開発中なので、単一ファイルを使う
fn install_subscriber(
    config: &LogConfig,
    env_filter: EnvFilter,
    file_slot: &FileSlot,
) -> Result<()> {
    match (config.console_enabled, config.file_enabled) {
        (true, true) => set_global_subscriber(console_and_file_subscriber(
            env_filter,
            std::io::stderr,
            None,
            file_slot.clone(),
        )),
        (true, false) => set_global_subscriber(
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_env_filter(env_filter)
                .event_format(pid_formatter())
                .finish(),
        ),
        (false, true) => set_global_subscriber(
            tracing_subscriber::fmt()
                .with_env_filter(env_filter)
                .with_writer(file_slot.clone())
                .with_ansi(false)
                .event_format(pid_formatter())
                .finish(),
        ),
        // 最低限のコンソール出力（標準エラー出力へ。#755）
        (false, false) => set_global_subscriber(
            tracing_subscriber::fmt()
                .with_writer(std::io::stderr)
                .with_max_level(tracing::Level::WARN)
                .event_format(pid_formatter())
                .finish(),
        ),
    }
}

/// コンソールとファイルの両方に出すsubscriber。ファイル側は、spanの
/// フィールドの整形に別の型（[`FileFields`]）を使う（#774）。同じ型だと、
/// 先に動くコンソール側がANSIのエスケープ付きで整形した結果をspanに保存し、
/// ファイル側もそれをそのまま書く。`console_ansi`は、コンソールのANSIを
/// 決めるとき（テスト。`None`は既定のまま）
fn console_and_file_subscriber<C, F>(
    env_filter: EnvFilter,
    console: C,
    console_ansi: Option<bool>,
    file: F,
) -> impl tracing::Subscriber + Send + Sync + 'static
where
    C: for<'w> fmt::MakeWriter<'w> + Send + Sync + 'static,
    F: for<'w> fmt::MakeWriter<'w> + Send + Sync + 'static,
{
    let mut console_layer = fmt::layer()
        .with_writer(console)
        .event_format(pid_formatter());
    if let Some(ansi) = console_ansi {
        console_layer = console_layer.with_ansi(ansi);
    }
    let file_layer = fmt::layer()
        .with_writer(file)
        .with_ansi(false)
        .fmt_fields(FileFields::default())
        .event_format(pid_formatter());
    tracing_subscriber::registry()
        .with(env_filter)
        .with(console_layer)
        .with(file_layer)
}

/// ファイルのlayerのフィールドの整形（#774）。中身は`DefaultFields`と同じで、
/// 型だけを分ける（spanに保存する整形の結果を、コンソールと共有しない）
#[derive(Default)]
struct FileFields(fmt::format::DefaultFields);

impl<'writer> FormatFields<'writer> for FileFields {
    fn format_fields<R: tracing_subscriber::field::RecordFields>(
        &self,
        writer: Writer<'writer>,
        fields: R,
    ) -> std::fmt::Result {
        self.0.format_fields(writer, fields)
    }
}

/// モジュール分離設定の説明文を生成
fn format_module_separation(separation: &ModuleSeparation) -> String {
    match separation {
        ModuleSeparation::Single => "単一ファイル（mcp-rs.log）".to_string(),
        ModuleSeparation::Separated => {
            "モジュール別分離（core, wordpress, database等）".to_string()
        }
        ModuleSeparation::Hybrid => {
            "ハイブリッド（概要mcp-summary.log＋モジュール別詳細）".to_string()
        }
    }
}

/// 設定からログ保持ポリシーを解析
fn parse_retention_config(config: &crate::config::LogRetentionConfig) -> LogRetention {
    match config.policy.as_deref() {
        Some("days") => LogRetention::Days(config.days.unwrap_or(30)),
        Some("count") => LogRetention::Count(config.count.unwrap_or(10)),
        Some("size") => {
            let size_mb = config.size_mb.unwrap_or(100);
            LogRetention::Size(size_mb as u64 * 1024 * 1024)
        }
        _ => LogRetention::External, // デフォルトは外部管理
    }
}

/// 設定からモジュール分離ポリシーを解析
fn parse_module_separation_config(config: &crate::config::LogModuleConfig) -> ModuleSeparation {
    match config.separation.as_deref() {
        Some("single") => ModuleSeparation::Single,
        Some("separated") => ModuleSeparation::Separated,
        Some("hybrid") => ModuleSeparation::Hybrid,
        None => ModuleSeparation::Single,
        Some(other) => {
            // ログの準備の前なので、ここではまだ書けない。準備の後に書く（#898）
            if let Ok(mut unknown) = UNKNOWN_SEPARATION.lock() {
                *unknown = Some(other.to_string());
            }
            ModuleSeparation::Single
        }
    }
}

/// 設定の`separation`に書かれていた知らない値。ログの準備の後にWARNで知らせる
static UNKNOWN_SEPARATION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg(test)]
mod tests {
    use super::*;

    /// wingetで入れたときは、`AppData`の下の実行ファイルのフォルダではなく、
    /// ユーザー領域に書く（#634）
    #[cfg(windows)]
    #[test]
    fn test_log_dir_for_exe() {
        let user = PathBuf::from(r"C:\Users\me\.mcp-rs\logs");
        let winget = std::path::Path::new(
            r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\NTakatsu.McpRs_x\mcp-rs.exe",
        );
        assert_eq!(
            log_dir_for_exe(winget, Some(user.clone())),
            Some(user.clone())
        );
        assert_eq!(
            log_dir_for_exe(winget, None),
            Some(winget.with_file_name("logs"))
        );
        let other = std::path::Path::new(r"C:\tools\mcp-rs.exe");
        assert_eq!(
            log_dir_for_exe(other, Some(user)),
            Some(PathBuf::from(r"C:\tools\logs"))
        );
    }

    /// 分離ログはまだ作っていないので、何も選ばなければ単一ファイル。
    /// 知らない値も単一ファイルにし、後でWARNで知らせる（#898）
    #[test]
    fn test_module_separation_defaults_to_single() {
        assert!(matches!(
            LogConfig::default().module_separation,
            ModuleSeparation::Single
        ));
        let parse = |value: Option<&str>| {
            parse_module_separation_config(&crate::config::LogModuleConfig {
                separation: value.map(str::to_string),
            })
        };
        assert!(matches!(parse(None), ModuleSeparation::Single));
        assert!(matches!(parse(Some("single")), ModuleSeparation::Single));
        assert!(matches!(
            parse(Some("separated")),
            ModuleSeparation::Separated
        ));
        assert!(matches!(parse(Some("hybrid")), ModuleSeparation::Hybrid));
        assert!(matches!(parse(Some("seperated")), ModuleSeparation::Single));
        assert_eq!(
            UNKNOWN_SEPARATION.lock().unwrap().take().as_deref(),
            Some("seperated")
        );
        // 設定ファイルに何も書かないときの既定（McpConfig::default）も単一ファイル
        let config = crate::config::McpConfig::default();
        assert!(matches!(
            LogConfig::from_server_config(&config.server).module_separation,
            ModuleSeparation::Single
        ));
    }
    use tempfile::tempdir;

    /// 古いログを消すとき、今書いているファイルは消さず、数・大きさにも
    /// 数えない（#755）
    #[test]
    fn test_retention_keeps_the_active_log() {
        let dir = tempdir().unwrap();
        let active = dir.path().join("mcp-rs.log.2026-11-24");
        let old = dir.path().join("mcp-rs.log.2026-11-01");
        let protected = vec!["mcp-rs.log.2026-11-24".to_string()];
        // 古いファイルは、保持の処理を始める前に書かれたものにする（時刻の
        // 細かさで、始めた時刻と同じにならないように）
        let write = |path: &Path, bytes: usize| {
            fs::write(path, vec![b'x'; bytes]).unwrap();
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
        };

        // 今のファイルが上限を超えていても消さない。上限を超える古いものは消す
        write(&active, 100);
        write(&old, 60);
        cleanup_old_logs_by_size(dir.path(), 50, &protected, std::time::SystemTime::now()).unwrap();
        assert!(active.exists());
        assert!(!old.exists());

        // 今のファイルは数えないので、上限の範囲の古いファイルは残る
        write(&old, 10);
        cleanup_old_logs_by_size(dir.path(), 50, &protected, std::time::SystemTime::now()).unwrap();
        assert!(old.exists());

        // Count(0)でも、今のファイルは残す
        cleanup_old_logs_by_count(dir.path(), 0, &protected, std::time::SystemTime::now()).unwrap();
        assert!(active.exists());
        assert!(!old.exists());

        // 今のファイルが分からなければ、今までどおり
        cleanup_old_logs_by_count(dir.path(), 0, &[], std::time::SystemTime::now()).unwrap();
        assert!(!active.exists());

        // 保持の処理を始めた後に書かれたファイル（処理の間に日付が変わって
        // 切り替わった、新しい今のファイル）は、`active`と違っても消さない
        // （PR #756のレビュー）
        let switched = dir.path().join("mcp-rs.log.2026-11-25");
        fs::write(&switched, b"new").unwrap();
        fs::File::options()
            .write(true)
            .open(&switched)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
        cleanup_old_logs_by_count(dir.path(), 0, &protected, std::time::SystemTime::now()).unwrap();
        cleanup_old_logs_by_size(dir.path(), 0, &protected, std::time::SystemTime::now()).unwrap();
        cleanup_old_logs_by_age(
            dir.path(),
            0,
            &protected,
            std::time::SystemTime::now(),
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert!(switched.exists());
    }

    /// 保持の処理は、このロガーが作る名前の通常のファイルだけを消す（#759）。
    /// 名前が似た別のファイル（`mcp-rs-backup.log`等）・フォルダは消さない
    #[test]
    fn test_retention_deletes_only_files_this_logger_creates() {
        let dir = tempdir().unwrap();
        let ours = [
            "mcp-rs.log",
            "mcp-rs.log.2026-11-01",
            "mcp-rs.log.2026-11-01-05",
        ];
        let others = [
            "mcp-rs-backup.log",
            "mcp-rs.log.bak",
            "mcp-rs.2026-11-01.log",
        ];
        // 更新時刻を過去にし、比べる時刻と重ならないようにする（#774。名前の
        // 規則だけを確かめる）
        for name in ours.iter().chain(&others) {
            let path = dir.path().join(name);
            fs::write(&path, b"x").unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
        }
        fs::create_dir(dir.path().join("mcp-rs.log.2026-10-01")).unwrap();

        cleanup_old_logs_by_count(dir.path(), 0, &[], std::time::SystemTime::now()).unwrap();

        for name in ours {
            assert!(!dir.path().join(name).exists(), "{name}");
        }
        for name in others {
            assert!(dir.path().join(name).exists(), "{name}");
        }
        assert!(dir.path().join("mcp-rs.log.2026-10-01").is_dir());
    }

    /// 今の期間と1つ前の期間のファイルは、自分が書いていなくても消さない
    /// （#759。同じフォルダを使う別のプロセスが、まだ開いているため）
    #[test]
    fn test_protected_log_names_include_current_and_previous_period() {
        use chrono::TimeZone;
        // どのrotationの形も出す（別のプロセスは別の設定かもしれない）
        let now = chrono::Utc.with_ymd_and_hms(2026, 1, 10, 0, 30, 0).unwrap();
        let active = Path::new("/logs/mcp-rs.log.2026-01-08");
        assert_eq!(
            protected_log_names(Some(active), &now),
            vec![
                "mcp-rs.log",
                "mcp-rs.log.2026-01-10",
                "mcp-rs.log.2026-01-09",
                "mcp-rs.log.2026-01-10-00",
                "mcp-rs.log.2026-01-09-23",
                "mcp-rs.log.2026-01-08"
            ]
        );
        // 前の日は暦で戻す（月・年の境目も）
        let now = chrono::Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap();
        assert!(protected_log_names(None, &now).contains(&"mcp-rs.log.2026-02-28".to_string()));
        let now = chrono::Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
        let names = protected_log_names(None, &now);
        assert!(names.contains(&"mcp-rs.log.2026-12-31".to_string()));
        assert!(names.contains(&"mcp-rs.log.2026-12-31-23".to_string()));
    }

    #[test]
    fn test_count_zero_keeps_previous_hour_but_removes_older_hour() {
        use chrono::TimeZone;

        let now = chrono::Utc.with_ymd_and_hms(2026, 1, 10, 0, 30, 0).unwrap();
        let dir = tempdir().unwrap();
        let previous_hour = dir.path().join("mcp-rs.log.2026-01-09-23");
        let older_hour = dir.path().join("mcp-rs.log.2026-01-09-22");
        for path in [&previous_hour, &older_hour] {
            fs::File::create(path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
                .unwrap();
        }
        let names = protected_log_names(None, &now);
        cleanup_old_logs_by_count(dir.path(), 0, &names, std::time::SystemTime::now()).unwrap();

        assert!(previous_hour.exists());
        assert!(!older_hour.exists());
    }

    #[test]
    fn test_protected_daily_log_uses_previous_calendar_date() {
        use chrono::TimeZone;

        // TZ=America/New_York では前日が23時間で、前日の02:30は存在しない。
        for hour in [0, 2] {
            let now = chrono::Local
                .with_ymd_and_hms(2026, 3, 9, hour, 30, 0)
                .earliest()
                .unwrap();
            let names = protected_log_names(None, &now);
            assert!(names.iter().any(|name| name == "mcp-rs.log.2026-03-08"));
            assert!(!names.iter().any(|name| name == "mcp-rs.log.2026-03-07"));
        }
    }

    #[test]
    fn test_protected_hourly_log_uses_previous_distinct_hour() {
        use chrono::TimeZone;

        // TZ=America/New_York ではこの日の01:30を2度通る。
        let now = chrono::Local
            .with_ymd_and_hms(2026, 11, 1, 1, 30, 0)
            .latest()
            .unwrap();
        let names = protected_log_names(None, &now);
        assert!(names.iter().any(|name| name == "mcp-rs.log.2026-11-01-00"));
    }

    /// 保持の処理を始めた（保護する名前を決めた）後に書かれたファイルは、
    /// 保護する名前に無くても消さない（PR #761のレビュー。間に期間の境目を
    /// 越え、別のプロセスが新しい期間のファイルに書いた場合）
    #[test]
    fn test_retention_keeps_files_written_after_it_started() {
        let dir = tempdir().unwrap();
        let started = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        let next_period = dir.path().join("mcp-rs.log.2026-01-01-11");
        fs::write(&next_period, b"x").unwrap();

        cleanup_old_logs_by_count(dir.path(), 0, &[], started).unwrap();
        cleanup_old_logs_by_size(dir.path(), 0, &[], started).unwrap();
        cleanup_old_logs_by_age(dir.path(), 0, &[], started, started).unwrap();

        assert!(next_period.exists());
    }

    /// 消す直前に更新時刻を確かめ直し、集めた後に書かれていれば消さない
    /// （PR #761のレビュー）
    #[test]
    fn test_remove_old_log_skips_files_written_after_collection() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("mcp-rs.log.2000-01-01");
        fs::write(&path, b"x").unwrap();
        let collected = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        // 集めた後（`collected`の後）に書かれた
        assert!(!remove_old_log(&path, collected).unwrap());
        assert!(path.exists());
        // 集めた時点より前のまま
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(collected - std::time::Duration::from_secs(60))
            .unwrap();
        assert!(remove_old_log(&path, collected).unwrap());
        assert!(!path.exists());
    }

    /// 古い期間の名前でも、1期間の間に書かれたファイルは消さない（PR #761の
    /// レビュー。切り替えに失敗した別のプロセスが書き続けている）。それより
    /// 前に書かれたものは消す
    #[test]
    fn test_retention_keeps_recently_written_old_files() {
        let dir = tempdir().unwrap();
        let stuck = dir.path().join("mcp-rs.log.2000-01-01-05");
        let idle = dir.path().join("mcp-rs.log.2000-01-02-05");
        fs::write(&stuck, b"x").unwrap();
        fs::write(&idle, b"x").unwrap();
        fs::File::options()
            .write(true)
            .open(&stuck)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 60))
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&idle)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600))
            .unwrap();
        for retention in [
            LogRetention::Count(0),
            LogRetention::Size(0),
            LogRetention::Days(0),
        ] {
            let config = LogConfig::default()
                .with_rotation(LogRotation::Hourly)
                .with_retention(retention);
            apply_retention_policy(&config, dir.path(), None).unwrap();
            assert!(stuck.exists());
        }
        assert!(!idle.exists());
    }

    /// 切り替えたときの保持の処理は、別のスレッドで古いログを消し、新しい
    /// ファイル・今と1つ前の期間のファイルは残す（#759）
    #[test]
    fn test_retention_on_rollover_removes_old_logs() {
        let dir = tempdir().unwrap();
        let now = chrono::Local::now();
        let daily = |time: &chrono::NaiveDateTime| {
            local_rolling::file_name_for(LOG_FILE_PREFIX, &LogRotation::Daily, time)
        };
        let current = daily(&now.naive_local());
        let previous = daily(
            &now.naive_local()
                .checked_sub_days(chrono::Days::new(1))
                .unwrap(),
        );
        let old = "mcp-rs.log.2000-01-01";
        for name in [current.as_str(), previous.as_str(), old] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        // 最近書かれたファイルは消さないので、古いファイルは2日前に書いたことにする
        fs::File::options()
            .write(true)
            .open(dir.path().join(old))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86400))
            .unwrap();
        let config = LogConfig::default()
            .with_rotation(LogRotation::Daily)
            .with_retention(LogRetention::Count(0));
        assert!(retention_on_rollover(&config, dir.path()).is_some());
        assert!(retention_on_rollover(
            &config.clone().with_retention(LogRetention::External),
            dir.path()
        )
        .is_none());

        spawn_retention(&config, dir.path(), &dir.path().join(&current))
            .unwrap()
            .join()
            .unwrap();

        assert!(dir.path().join(&current).exists());
        assert!(dir.path().join(&previous).exists());
        assert!(!dir.path().join(old).exists());
    }

    /// `XDG_STATE_HOME`は、絶対パスのときだけ使う（#741）
    #[test]
    fn test_unix_state_dir_ignores_empty_or_relative_xdg_state_home() {
        let home = || Some(std::ffi::OsString::from("/home/u"));
        let from_home = Some(PathBuf::from("/home/u/.local/state/mcp-rs"));
        assert_eq!(unix_state_dir(None, home()), from_home);
        assert_eq!(unix_state_dir(Some("".into()), home()), from_home);
        assert_eq!(unix_state_dir(Some("state".into()), home()), from_home);
        assert_eq!(unix_state_dir(Some("".into()), None), None);
        #[cfg(not(windows))]
        assert_eq!(
            unix_state_dir(Some("/var/state".into()), home()),
            Some(PathBuf::from("/var/state/mcp-rs"))
        );
    }

    #[test]
    fn test_log_config_default() {
        let config = LogConfig::default();
        assert_eq!(config.level, "info");
        assert!(config.console_enabled);
        assert!(config.file_enabled);
    }

    #[test]
    fn test_log_config_from_server_config() {
        let server_config = crate::config::ServerConfig {
            check_updates: None,
            reload_plugins: None,
            bind_addr: None,
            stdio: None,
            log_level: Some("debug".to_string()),
            log_retention: None,
            log_module: None,
        };

        let log_config = LogConfig::from_server_config(&server_config);
        assert_eq!(log_config.level, "debug");
    }

    /// ログディレクトリが存在するが書き込めない場合（Windowsでは権限不足
    /// 等で再現されるが、ここでは「親パスがディレクトリでない」という
    /// 同種の書き込み不可条件で再現する）に、パニックせず`Err`を返す
    /// ことを確認する回帰テスト。以前は`rolling::daily()`等の便利関数が
    /// 内部で`.expect()`しており、この状況でサーバーごとパニックしていた。
    #[test]
    fn test_build_file_appender_returns_err_instead_of_panicking_when_unwritable() {
        let temp_dir = tempdir().unwrap();
        let not_a_dir = temp_dir.path().join("not_a_directory");
        fs::write(&not_a_dir, b"this is a file, not a directory").unwrap();

        let result = build_file_appender(&not_a_dir, &LogRotation::Daily, "mcp-rs.log");
        assert!(
            result.is_err(),
            "writing into a non-directory path must return Err, not panic"
        );
    }

    #[test]
    fn test_build_file_appender_succeeds_for_writable_directory() {
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("logs");
        fs::create_dir_all(&log_dir).unwrap();

        let result = build_file_appender(&log_dir, &LogRotation::Daily, "mcp-rs.log");
        assert!(result.is_ok());
    }

    /// 新しく作るログのフォルダは700（#543）
    #[cfg(unix)]
    #[test]
    fn test_log_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("a").join("logs");
        ensure_log_dir(&log_dir).unwrap();
        let mode = fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    /// Unix系では、共有の一時フォルダにログを書かない（#543）
    #[test]
    fn test_fallback_uses_temp_dir_only_on_windows() {
        // 候補の一覧全体を比べる（#724、PR #730のレビュー。一時フォルダの
        // 下か、一時フォルダの候補と同じかで比べると、`XDG_STATE_HOME`・
        // `TMPDIR`の置き場所によっては、ユーザーの候補にも当たった）
        let mut expected: Vec<PathBuf> = user_log_dir().into_iter().collect();
        expected.push(PathBuf::from("logs"));
        if cfg!(windows) {
            expected.push(std::env::temp_dir().join("mcp-rs").join("logs"));
        }
        assert_eq!(fallback_log_dir_candidates(), expected);
    }

    #[test]
    fn test_ensure_log_dir() {
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("test_logs");

        assert!(ensure_log_dir(&log_dir).is_ok());
        assert!(log_dir.exists());
    }

    #[test]
    fn test_log_destination_summary_formats() {
        // パス区切り文字はプラットフォーム依存（Windowsでは`\`）のため、
        // 期待値はリテラル文字列ではなく`PathBuf::join`で組み立てる。
        let plain_dir = PathBuf::from("var").join("log").join("mcp-rs");
        let plain = LogDestination {
            dir: Some(plain_dir.clone()),
            rotation: LogRotation::Never,
            fallback_reason: None,
            active_file: None,
        };
        assert_eq!(
            plain.summary(),
            plain_dir.join("mcp-rs.log").display().to_string()
        );

        let fallback_dir = PathBuf::from("home")
            .join("user")
            .join(".local")
            .join("state")
            .join("mcp-rs")
            .join("logs");
        let fallback = LogDestination {
            dir: Some(fallback_dir.clone()),
            rotation: LogRotation::Never,
            fallback_reason: Some("/var/log/mcp-rs is not writable: Permission denied".to_string()),
            active_file: None,
        };
        assert_eq!(
            fallback.summary(),
            format!(
                "{} (fallback: /var/log/mcp-rs is not writable: Permission denied)",
                fallback_dir.join("mcp-rs.log").display()
            )
        );

        // 全候補失敗時は理由を問わず固定の文言にする（ユーザー要求の
        // 文言に合わせる）
        let disabled = LogDestination {
            dir: None,
            rotation: LogRotation::Never,
            fallback_reason: Some("ignored for disabled case".to_string()),
            active_file: None,
        };
        assert_eq!(
            disabled.summary(),
            "disabled (no writable location found; logging to stderr only)"
        );
    }

    #[test]
    fn test_log_destination_detailed_status_reports_size_and_missing_file() {
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("logs");
        fs::create_dir_all(&log_dir).unwrap();
        fs::write(log_dir.join("mcp-rs.log"), b"hello world").unwrap();

        let existing = LogDestination {
            dir: Some(log_dir.clone()),
            rotation: LogRotation::Never,
            fallback_reason: None,
            active_file: None,
        };
        let status = existing.detailed_status();
        assert!(status.contains("exists"));
        assert!(status.contains("KB"));
        assert!(status.contains("last write"));

        // 書き込みに「成功した」はずのディレクトリに実ファイルが無い場合
        // （例: MSIXのパス仮想化でリダイレクトされていた場合）を再現する。
        let missing_dir = temp_dir.path().join("never_actually_written");
        let missing = LogDestination {
            dir: Some(missing_dir),
            rotation: LogRotation::Never,
            fallback_reason: None,
            active_file: None,
        };
        assert!(missing.detailed_status().contains("MISSING on disk"));
    }

    /// 第一候補への書き込みが失敗した場合に、次の候補へ実際に
    /// フォールバックし、失敗理由を記録することを確認する回帰テスト。
    #[test]
    fn test_resolve_log_destination_falls_back_to_next_candidate_on_failure() {
        let temp_dir = tempdir().unwrap();
        let unwritable = temp_dir.path().join("not_a_directory");
        fs::write(&unwritable, b"not a directory").unwrap();
        let writable = temp_dir.path().join("writable_logs");

        let (appender, destination) = resolve_log_destination_from_candidates(
            &[unwritable.clone(), writable.clone()],
            1,
            &LogRotation::Never,
            "started",
        );

        assert!(appender.is_some());
        assert_eq!(destination.dir, Some(writable.clone()));
        assert_eq!(
            destination.current_file_path(),
            Some(writable.join("mcp-rs.log"))
        );
        // 実際にファイルへ書き込まれ、readbackで確認できていること
        let status = destination.detailed_status();
        assert!(status.contains("exists"));
        assert!(!status.contains("MISSING"));

        let reason = destination
            .fallback_reason
            .expect("fallback to the 2nd candidate must record why the 1st one failed");
        assert!(reason.contains(&unwritable.display().to_string()));
    }

    #[test]
    fn test_resolve_log_destination_no_fallback_reason_when_first_candidate_succeeds() {
        let temp_dir = tempdir().unwrap();
        let writable = temp_dir.path().join("logs");

        let (appender, destination) = resolve_log_destination_from_candidates(
            std::slice::from_ref(&writable),
            1,
            &LogRotation::Never,
            "started",
        );

        assert!(appender.is_some());
        assert!(destination.fallback_reason.is_none());
        assert_eq!(
            destination.summary(),
            writable.join("mcp-rs.log").display().to_string()
        );
    }

    #[test]
    fn test_resolve_log_destination_disabled_when_all_candidates_fail() {
        let temp_dir = tempdir().unwrap();
        let unwritable1 = temp_dir.path().join("bad1");
        let unwritable2 = temp_dir.path().join("bad2");
        fs::write(&unwritable1, b"not a directory").unwrap();
        fs::write(&unwritable2, b"not a directory").unwrap();

        let (appender, destination) = resolve_log_destination_from_candidates(
            &[unwritable1, unwritable2],
            1,
            &LogRotation::Never,
            "started",
        );

        assert!(appender.is_none());
        assert_eq!(destination.dir, None);
        assert_eq!(
            destination.summary(),
            "disabled (no writable location found; logging to stderr only)"
        );
    }

    /// 実行ファイルのフォルダ（1番目）に書けず、ユーザー領域（2番目）を
    /// 使った場合は、どちらも通常の出力先なのでフォールバックとして
    /// 報告しない（Program Filesにインストールした場合, #441）。
    #[test]
    fn test_resolve_log_destination_no_fallback_reason_within_normal_candidates() {
        let temp_dir = tempdir().unwrap();
        let exe_dir_logs = temp_dir.path().join("program_files_logs");
        fs::write(&exe_dir_logs, b"not a directory").unwrap();
        let user_logs = temp_dir.path().join("user_logs");

        let (appender, destination) = resolve_log_destination_from_candidates(
            &[exe_dir_logs, user_logs.clone()],
            2,
            &LogRotation::Never,
            "started",
        );

        assert!(appender.is_some());
        assert_eq!(destination.dir, Some(user_logs.clone()));
        assert!(destination.fallback_reason.is_none());
        assert_eq!(
            destination.summary(),
            user_logs.join("mcp-rs.log").display().to_string()
        );
    }

    /// 通常の出力先（実行ファイルのフォルダとユーザー領域）のどちらにも
    /// 書けずに3番目以降を使った場合は、ユーザー領域に書けなかった理由を
    /// フォールバックの理由として報告する。
    #[test]
    fn test_resolve_log_destination_reports_user_dir_failure_when_falling_back() {
        let temp_dir = tempdir().unwrap();
        let exe_dir_logs = temp_dir.path().join("program_files_logs");
        let user_logs = temp_dir.path().join("user_logs");
        fs::write(&exe_dir_logs, b"not a directory").unwrap();
        fs::write(&user_logs, b"not a directory").unwrap();
        let temp_logs = temp_dir.path().join("temp_logs");

        let (appender, destination) = resolve_log_destination_from_candidates(
            &[exe_dir_logs.clone(), user_logs.clone(), temp_logs.clone()],
            2,
            &LogRotation::Never,
            "started",
        );

        assert!(appender.is_some());
        assert_eq!(destination.dir, Some(temp_logs));
        let reason = destination
            .fallback_reason
            .expect("falling back beyond the user dir must record why");
        assert!(reason.contains(&user_logs.display().to_string()));
        assert!(!reason.contains(&exe_dir_logs.display().to_string()));
    }

    /// 起動マーカー行がバージョン・PIDを含んだ固定フォーマットで
    /// ログファイルへ書き込まれ、readback確認（`fs::metadata`）にも
    /// 成功することを確認する。
    #[test]
    fn test_write_startup_marker_contains_version_and_pid() {
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("logs");
        fs::create_dir_all(&log_dir).unwrap();

        let mut appender =
            build_file_appender(&log_dir, &LogRotation::Never, "mcp-rs.log").unwrap();
        let result = write_startup_marker(&mut appender, "started");
        assert!(result.is_ok());
        drop(appender);

        let contents = fs::read_to_string(log_dir.join("mcp-rs.log")).unwrap();
        assert!(contents.starts_with("=== mcp-rs "));
        assert!(contents.contains(env!("CARGO_PKG_VERSION")));
        assert!(contents.contains(&std::process::id().to_string()));
        assert!(contents.contains(&format!("/ instance {} /", instance_id())));
        // started atとinstanceは同じ1つの起動時刻から作る（秒がずれない）
        let started = started_at();
        assert!(contents.contains(&format!(
            "started at {} /",
            started.format("%Y-%m-%dT%H:%M:%S%.3f%:z")
        )));
        assert!(instance_id().ends_with(&started.format("%Y%m%dT%H%M%S").to_string()));
    }

    /// 全体のsubscriberが既にあれば、panicせずにエラーを返す。起動マーカーを
    /// 書かず、出力先も公開しない（#760）
    #[test]
    fn test_init_logging_returns_an_error_when_a_subscriber_is_set() {
        // このテストのプロセスの全体のsubscriberにする。他のテストは、
        // 全体のsubscriberを設定しない
        let _ =
            tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::default());
        let temp_dir = tempdir().unwrap();
        let log_dir = temp_dir.path().join("logs");
        for console_enabled in [true, false] {
            for file_enabled in [true, false] {
                let config = LogConfig::default()
                    .with_log_dir(&log_dir)
                    .with_console(console_enabled)
                    .with_file(file_enabled);
                let result = init_logging(&config);
                assert!(result.is_err(), "{console_enabled} {file_enabled}");
            }
        }
        assert!(!log_dir.exists());
        assert!(current_log_destination().is_none());
    }

    /// 切り替えたときの見出しの行は、起動したときと同じ形で`continued`になる
    #[test]
    fn test_header_line_for_continued() {
        let at = chrono::Local::now();
        let path = PathBuf::from("logs").join("mcp-rs.log.2026-11-11");
        let line = header_line("continued", &at, &path);

        assert_eq!(
            line,
            format!(
                "=== mcp-rs {} continued at {} / pid {} / instance {} / log: {} ===\n",
                env!("CARGO_PKG_VERSION"),
                at.format("%Y-%m-%dT%H:%M:%S%.3f%:z"),
                std::process::id(),
                instance_id(),
                path.display()
            )
        );
    }

    /// instance_idは`<pid>-<YYYYMMDDTHHMMSS>`の形で、何度呼んでも同じ（#468）
    #[test]
    fn test_instance_id_is_pid_and_start_time_and_stable() {
        let id = instance_id();
        let (pid, started) = id.split_once('-').unwrap();
        assert_eq!(pid, std::process::id().to_string());
        assert!(chrono::NaiveDateTime::parse_from_str(started, "%Y%m%dT%H%M%S").is_ok());
        assert_eq!(instance_id(), id);
    }

    /// `resolved_log_filename`が各ローテーション設定で期待する命名規則
    /// （ローカル時刻の日付、`mcp-rs.log.YYYY-MM-DD`等）を返すこと
    /// を確認する。
    #[test]
    fn test_resolved_log_filename_matches_rotation_naming() {
        assert_eq!(resolved_log_filename(&LogRotation::Never), "mcp-rs.log");

        let daily = resolved_log_filename(&LogRotation::Daily);
        assert!(daily.starts_with("mcp-rs.log."));
        assert_eq!(daily.len(), "mcp-rs.log.".len() + "YYYY-MM-DD".len());

        let hourly = resolved_log_filename(&LogRotation::Hourly);
        assert!(hourly.starts_with("mcp-rs.log."));
        assert_eq!(hourly.len(), "mcp-rs.log.".len() + "YYYY-MM-DD-HH".len());
    }

    #[test]
    fn test_log_stats_format_size() {
        let mut stats = LogStats {
            total_size: 1024,
            ..Default::default()
        };
        assert_eq!(stats.format_size(), "1.00 KB");

        stats.total_size = 1024 * 1024;
        assert_eq!(stats.format_size(), "1.00 MB");

        stats.total_size = 1536; // 1.5 KB
        assert_eq!(stats.format_size(), "1.50 KB");
    }

    /// コンソールとファイルの両方に出すとき、ファイルのspanのフィールドに
    /// コンソールのANSIのエスケープが混ざらない（#774）
    #[test]
    fn test_file_span_fields_have_no_ansi_escapes() {
        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let console = Buffer::default();
        let file = Buffer::default();
        let subscriber = {
            let (console, file) = (console.clone(), file.clone());
            console_and_file_subscriber(
                EnvFilter::new("info"),
                move || console.clone(),
                Some(true),
                move || file.clone(),
            )
        };
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("request", key = 1);
            let _entered = span.enter();
            tracing::info!("inside");
        });

        let file = String::from_utf8(file.0.lock().unwrap().clone()).unwrap();
        assert!(file.contains("key=1"), "{file}");
        assert!(!file.contains('\x1b'), "{file:?}");
        // コンソールはANSIで整形している（共有すると、ファイルに混ざる）
        assert!(console.0.lock().unwrap().contains(&0x1b));
    }
}
