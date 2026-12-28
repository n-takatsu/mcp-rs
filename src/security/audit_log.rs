//! 包括的監査ログシステム
//! セキュリティイベント、攻撃の試み、システムアクセスの詳細な記録

use crate::error::SecurityError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;
use tokio::sync::{Mutex, RwLock, Semaphore};
use uuid::Uuid;

/// 監査ログエントリのレベル
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AuditLevel {
    /// 情報レベル - 通常のアクセス・操作
    Info,
    /// 警告レベル - 疑わしい活動
    Warning,
    /// エラーレベル - セキュリティ違反
    Error,
    /// 重大レベル - システムに対する脅威
    Critical,
}

impl fmt::Display for AuditLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuditLevel::Info => write!(f, "INFO"),
            AuditLevel::Warning => write!(f, "WARN"),
            AuditLevel::Error => write!(f, "ERROR"),
            AuditLevel::Critical => write!(f, "CRITICAL"),
        }
    }
}

/// 監査ログカテゴリ
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum AuditCategory {
    /// 認証関連イベント
    Authentication,
    /// 認可関連イベント
    Authorization,
    /// データアクセス
    DataAccess,
    /// セキュリティ攻撃
    SecurityAttack,
    /// システム設定変更
    ConfigChange,
    /// ネットワークアクティビティ
    NetworkActivity,
    /// エラー・例外
    Error,
}

impl fmt::Display for AuditCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuditCategory::Authentication => write!(f, "AUTH"),
            AuditCategory::Authorization => write!(f, "AUTHZ"),
            AuditCategory::DataAccess => write!(f, "DATA"),
            AuditCategory::SecurityAttack => write!(f, "ATTACK"),
            AuditCategory::ConfigChange => write!(f, "CONFIG"),
            AuditCategory::NetworkActivity => write!(f, "NETWORK"),
            AuditCategory::Error => write!(f, "ERROR"),
        }
    }
}

/// 監査ログエントリ
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    /// 一意の識別子
    pub id: Uuid,
    /// タイムスタンプ（UTC）
    pub timestamp: DateTime<Utc>,
    /// ログレベル
    pub level: AuditLevel,
    /// カテゴリ
    pub category: AuditCategory,
    /// イベントの説明
    pub message: String,
    /// ユーザーID（存在する場合）
    pub user_id: Option<String>,
    /// セッションID（存在する場合）
    pub session_id: Option<String>,
    /// IPアドレス
    pub ip_address: Option<String>,
    /// ユーザーエージェント
    pub user_agent: Option<String>,
    /// 追加のメタデータ。どのプロセスが記録したかを示す`pid`と`instance`
    /// （`crate::logging::instance_id`、通常のログの起動時の見出しの行と
    /// 同じ値）を常に含む。キーの順に並べる（ファイルの行ごとに順序が
    /// 変わらないように）
    pub metadata: BTreeMap<String, String>,
    /// 要求されたリソース
    pub resource: Option<String>,
    /// 実行されたアクション
    pub action: Option<String>,
    /// 結果（成功/失敗）
    pub result: Option<String>,
}

/// どのプロセスが記録したかを示すメタデータ（`pid`と`instance`）。
/// Claude Desktopはmcp-rsを2つのプロセスとして起動することがあり、
/// Windowsはpidを使い回すので、`instance`（pidと起動時刻）で通常のログの
/// 起動時の見出しの行と突き合わせる（#468）。
fn process_metadata() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("pid".to_string(), std::process::id().to_string()),
        (
            "instance".to_string(),
            crate::logging::instance_id().to_string(),
        ),
    ])
}

impl AuditLogEntry {
    /// 新しい監査ログエントリを作成
    pub fn new(level: AuditLevel, category: AuditCategory, message: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            level,
            category,
            message,
            user_id: None,
            session_id: None,
            ip_address: None,
            user_agent: None,
            metadata: process_metadata(),
            resource: None,
            action: None,
            result: None,
        }
    }

    /// ユーザー情報を設定
    pub fn with_user(mut self, user_id: String) -> Self {
        self.user_id = Some(user_id);
        self
    }

    /// セッション情報を設定
    pub fn with_session(mut self, session_id: String) -> Self {
        self.session_id = Some(session_id);
        self
    }

    /// リクエスト情報を設定
    pub fn with_request_info(mut self, ip: String, user_agent: String) -> Self {
        self.ip_address = Some(ip);
        self.user_agent = Some(user_agent);
        self
    }

    /// リソースとアクションを設定
    pub fn with_action(mut self, resource: String, action: String) -> Self {
        self.resource = Some(resource);
        self.action = Some(action);
        self
    }

    /// 結果を設定
    pub fn with_result(mut self, result: String) -> Self {
        self.result = Some(result);
        self
    }

    /// メタデータを追加
    pub fn add_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }
}

/// 監査ログ統計情報
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditStatistics {
    /// 総ログエントリ数
    pub total_entries: u64,
    /// レベル別エントリ数
    pub entries_by_level: HashMap<AuditLevel, u64>,
    /// カテゴリ別エントリ数
    pub entries_by_category: HashMap<AuditCategory, u64>,
    /// 過去24時間のエントリ数
    pub entries_last_24h: u64,
    /// 最初のエントリのタイムスタンプ
    pub first_entry_time: Option<DateTime<Utc>>,
    /// 最後のエントリのタイムスタンプ
    pub last_entry_time: Option<DateTime<Utc>>,
}

/// 監査ログフィルター条件
#[derive(Debug, Clone, Default)]
pub struct AuditFilter {
    /// 開始時刻
    pub start_time: Option<DateTime<Utc>>,
    /// 終了時刻
    pub end_time: Option<DateTime<Utc>>,
    /// ログレベル
    pub levels: Option<Vec<AuditLevel>>,
    /// カテゴリ
    pub categories: Option<Vec<AuditCategory>>,
    /// ユーザーID
    pub user_id: Option<String>,
    /// IPアドレス
    pub ip_address: Option<String>,
    /// 検索キーワード
    pub keyword: Option<String>,
}

/// 監査ログシステム設定
#[derive(Debug, Clone)]
pub struct AuditConfig {
    /// メモリ内保持する最大エントリ数
    pub max_memory_entries: usize,
    /// ログレベルフィルター（これ以下のレベルは記録しない）
    pub min_log_level: AuditLevel,
    /// ファイル出力を有効にするか（`log_file_path`も必要）
    pub enable_file_output: bool,
    /// ログファイルパス
    pub log_file_path: Option<String>,
    /// JSON形式で出力するか
    pub json_format: bool,
    /// サイズでローテーションするか
    pub rotation_enabled: bool,
    /// この大きさ（バイト）を超える前に、ファイルをローテーションする
    pub rotation_size: u64,
    /// ローテーションで残す古いファイルの数（`audit.log.1`〜）
    pub max_files: u32,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            max_memory_entries: 10000,
            min_log_level: AuditLevel::Info,
            // 既定ではファイルに書かない（メモリのみ）。以前は作業フォルダの
            // `audit.log`に書いていたが、作業フォルダは起動のしかたで変わり、
            // 書き込めない場所では記録されなかった。本体は設定の`[audit]`から
            // 書き込み先を決める（#416）
            enable_file_output: false,
            log_file_path: None,
            json_format: true,
            rotation_enabled: true,
            rotation_size: 100 * 1024 * 1024, // 100MB
            max_files: 5,
        }
    }
}

/// 監査ログシステム
#[derive(Debug)]
pub struct AuditLogger {
    /// 設定
    config: AuditConfig,
    /// メモリ内ログエントリ
    entries: Arc<RwLock<Vec<AuditLogEntry>>>,
    /// 統計情報
    statistics: Arc<Mutex<AuditStatistics>>,
    /// ファイルへの書き込み（とローテーション）を1件ずつにする
    file_lock: Arc<Mutex<()>>,
    /// ファイルへの書き込みの待ち件数の上限（[`MAX_PENDING_WRITES`]、#945）
    pending_writes: Arc<Semaphore>,
}

/// ファイルへの書き込みを待つ記録の数の上限（#945）。要求は、期限が来ると
/// 書き込みを待たずに終わるので、ほかのプロセスがファイルを長くロックして
/// いると、待つ記録がたまる。メモリを使い続けないようにする
const MAX_PENDING_WRITES: usize = 1000;

impl AuditLogger {
    /// 新しい監査ログシステムを作成
    pub fn new(config: AuditConfig) -> Self {
        Self {
            config,
            entries: Arc::new(RwLock::new(Vec::new())),
            statistics: Arc::new(Mutex::new(AuditStatistics {
                total_entries: 0,
                entries_by_level: HashMap::new(),
                entries_by_category: HashMap::new(),
                entries_last_24h: 0,
                first_entry_time: None,
                last_entry_time: None,
            })),
            file_lock: Arc::new(Mutex::new(())),
            pending_writes: Arc::new(Semaphore::new(MAX_PENDING_WRITES)),
        }
    }

    /// ファイルに書く設定なら、その書き込み先。
    pub fn file_path(&self) -> Option<&str> {
        if self.config.enable_file_output {
            self.config.log_file_path.as_deref()
        } else {
            None
        }
    }

    /// ファイルに書く設定なら、書き込めるかを確かめる（起動時に、書き
    /// 込めない場合を知らせるため）。フォルダが無ければ作る。
    pub async fn check_file_output(&self) -> Result<(), String> {
        let Some(path) = self.file_path() else {
            return Ok(());
        };
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                create_private_dir_all(parent)
                    .await
                    .map_err(|e| format!("could not create {}: {}", parent.display(), e))?;
            }
        }
        private_append_options()
            .open(path)
            .await
            .map_err(|e| format!("could not open {}: {}", path, e))?;
        // 書くたびに使うロックのファイルも、開けるか確かめる（#741）
        let lock = lock_file_path(path);
        tokio::fs::OpenOptions::from(lock_file_options())
            .open(&lock)
            .await
            .map(|_| ())
            .map_err(|e| format!("could not open {}: {}", lock, e))
    }

    /// デフォルト設定で監査ログシステムを作成
    pub fn with_defaults() -> Self {
        Self::new(AuditConfig::default())
    }

    /// ログエントリを記録
    pub async fn log(&self, entry: AuditLogEntry) -> Result<(), SecurityError> {
        // レベルフィルタリング
        if entry.level < self.config.min_log_level {
            return Ok(());
        }

        // メモリに保存
        {
            let mut entries = self.entries.write().await;
            entries.push(entry.clone());

            // メモリ制限チェック
            if entries.len() > self.config.max_memory_entries {
                entries.remove(0); // 古いエントリを削除
            }
        }

        // 統計更新
        {
            let mut stats = self.statistics.lock().await;
            stats.total_entries += 1;

            *stats
                .entries_by_level
                .entry(entry.level.clone())
                .or_insert(0) += 1;
            *stats
                .entries_by_category
                .entry(entry.category.clone())
                .or_insert(0) += 1;

            if stats.first_entry_time.is_none() {
                stats.first_entry_time = Some(entry.timestamp);
            }
            stats.last_entry_time = Some(entry.timestamp);

            // 過去24時間のエントリ数を更新
            let now = Utc::now();
            let yesterday = now - chrono::Duration::hours(24);
            if entry.timestamp > yesterday {
                stats.entries_last_24h += 1;
            }
        }

        // ファイル出力（設定されている場合）
        if let Some(path) = self.file_path() {
            match self.file_line(&entry) {
                Ok(line) => self.write_to_file(path.to_string(), line).await,
                Err(e) => eprintln!("Failed to write audit log to file: {}", e),
            }
        }

        Ok(())
    }

    /// セキュリティ攻撃ログ
    pub async fn log_security_attack(
        &self,
        attack_type: &str,
        details: &str,
        ip: Option<String>,
        user_agent: Option<String>,
    ) -> Result<(), SecurityError> {
        let mut entry = AuditLogEntry::new(
            AuditLevel::Critical,
            AuditCategory::SecurityAttack,
            format!("Security attack detected: {} - {}", attack_type, details),
        );

        if let Some(ip) = ip {
            entry.ip_address = Some(ip);
        }
        if let Some(ua) = user_agent {
            entry.user_agent = Some(ua);
        }

        entry = entry.add_metadata("attack_type".to_string(), attack_type.to_string());

        self.log(entry).await
    }

    /// 認証ログ
    pub async fn log_authentication(
        &self,
        user_id: &str,
        success: bool,
        ip: Option<String>,
    ) -> Result<(), SecurityError> {
        let level = if success {
            AuditLevel::Info
        } else {
            AuditLevel::Warning
        };
        let message = if success {
            format!("User authentication successful: {}", user_id)
        } else {
            format!("User authentication failed: {}", user_id)
        };

        let mut entry = AuditLogEntry::new(level, AuditCategory::Authentication, message)
            .with_user(user_id.to_string())
            .with_result(if success { "SUCCESS" } else { "FAILURE" }.to_string());

        if let Some(ip) = ip {
            entry.ip_address = Some(ip);
        }

        self.log(entry).await
    }

    /// データアクセスログ
    pub async fn log_data_access(
        &self,
        user_id: &str,
        resource: &str,
        action: &str,
        success: bool,
    ) -> Result<(), SecurityError> {
        let level = if success {
            AuditLevel::Info
        } else {
            AuditLevel::Error
        };
        let message = format!(
            "Data access: {} {} {} - {}",
            user_id,
            action,
            resource,
            if success { "SUCCESS" } else { "DENIED" }
        );

        let entry = AuditLogEntry::new(level, AuditCategory::DataAccess, message)
            .with_user(user_id.to_string())
            .with_action(resource.to_string(), action.to_string())
            .with_result(if success { "SUCCESS" } else { "DENIED" }.to_string());

        self.log(entry).await
    }

    /// ログエントリを検索
    pub async fn search(&self, filter: AuditFilter) -> Vec<AuditLogEntry> {
        let entries = self.entries.read().await;

        entries
            .iter()
            .filter(|entry| self.matches_filter(entry, &filter))
            .cloned()
            .collect()
    }

    /// 統計情報を取得
    pub async fn get_statistics(&self) -> AuditStatistics {
        let stats = self.statistics.lock().await;
        stats.clone()
    }

    /// すべてのログエントリを取得
    pub async fn get_all_entries(&self) -> Vec<AuditLogEntry> {
        let entries = self.entries.read().await;
        entries.clone()
    }

    /// 最新のログエントリを取得
    pub async fn get_recent_entries(&self, count: usize) -> Vec<AuditLogEntry> {
        let entries = self.entries.read().await;
        let start = if entries.len() > count {
            entries.len() - count
        } else {
            0
        };
        entries[start..].to_vec()
    }

    /// ログをクリア
    pub async fn clear_logs(&self) -> Result<(), SecurityError> {
        {
            let mut entries = self.entries.write().await;
            entries.clear();
        }

        {
            let mut stats = self.statistics.lock().await;
            *stats = AuditStatistics {
                total_entries: 0,
                entries_by_level: HashMap::new(),
                entries_by_category: HashMap::new(),
                entries_last_24h: 0,
                first_entry_time: None,
                last_entry_time: None,
            };
        }

        Ok(())
    }

    /// フィルター条件にマッチするかチェック
    fn matches_filter(&self, entry: &AuditLogEntry, filter: &AuditFilter) -> bool {
        // 時間範囲チェック
        if let Some(start) = filter.start_time {
            if entry.timestamp < start {
                return false;
            }
        }
        if let Some(end) = filter.end_time {
            if entry.timestamp > end {
                return false;
            }
        }

        // レベルチェック
        if let Some(ref levels) = filter.levels {
            if !levels.contains(&entry.level) {
                return false;
            }
        }

        // カテゴリチェック
        if let Some(ref categories) = filter.categories {
            if !categories.contains(&entry.category) {
                return false;
            }
        }

        // ユーザーIDチェック
        if let Some(ref user_id) = filter.user_id {
            if entry.user_id.as_ref() != Some(user_id) {
                return false;
            }
        }

        // IPアドレスチェック
        if let Some(ref ip) = filter.ip_address {
            if entry.ip_address.as_ref() != Some(ip) {
                return false;
            }
        }

        // キーワードチェック
        if let Some(ref keyword) = filter.keyword {
            let keyword_lower = keyword.to_lowercase();
            if !entry.message.to_lowercase().contains(&keyword_lower) {
                return false;
            }
        }

        true
    }

    /// ファイルに書く1行（改行を含む）
    fn file_line(&self, entry: &AuditLogEntry) -> Result<String, SecurityError> {
        let content = if self.config.json_format {
            serde_json::to_string(entry).map_err(|e| {
                SecurityError::Configuration(format!("JSON serialization failed: {}", e))
            })?
        } else {
            format!(
                "{} [{}] [{}] {} - {}",
                entry.timestamp.format("%Y-%m-%d %H:%M:%S UTC"),
                entry.level,
                entry.category,
                entry.user_id.as_deref().unwrap_or("system"),
                entry.message
            )
        };
        Ok(format!("{}\n", content))
    }

    /// ファイルに書き込み、終わるまで待つ。HTTPの要求の期限が来るときは、
    /// 期限の直前で待つのをやめ、ツールの結果を先に返せるようにする（#945）。
    /// 書き込みは別のタスクで行うので、待つのをやめても（要求の処理が途中で
    /// 止められても）続く。失敗（ファイルのロックを5秒待っても取れない等）は、
    /// そのタスクが標準エラーに知らせ、書き直しはしない。待っている記録が
    /// 上限に達していれば、空くのを期限の直前まで待ち、空かなければ、その記録は
    /// ファイルに書かずに知らせる（メモリには残る）
    async fn write_to_file(&self, path: String, line: String) {
        // 空いていれば、期限に関わらず、待たずに取る
        let pending = self.pending_writes.clone();
        let place = match pending.clone().try_acquire_owned() {
            Ok(place) => Some(place),
            Err(_) => crate::mcp::before_audit_deadline(pending.acquire_owned())
                .await
                .ok()
                .and_then(Result::ok),
        };
        let Some(place) = place else {
            eprintln!(
                "Failed to write audit log to file: too many entries are waiting to be written"
            );
            return;
        };
        // 書く順番は、ここで（タスクを作る前に）取る。タスクの中で取ると、
        // 待つのをやめた後に続けて記録したとき、順番が入れ替わることがある。
        // `Mutex`は、最初に`poll`した順に渡す。`unconstrained`は、tokioが
        // 順番を取らずに`Pending`を返すこと（協調的な譲り合い）を防ぐ
        let mut turn = Box::pin(tokio::task::unconstrained(
            self.file_lock.clone().lock_owned(),
        ));
        let guard = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(match std::future::Future::poll(turn.as_mut(), cx) {
                std::task::Poll::Ready(guard) => Some(guard),
                std::task::Poll::Pending => None,
            })
        })
        .await;
        let rotation = self
            .config
            .rotation_enabled
            .then_some((self.config.rotation_size, self.config.max_files));
        let write = tokio::spawn(async move {
            // プロセスの中の順番は`file_lock`で、プロセスの間（Claude Desktopが
            // 起動する2つ等、同じファイルに書くもの）は`append_line`のファイルの
            // ロックで守る（#741）
            let _guard = match guard {
                Some(guard) => guard,
                None => turn.await,
            };
            // 終わる（失敗も含む）と、待ち件数を1つ戻す
            let _place = place;
            let written =
                tokio::task::spawn_blocking(move || append_line(&path, &line, rotation)).await;
            match written {
                Ok(Ok(())) => {}
                Ok(Err(e)) => eprintln!("Failed to write audit log to file: {}", e),
                Err(e) => eprintln!("Failed to write audit log to file: {}", e),
            }
        });
        if crate::mcp::before_audit_deadline(write).await.is_err() {
            tracing::debug!(
                "Audit log entry is still being written; returning the result before the time limit of the request"
            );
        }
    }
}

/// 監査ログには利用者名・IPアドレス等が入るので、Unix系では、新しく作る
/// フォルダを本人だけが使える権限（700）で作る（#489）。既にあるフォルダの
/// 権限は変えない（利用者が意図して変えている場合があるため）。Windowsでは
/// 権限を指定しない（`%USERPROFILE%`の下は、既定で本人・SYSTEM・
/// Administratorsだけが使える）。
async fn create_private_dir_all(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir).await
}

/// 監査ログのファイルを追記で開く設定。Unix系では、新しく作るファイルを
/// 本人だけが読み書きできる権限（600）で作る（#489）。既にあるファイルの
/// 権限は変えない。ローテーションはファイルの名前を変えるだけなので、
/// 送ったファイルの権限もそのまま。
/// シンボリックリンクもたどらない（`O_NOFOLLOW`、#543）
fn private_append_options() -> tokio::fs::OpenOptions {
    tokio::fs::OpenOptions::from(private_append_options_std())
}

/// `private_append_options`の、ブロックする版（`std::fs`）
fn private_append_options_std() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

/// プロセスの間のロックに使うファイル（`<path>.lock`、#741）
fn lock_file_path(path: &str) -> String {
    format!("{path}.lock")
}

/// ロックのファイルを開く設定。Windowsは、追記だけで開いたファイルに
/// ロックを取れないので、読み書きで開く（中身は書かない）。Unix系では、
/// 監査ログと同じく600・`O_NOFOLLOW`
fn lock_file_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

/// ほかのプロセスが持つ`<path>.lock`のロックを待つ長さ（#774）。ほかの
/// プロセスが持つのは1行を書く間だけなので、ふつうはすぐ取れる。そのプロセスが
/// 止められた（SIGSTOP等）ままでも、書き込みのタスクを止め続けない
const FILE_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// ロックを取り直すまでの間隔
const FILE_LOCK_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(20);

/// `file`の排他のロックを、`timeout`まで取り直しながら待つ（#774。以前は
/// 期限なしに待った）。取れなければエラー（呼び出し元は警告し、メモリへの
/// 記録は続ける）
fn lock_with_timeout(
    file: &std::fs::File,
    timeout: std::time::Duration,
) -> Result<(), SecurityError> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(FILE_LOCK_RETRY_INTERVAL);
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(SecurityError::Configuration(format!(
                    "File lock timed out after {} seconds",
                    timeout.as_secs_f64()
                )));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(SecurityError::Configuration(format!(
                    "File lock failed: {}",
                    e
                )));
            }
        }
    }
}

/// `line`を`path`に追記する。`rotation`（大きさの上限・残す数）があれば、
/// 上限を超えるときは先にローテーションする。
///
/// 別のプロセスも同じファイルに書き、回すことがある（既定の場所は設定
/// ファイルに関係なく同じ。Claude Desktopは2つ起動する）。`<path>.lock`の
/// 排他のロックを取ってから、大きさを確かめ、回し、追記する（#741）。
/// ロックが無いと、2つが同時に回して、回した後の`path.N`を上書きし、
/// 記録を失うことがある。
///
/// 追記モードで開く（毎回ファイル全体を上書きすると、直前の記録しか
/// 残らない）。ブロックするので、`spawn_blocking`の中で呼ぶ
fn append_line(path: &str, line: &str, rotation: Option<(u64, u32)>) -> Result<(), SecurityError> {
    use std::io::Write;
    let lock = lock_file_options()
        .open(lock_file_path(path))
        .map_err(|e| SecurityError::Configuration(format!("File open failed: {}", e)))?;
    lock_with_timeout(&lock, FILE_LOCK_TIMEOUT)?;
    if let Some((rotation_size, max_files)) = rotation {
        // ロックを取った後の大きさで決める（ほかのプロセスが回した後かも
        // しれない）
        let current = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if current > 0 && current + line.len() as u64 > rotation_size {
            rotate_files(path, max_files)
                .map_err(|e| SecurityError::Configuration(format!("Log rotation failed: {}", e)))?;
        }
    }
    let mut file = private_append_options_std()
        .open(path)
        .map_err(|e| SecurityError::Configuration(format!("File open failed: {}", e)))?;
    file.write_all(line.as_bytes())
        .map_err(|e| SecurityError::Configuration(format!("File write failed: {}", e)))?;
    // `lock`を閉じると、ロックも外れる
    Ok(())
}

/// `path`を`path.1`に、`path.1`を`path.2`に…と送り、`path.<max_files>`を
/// 超える古いものを消す。`max_files`が0なら、`path`を消すだけ。
fn rotate_files(path: &str, max_files: u32) -> std::io::Result<()> {
    let numbered = |n: u32| format!("{}.{}", path, n);
    if max_files == 0 {
        return std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(numbered(max_files));
    for n in (1..max_files).rev() {
        if std::fs::metadata(numbered(n)).is_ok() {
            std::fs::rename(numbered(n), numbered(n + 1))?;
        }
    }
    std::fs::rename(path, numbered(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_basic_logging() {
        let logger = AuditLogger::with_defaults();

        let entry = AuditLogEntry::new(
            AuditLevel::Info,
            AuditCategory::Authentication,
            "Test login".to_string(),
        )
        .with_user("user123".to_string());

        logger.log(entry).await.expect("Logging failed");

        let stats = logger.get_statistics().await;
        assert_eq!(stats.total_entries, 1);
        assert_eq!(stats.entries_by_level.get(&AuditLevel::Info), Some(&1));
    }

    /// ファイルのロックが空かなくても、要求の期限の前に戻り、記録は後で
    /// 書かれる（#945）
    #[tokio::test(flavor = "multi_thread")]
    async fn test_log_returns_before_the_deadline_and_still_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.log").display().to_string();
        let logger = AuditLogger::new(AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path.clone()),
            ..AuditConfig::default()
        });
        // ほかのプロセスが持つロックの代わり
        let lock = lock_file_options().open(lock_file_path(&path)).unwrap();
        lock.lock().unwrap();

        let limit = std::time::Duration::from_secs(1);
        let finished = tokio::time::timeout(
            limit,
            crate::mcp::with_call_deadline(limit, async {
                // 2件目は、プロセスの中の順番も待つ
                for message in ["first", "second"] {
                    let entry = AuditLogEntry::new(
                        AuditLevel::Info,
                        AuditCategory::DataAccess,
                        message.to_string(),
                    );
                    logger.log(entry).await.unwrap();
                }
            }),
        )
        .await;
        assert!(finished.is_ok(), "log() waited past the time limit");
        assert!(!std::path::Path::new(&path).exists());

        drop(lock);
        let mut written = String::new();
        for _ in 0..200 {
            written = std::fs::read_to_string(&path).unwrap_or_default();
            if written.lines().count() == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 2, "{written}");
        assert!(lines[0].contains("first"), "{written}");
        assert!(lines[1].contains("second"), "{written}");
    }

    /// ファイルのロックを持たれたまま、期限を過ぎた要求が`count`件を続けて
    /// 記録し、その後でロックが外れたときに、ファイルに書かれた記録の番号
    async fn written_after_the_deadline(logger: &AuditLogger, count: usize) -> Vec<usize> {
        let path = logger.file_path().unwrap().to_string();
        let places = logger.pending_writes.available_permits();
        let lock = lock_file_options().open(lock_file_path(&path)).unwrap();
        lock.lock().unwrap();
        let limit = std::time::Duration::from_millis(200);
        crate::mcp::with_call_deadline(limit, async {
            for n in 0..count {
                let entry = AuditLogEntry::new(
                    AuditLevel::Info,
                    AuditCategory::DataAccess,
                    format!("entry-{n}"),
                );
                logger.log(entry).await.unwrap();
            }
        })
        .await;
        drop(lock);
        // 待っている書き込みがすべて終わる（件数がすべて戻る）まで
        for _ in 0..1000 {
            if logger.pending_writes.available_permits() == places {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                let entry: serde_json::Value = serde_json::from_str(line).unwrap();
                let message = entry["message"].as_str().unwrap();
                message["entry-".len()..].parse().unwrap()
            })
            .collect()
    }

    fn file_logger(dir: &std::path::Path) -> AuditLogger {
        AuditLogger::new(AuditConfig {
            enable_file_output: true,
            log_file_path: Some(dir.join("audit.log").display().to_string()),
            ..AuditConfig::default()
        })
    }

    /// 書き込みを待たずに続けて記録しても、呼んだ順に書く（PR #966のレビュー）
    #[tokio::test(flavor = "multi_thread")]
    async fn test_entries_after_the_deadline_keep_their_order() {
        let dir = tempfile::tempdir().unwrap();
        let logger = file_logger(dir.path());
        let written = written_after_the_deadline(&logger, 100).await;
        assert_eq!(written, (0..100).collect::<Vec<_>>());
    }

    /// 書き込みを待つ記録の数に上限があり、終われば空く（PR #966のレビュー）
    #[tokio::test(flavor = "multi_thread")]
    async fn test_waiting_writes_are_limited() {
        let dir = tempfile::tempdir().unwrap();
        let mut logger = file_logger(dir.path());
        logger.pending_writes = Arc::new(Semaphore::new(3));
        let written = written_after_the_deadline(&logger, 10).await;
        assert_eq!(written, [0, 1, 2]);
        // メモリには、すべて残る
        assert_eq!(logger.get_all_entries().await.len(), 10);
        // 空いた後は、また書ける
        let entry = AuditLogEntry::new(
            AuditLevel::Info,
            AuditCategory::DataAccess,
            "later".to_string(),
        );
        logger.log(entry).await.unwrap();
        let text = std::fs::read_to_string(logger.file_path().unwrap()).unwrap();
        assert_eq!(text.lines().count(), 4, "{text}");
        assert_eq!(logger.pending_writes.available_permits(), 3);
    }

    /// どの記録にも、記録したプロセスのpidとinstanceが入る（#468）
    #[test]
    fn test_entry_records_pid_and_instance() {
        let entry = AuditLogEntry::new(
            AuditLevel::Info,
            AuditCategory::DataAccess,
            "Tool call".to_string(),
        );

        let pid = std::process::id().to_string();
        assert_eq!(entry.metadata.get("pid"), Some(&pid));
        let instance = entry.metadata.get("instance").unwrap();
        assert_eq!(instance, crate::logging::instance_id());
        assert!(instance.starts_with(&format!("{}-", pid)));
    }

    /// `metadata`はキーの順にJSONへ出る（行ごとに順序が変わらない）
    #[test]
    fn test_metadata_keys_are_sorted_in_json() {
        let entry = AuditLogEntry::new(
            AuditLevel::Info,
            AuditCategory::DataAccess,
            "Tool call".to_string(),
        )
        .add_metadata("target_id".to_string(), "7".to_string())
        .add_metadata("duration_ms".to_string(), "12".to_string());

        let json = serde_json::to_string(&entry).unwrap();
        let positions: Vec<usize> = ["duration_ms", "instance", "pid", "target_id"]
            .iter()
            .map(|key| json.find(&format!("\"{}\"", key)).unwrap())
            .collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{}", json);
    }

    #[tokio::test]
    async fn test_security_attack_logging() {
        let logger = AuditLogger::with_defaults();

        logger
            .log_security_attack(
                "XSS",
                "Script injection attempt",
                Some("192.168.1.100".to_string()),
                Some("Mozilla/5.0".to_string()),
            )
            .await
            .expect("Security logging failed");

        let entries = logger.get_all_entries().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, AuditLevel::Critical);
        assert_eq!(entries[0].category, AuditCategory::SecurityAttack);
    }

    #[tokio::test]
    async fn test_filtering() {
        let logger = AuditLogger::with_defaults();

        // 複数のエントリを追加
        let entries = vec![
            AuditLogEntry::new(
                AuditLevel::Info,
                AuditCategory::Authentication,
                "Login".to_string(),
            ),
            AuditLogEntry::new(
                AuditLevel::Warning,
                AuditCategory::SecurityAttack,
                "Attack".to_string(),
            ),
            AuditLogEntry::new(
                AuditLevel::Error,
                AuditCategory::DataAccess,
                "Denied".to_string(),
            ),
        ];

        for entry in entries {
            logger.log(entry).await.expect("Logging failed");
        }

        // 警告レベル以上をフィルター
        let filter = AuditFilter {
            levels: Some(vec![
                AuditLevel::Warning,
                AuditLevel::Error,
                AuditLevel::Critical,
            ]),
            ..Default::default()
        };

        let filtered = logger.search(filter).await;
        assert_eq!(filtered.len(), 2);
    }

    #[tokio::test]
    async fn test_memory_limit() {
        let config = AuditConfig {
            max_memory_entries: 2,
            ..Default::default()
        };
        let logger = AuditLogger::new(config);

        // 3つのエントリを追加（制限は2つ）
        for i in 0..3 {
            let entry = AuditLogEntry::new(
                AuditLevel::Info,
                AuditCategory::Authentication,
                format!("Entry {}", i),
            );
            logger.log(entry).await.expect("Logging failed");
        }

        let entries = logger.get_all_entries().await;
        assert_eq!(entries.len(), 2); // 制限により2つのみ保持
        assert!(entries[0].message.contains("Entry 1")); // 最初のエントリは削除される
    }

    #[tokio::test]
    async fn test_file_output_appends_across_multiple_log_calls() {
        // write_to_fileが`tokio::fs::write`（毎回全体を上書き）を使って
        // いた場合、2件目のlog()呼び出しで1件目がディスクから消える。
        // 追記されていることを確認する。
        let path = format!("test_audit_append_{}.log", Uuid::new_v4());
        let config = AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path.clone()),
            ..Default::default()
        };
        let logger = AuditLogger::new(config);

        logger
            .log(AuditLogEntry::new(
                AuditLevel::Info,
                AuditCategory::Authentication,
                "first".to_string(),
            ))
            .await
            .expect("Logging failed");
        logger
            .log(AuditLogEntry::new(
                AuditLevel::Info,
                AuditCategory::Authentication,
                "second".to_string(),
            ))
            .await
            .expect("Logging failed");

        let contents = tokio::fs::read_to_string(&path)
            .await
            .expect("Failed to read audit log file");
        let line_count = contents.lines().count();

        // プロセスの間のロックのファイル（#741）も消す
        let _ = tokio::fs::remove_file(format!("{path}.lock")).await;
        tokio::fs::remove_file(&path)
            .await
            .expect("Failed to clean up test audit log file");

        assert_eq!(
            line_count, 2,
            "expected both entries to persist, got: {}",
            contents
        );
    }

    #[tokio::test]
    async fn test_default_config_does_not_write_files() {
        // 既定ではファイルに書かない（作業フォルダに`audit.log`を作らない、#416）
        let logger = AuditLogger::with_defaults();
        assert_eq!(logger.file_path(), None);
        assert!(logger.check_file_output().await.is_ok());
    }

    #[tokio::test]
    async fn test_file_output_rotates_by_size() {
        test_file_output_rotates_by_size_inner().await;
    }

    /// ほかが持つロックは期限まで待ち、過ぎたらエラーで戻る（#774。以前は
    /// 期限なしに待った）。外れた後は取れる
    #[test]
    fn test_file_lock_wait_has_a_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.log.lock");
        let held = lock_file_options().open(&path).unwrap();
        held.lock().unwrap();
        let waiting = lock_file_options().open(&path).unwrap();

        let started = std::time::Instant::now();
        let result = lock_with_timeout(&waiting, std::time::Duration::from_millis(200));
        assert!(
            matches!(&result, Err(SecurityError::Configuration(message)) if message.contains("timed out")),
            "{result:?}"
        );
        assert!(started.elapsed() >= std::time::Duration::from_millis(200));

        held.unlock().unwrap();
        lock_with_timeout(&waiting, std::time::Duration::from_millis(200)).unwrap();
    }

    /// 別々の`AuditLogger`（別のプロセスと同じく、`file_lock`を共有しない）が
    /// 同じファイルに書いて回しても、記録を失わない（#741）
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_rotation_from_separate_loggers_keeps_every_entry() {
        let dir = std::env::temp_dir().join(format!("mcp-rs-audit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.log");
        let logger = || {
            Arc::new(AuditLogger::new(AuditConfig {
                enable_file_output: true,
                log_file_path: Some(path.to_string_lossy().into_owned()),
                // 1件は数百バイトなので、200件で十数回回す
                rotation_size: 4000,
                // 全部の記録が残るだけの数
                max_files: 60,
                ..Default::default()
            }))
        };
        let tasks: Vec<_> = (0..4)
            .map(|writer| {
                let logger = logger();
                tokio::spawn(async move {
                    for i in 0..50 {
                        logger
                            .log(AuditLogEntry::new(
                                AuditLevel::Info,
                                AuditCategory::DataAccess,
                                format!("writer {writer} entry {i}"),
                            ))
                            .await
                            .unwrap();
                    }
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        // 行数だけでなく、どの記録も1回ずつ残る（#774。欠けと重なりが同じ数
        // だけ起きても見逃さない）
        let mut messages = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name().to_string_lossy().ends_with(".lock") {
                continue;
            }
            for line in std::fs::read_to_string(entry.path()).unwrap().lines() {
                let logged: AuditLogEntry = serde_json::from_str(line).unwrap();
                assert!(
                    messages.insert(logged.message.clone()),
                    "duplicated: {}",
                    logged.message
                );
            }
        }
        let expected: std::collections::BTreeSet<String> = (0..4)
            .flat_map(|writer| (0..50).map(move |i| format!("writer {writer} entry {i}")))
            .collect();
        assert_eq!(messages, expected);
        // 実際に何度も回した
        assert!(dir.join("audit.log.5").exists());
        assert!(!dir.join("audit.log.60").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn test_file_output_rotates_by_size_inner() {
        let dir = std::env::temp_dir().join(format!("mcp-rs-audit-{}", Uuid::new_v4()));
        let path = dir.join("nested").join("audit.log");
        let path_str = path.to_string_lossy().into_owned();
        let logger = AuditLogger::new(AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path_str.clone()),
            rotation_size: 400,
            max_files: 2,
            ..Default::default()
        });
        // フォルダが無ければ作る
        logger.check_file_output().await.unwrap();
        assert!(path.exists());

        for i in 0..20 {
            logger
                .log(AuditLogEntry::new(
                    AuditLevel::Info,
                    AuditCategory::DataAccess,
                    format!("entry {}", i),
                ))
                .await
                .unwrap();
        }

        let size = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        assert!(size(&path) <= 400, "current file is {} bytes", size(&path));
        let first = dir.join("nested").join("audit.log.1");
        let second = dir.join("nested").join("audit.log.2");
        assert!(first.exists() && second.exists());
        // max_files（2）を超える古いファイルは残さない
        assert!(!dir.join("nested").join("audit.log.3").exists());
        // 最新のエントリは今のファイルにある
        let current = std::fs::read_to_string(&path).unwrap();
        assert!(current.contains("entry 19"), "{}", current);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unix系では、新しく作るフォルダは700、ファイルは600。ローテーションの
    /// 後のファイルも同じ（#489）
    #[cfg(unix)]
    #[tokio::test]
    async fn test_file_output_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let dir = std::env::temp_dir().join(format!("mcp-rs-audit-{}", Uuid::new_v4()));
        let nested = dir.join("nested");
        let path = nested.join("audit.log");
        let logger = AuditLogger::new(AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path.to_string_lossy().into_owned()),
            rotation_size: 400,
            max_files: 2,
            ..Default::default()
        });
        logger.check_file_output().await.unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&nested), 0o700);
        assert_eq!(mode(&path), 0o600);

        for i in 0..20 {
            logger
                .log(AuditLogEntry::new(
                    AuditLevel::Info,
                    AuditCategory::DataAccess,
                    format!("entry {}", i),
                ))
                .await
                .unwrap();
        }
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&nested.join("audit.log.1")), 0o600);
        assert_eq!(mode(&nested.join("audit.log.2")), 0o600);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 既にあるフォルダ・ファイルの権限は変えない（#489）
    #[cfg(unix)]
    #[tokio::test]
    async fn test_existing_file_permissions_are_kept_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

        let dir = std::env::temp_dir().join(format!("mcp-rs-audit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
        let path = dir.join("audit.log");
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();

        let logger = AuditLogger::new(AuditConfig {
            enable_file_output: true,
            log_file_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        });
        logger.check_file_output().await.unwrap();
        logger
            .log(AuditLogEntry::new(
                AuditLevel::Info,
                AuditCategory::DataAccess,
                "entry".to_string(),
            ))
            .await
            .unwrap();
        assert_eq!(mode(&dir), 0o750);
        assert_eq!(mode(&path), 0o640);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
