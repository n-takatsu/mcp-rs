//! `mcp-rs init`: 質問に答えるだけで、使い始める準備をする（#575）
//!
//! 今まで手で行っていた次の作業を、1つのコマンドにまとめる。
//!
//! 1. WordPressの資格情報を、OSの資格情報ストアに入れる（`wordpress-keyring set`と同じ）
//! 2. 設定ファイルを書く（既定は`~/.config/mcp-rs/config.toml`。`--config`無しでも読む場所）
//! 3. `mcp-rs check`と同じ確認をする（サイトにつながり、認証が通るか）
//! 4. Claude Desktop・Claude Code・Copilot（VS Code）に登録する。1つずつ
//!    確かめてから行い、断ったものは、登録のコマンドや設定を表示する
//!
//! WordPressに続けて、データベース（`[database]`、PostgreSQL・MySQL・
//! MariaDB）も聞く（#590）。データベースのパスワードも、資格情報ストアに
//! 入れる。パスワードは引数で受け取らない。画面には出さない。
//! 設定ファイルを新しく書くときは、最初に、WordPress・データベース・両方の
//! どれを使うかを聞く（#645）。データベースだけなら、`[handlers.wordpress]`の
//! 無い設定ファイルを書く。WordPressを使う設定ファイルには、2つ目以降の
//! サイト（`[handlers.wordpress.sites.<名前>]`）を足せる（#657）。

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zeroize::Zeroizing;

use crate::security::credential_tool::read_hidden;
use crate::security::keyring_store::{
    database_entry, load_wordpress_credentials, site_origin, store_database_credentials,
    store_wordpress_credentials, DatabaseEntry, DatabaseKeyringCredentials, KeyringError,
    OsKeyring, SecretStore, WordPressKeyringCredentials,
};

/// サブコマンドの名前
pub const SUBCOMMAND: &str = "init";

/// クライアントに登録するときの、MCPサーバーの名前
const SERVER_NAME: &str = "mcp-rs";

/// `mcp-rs init`の引数
#[derive(Debug, Default, PartialEq, Eq)]
pub struct InitArgs {
    /// `--config <path>`: 書く設定ファイル
    pub config: Option<String>,
    /// `--help`
    pub help: bool,
}

/// 引数（サブコマンドの名前より後ろ）を解釈する
pub fn parse_args(args: &[String]) -> Result<InitArgs, String> {
    let mut parsed = InitArgs::default();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--help" | "-h" => parsed.help = true,
            "--config" => match rest.next() {
                // 次のオプション（`--help`等）は、パスとして受け取らない（#710）。
                // `-`で始まるパスは`--config=<path>`で渡せる
                Some(path) if path.starts_with('-') => {
                    return Err(format!(
                        "--config needs a path, not the option {path}. For a path that starts with -, use --config=<path>"
                    ))
                }
                Some(path) if !path.is_empty() => parsed.config = Some(path.clone()),
                _ => return Err("--config needs a path".to_string()),
            },
            _ => match arg.strip_prefix("--config=") {
                Some("") => return Err("--config needs a path".to_string()),
                Some(path) => parsed.config = Some(path.to_string()),
                // 引数は表示しない（パスワードを渡してしまったときに、もう一度出さない）
                None => {
                    return Err(
                        "unknown argument. mcp-rs init asks for everything it needs, and never takes passwords as arguments"
                            .to_string(),
                    )
                }
            },
        }
    }
    Ok(parsed)
}

/// `mcp-rs init --help`の表示
pub fn help_text() -> String {
    format!(
        "Usage: mcp-rs {SUBCOMMAND} [--config <path>]

Sets up mcp-rs by asking a few questions:
  1. what the AI uses: a WordPress site, a database, or both. For WordPress,
     the site URL, username and Application Password, kept in the OS
     credential store (Windows Credential Manager, macOS Keychain, Secret
     Service on Linux)
  2. writes the config file (asks before replacing one, and keeps a backup).
     It can add more WordPress sites ([handlers.wordpress.sites.<name>]),
     also to a config file you keep
  3. a database for the AI to read (PostgreSQL, MySQL or MariaDB): adds
     [database] to the config file, with the password in the OS credential
     store. Writing data stays off unless you allow it
  4. checks the config file like `mcp-rs check`: it connects to the site
     and signs in with read-only requests, and connects to the database
  5. registers mcp-rs with Claude Desktop, Claude Code and GitHub Copilot
     (VS Code), asking for each one. For the ones you skip, it prints the
     command or the settings to add yourself

Run it in a terminal. Passwords are never taken as arguments and are not
shown while typing.

Options:
  --config <path>  Config file to write. Without it,
                   ~/.config/mcp-rs/config.toml, which mcp-rs also reads
                   without --config
  -h, --help       Print this help and exit
"
    )
}

/// 引数を解釈して実行する。`Ok(true)`は最後まで済んだ、`Ok(false)`は途中で
/// 止まった（理由は表示済み）、`Err`は引数の誤り等
pub async fn run(args: &[String]) -> Result<bool, String> {
    let args = parse_args(args)?;
    if args.help {
        print!("{}", help_text());
        return Ok(true);
    }
    if !io::stdin().is_terminal() {
        return Err(
            "mcp-rs init asks questions, so run it in a terminal. To set up without one, see `mcp-rs wordpress-keyring --help` and the README"
                .to_string(),
        );
    }
    // `--config`で書く場所を決めたか（#684。決めたら、ほかの設定ファイルに
    // 黙って切り替えない）
    let explicit_config = args.config.is_some();
    let config_path = match args.config {
        Some(path) => crate::config::expand_config_path(&path),
        None => crate::config::user_config_path().ok_or_else(|| {
            "cannot find your home folder: pass the config file to write with --config <path>"
                .to_string()
        })?,
    };
    let config_path =
        std::path::absolute(&config_path).map_err(|e| format!("cannot use {config_path}: {e}"))?;
    let mut terminal = Terminal;
    // Ctrl+Cで止めたときも、入れ直した資格情報を前の中身に戻す（#715）。
    // 質問の答えを待つ間はこのタスクが止まっているので、別のタスクで受ける
    let replaced = ReplacedEntries::default();
    // 設定ファイルに書く前の新しい項目も、Ctrl+Cで消す（#774）
    let unwritten = UnwrittenEntries::default();
    let interrupt = tokio::spawn(restore_on_interrupt(replaced.clone(), unwritten.clone()));
    let result = Setup {
        io: &mut terminal,
        store: &OsKeyring,
        config_path,
        explicit_config,
        kept_config: None,
        previous: discover_registrations(),
        superseded: Vec::new(),
        suggested_url: None,
        new_entries: Vec::new(),
        secret_backups: Vec::new(),
        replaced_entries: replaced,
        unwritten_entries: unwritten,
    }
    .run()
    .await;
    interrupt.abort();
    // 見えない入力（パスワード）でのCtrl+C等は、端末の設定でシグナルに
    // ならず、入力の取り消しとして返る。資格情報は`run`が戻したので、
    // Ctrl+Cで止めたときと同じ終了コードで終わる（PR #733のレビュー）
    if result.as_ref().is_err_and(|e| is_cancelled(e.as_ref())) {
        eprintln!("cancelled");
        std::process::exit(130);
    }
    // 途中の失敗（資格情報ストアが使えない等）は、使い方の誤りではないので、
    // 使い方は表示しない
    result.or_else(|e| {
        eprintln!("\nerror: {e}");
        Ok(false)
    })
}

/// 見えない入力をCtrl+C・Ctrl+D・Escで取り消したエラーか（PR #733のレビュー）
fn is_cancelled(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::Interrupted)
}

/// Ctrl+Cを受けたら、入れ直した資格情報を前の中身に戻し、設定ファイルに
/// 書く前の新しい項目を消して（#774）、Ctrl+Cで止めたときと同じ終了コード
/// （130）で終わる（#715）。受けるようにすると、Ctrl+Cでプロセスが止まら
/// なくなるので、何も無くても終わる
async fn restore_on_interrupt(replaced: ReplacedEntries, unwritten: UnwrittenEntries) {
    if tokio::signal::ctrl_c().await.is_err() {
        // 受けられない環境では、今までどおり（Ctrl+Cでそのまま止まる）
        return;
    }
    eprintln!();
    // 書き込み・戻している途中なら、終わるまで待つ。終わるまで放さないので、
    // この後に資格情報を書くことは無い（PR #733のレビュー）
    let mut entries = replaced.lock();
    restore_entries(&OsKeyring, std::mem::take(&mut *entries), |line| {
        eprintln!("{line}")
    });
    // 設定ファイルを書いている途中なら、終わるまで待つ（書けた項目は外れる）
    let mut new_entries = unwritten.lock();
    delete_unwritten_entries(&OsKeyring, std::mem::take(&mut *new_entries), |line| {
        eprintln!("{line}")
    });
    std::process::exit(130);
}

/// 入れ直した資格情報を、前の中身に戻す。`say`に結果を出す（#710・#715）
fn restore_entries(store: &dyn SecretStore, entries: ReplacedList, mut say: impl FnMut(&str)) {
    for (entry, previous, kind) in entries {
        match store.set(&entry, &previous) {
            Ok(()) => say(&format!(
                "Restored the previous credentials named '{entry}' in the OS credential store (the ones entered now were not checked)."
            )),
            Err(e) => say(&format!(
                "Could not restore the previous credentials named '{entry}' ({e}). Enter them again with: mcp-rs {} set {}",
                kind.command(),
                quote_arg(&entry)
            )),
        }
    }
}

/// 質問と表示。テストでは、決めた答えを返すものに置き換える
pub(crate) trait Prompt {
    /// 1行の答え（前後の空白を除く）
    fn ask(&mut self, question: &str) -> io::Result<String>;
    /// 画面に出さずに読む答え
    fn ask_hidden(&mut self, question: &str) -> io::Result<Zeroizing<String>>;
    fn say(&mut self, text: &str);
}

/// 端末
pub(crate) struct Terminal;

impl Prompt for Terminal {
    fn ask(&mut self, question: &str) -> io::Result<String> {
        print!("{question}");
        io::stdout().flush()?;
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the input ended",
            ));
        }
        Ok(line.trim().to_string())
    }

    fn ask_hidden(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
        let value = read_hidden(question)?;
        Ok(Zeroizing::new(value.trim().to_string()))
    }

    fn say(&mut self, text: &str) {
        println!("{text}");
    }
}

/// はい・いいえの質問。空の答えは`default`
pub(crate) fn confirm(io: &mut dyn Prompt, question: &str, default: bool) -> io::Result<bool> {
    let hint = if default { "[Y/n]" } else { "[y/N]" };
    loop {
        let answer = io.ask(&format!("{question} {hint} "))?;
        match answer.to_ascii_lowercase().as_str() {
            "" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => io.say("Answer y or n."),
        }
    }
}

/// 準備の手順
struct Setup<'a> {
    io: &'a mut dyn Prompt,
    store: &'a dyn SecretStore,
    config_path: PathBuf,
    /// `config_path`を`--config`で渡されたか（#684）
    explicit_config: bool,
    /// 今の登録が使う設定ファイルのうち、新しい設定ファイルに置き換えずに
    /// 残すと選んだもの（`--config`のファイルを設定すると選んだときの複数
    /// サイトの設定ファイルか、置き換える前の設定ではないと答えたもの。
    /// PR #688のレビュー）。同じ名前の登録を置き換えるときに、失われる
    /// サイトと設定を示す
    kept_config: Option<String>,
    /// クライアントに今ある、mcp-rsの登録（#602）
    previous: Vec<Registration>,
    /// 新しい設定ファイルに置き換える、前の設定ファイル（#602）。これを使う
    /// 登録は、重複として既定で消す
    superseded: Vec<String>,
    /// 前の設定ファイルにあった、WordPressのサイトのURL（#602）
    suggested_url: Option<String>,
    /// この実行で新しく作った、WordPressの資格情報の項目（#657）。サイトを
    /// 設定ファイルに書けなかったときに消す（PR #671のレビュー）
    new_entries: Vec<String>,
    /// この実行で作った、平文のパスワードを含む控え。消すかは、確認が
    /// 通って登録した後に聞く（#705。以前は確認とサインインより前に聞き、
    /// 後で失敗すると、前の設定が残らなかった）
    secret_backups: Vec<PathBuf>,
    /// この実行で入れ直した、既にあった資格情報の項目と、前の中身（#710）。
    /// 確認が通らずに終わったら、前の中身に戻す（ほかの設定ファイルも
    /// 同じ項目を使うことがある）。Ctrl+Cを受けるタスクと共有する（#715）
    replaced_entries: ReplacedEntries,
    /// `new_entries`のうち、まだ設定ファイルに書いていないもの。Ctrl+Cを
    /// 受けるタスクが消す（#774）
    unwritten_entries: UnwrittenEntries,
}

/// 入れ直した資格情報の項目と、前の中身（#710・#715）。`run`の外の、Ctrl+Cを
/// 受けるタスクからも戻せるように、共有する。資格情報ストアへの書き込み・
/// 戻すのは、ロックを持ったまま行う（PR #733のレビュー。Ctrl+Cを受けた
/// タスクが、途中の書き込みの前に戻して終わらないように）
#[derive(Clone, Default)]
struct ReplacedEntries(std::sync::Arc<std::sync::Mutex<ReplacedList>>);

/// 資格情報の項目の名前と、前の中身と、その種類
type ReplacedList = Vec<(String, Zeroizing<String>, CredentialKind)>;

/// この実行で入れた資格情報の種類。戻せない・消せないときに案内する
/// コマンドを決める（#779）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredentialKind {
    WordPress,
    Database,
}

impl CredentialKind {
    /// 項目を扱うサブコマンド
    fn command(self) -> &'static str {
        match self {
            CredentialKind::WordPress => "wordpress-keyring",
            CredentialKind::Database => "database-keyring",
        }
    }
}

impl ReplacedEntries {
    fn lock(&self) -> std::sync::MutexGuard<'_, ReplacedList> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 確認が通ったので、確定する（戻さない）
    fn clear(&self) {
        self.lock().clear();
    }

    /// すべて取り出す
    #[cfg(test)]
    fn take(&self) -> ReplacedList {
        std::mem::take(&mut *self.lock())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().len()
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

/// この実行で新しく作り、まだ設定ファイルに書いていない資格情報の項目
/// （#774）。Ctrl+Cを受けるタスクが消せるように、共有する。設定ファイルに
/// 書く間はロックを持ち、書けたら外す
#[derive(Clone, Default)]
struct UnwrittenEntries(std::sync::Arc<std::sync::Mutex<UnwrittenList>>);

/// 資格情報の項目の名前と、その種類
type UnwrittenList = Vec<(String, CredentialKind)>;

impl UnwrittenEntries {
    fn lock(&self) -> std::sync::MutexGuard<'_, UnwrittenList> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(&self, entry: &str, kind: CredentialKind) {
        let mut entries = self.lock();
        if !entries.iter().any(|(name, _)| name == entry) {
            entries.push((entry.to_string(), kind));
        }
    }

    fn remove(&self, entry: &str) {
        self.lock().retain(|(name, _)| name != entry);
    }

    fn contains(&self, entry: &str) -> bool {
        self.lock().iter().any(|(name, _)| name == entry)
    }
}

/// 設定ファイルに書いていない、新しい資格情報の項目を消す。`say`に結果を
/// 出す（#774）
fn delete_unwritten_entries(
    store: &dyn SecretStore,
    entries: UnwrittenList,
    mut say: impl FnMut(&str),
) {
    for (entry, kind) in entries {
        match store.delete(&entry) {
            Ok(true) => say(&format!(
                "Deleted the credentials named '{entry}' from the OS credential store (not in a config file yet)."
            )),
            Ok(false) => {}
            Err(e) => say(&format!(
                "Could not delete the credentials named '{entry}' ({e}). Delete them with: mcp-rs {} delete {}",
                kind.command(),
                quote_arg(&entry)
            )),
        }
    }
}

impl Setup<'_> {
    async fn run(mut self) -> Result<bool, Box<dyn std::error::Error>> {
        let result = self.run_steps().await;
        // 確認が通る前に終わったら（確認の失敗・エラー・入力の終わり）、
        // 入れ直した資格情報を前の中身に戻す（PR #712のレビュー）。確認が
        // 通っていれば、もう確定していて、何もしない。Ctrl+Cで止めたときは、
        // ここを通らないので、`restore_on_interrupt`が戻す（#715）
        self.restore_replaced_entries();
        // 設定ファイルに書く前に終わったら、新しく作った項目も消す（#774。
        // Ctrl+Cでは`restore_on_interrupt`が消す）
        if result.is_err() {
            let entries = std::mem::take(&mut *self.unwritten_entries.lock());
            let io = &mut *self.io;
            delete_unwritten_entries(self.store, entries, |line| io.say(line));
        }
        result
    }

    async fn run_steps(&mut self) -> Result<bool, Box<dyn std::error::Error>> {
        self.io.say(&format!(
            "mcp-rs {} init: set up mcp-rs for Claude Desktop, Claude Code and GitHub Copilot.\nPress Ctrl+C to stop at any time.\n",
            env!("CARGO_PKG_VERSION")
        ));
        // 0. 前の設定ファイル（手で登録したmcp-rs等）にしか無い設定を、
        // 知らせて選ばせる（#602）
        let mut carry: Option<toml::Table> = None;
        let mut use_previous_as_is = false;
        // 新しい設定ファイルを書いたときだけ、置き換えたものとして扱う前の
        // 設定ファイル（PR #606のレビュー。書かなかったのに前の登録を消すと、
        // 設定が抜け落ちる）と、それに平文のパスワードがあるか
        let mut replacing: Option<(String, bool)> = None;
        if let Some((path, used_by)) = self.previous_config() {
            match self.choose_previous(&path, &used_by)? {
                PreviousChoice::CarryOver(table) => {
                    replacing = Some((path, has_plaintext_secret(&table)));
                    carry = Some(*table);
                }
                PreviousChoice::UseAsIs => {
                    self.config_path = PathBuf::from(&path);
                    use_previous_as_is = true;
                }
                PreviousChoice::LeaveOut(plaintext) => replacing = Some((path, plaintext)),
                PreviousChoice::NotReplacing => {}
            }
        }
        let config_display = self.config_path.display().to_string();
        // `MCP_RS_CONFIG`は`--config`より優先される（#632）。それを受け継ぐ
        // クライアント（Claude Code・VS Code等）は、ここで書く設定ファイルでは
        // なく、そちらで起動する。確かめた設定と起動する設定が違うまま登録
        // しない（PR #671のレビュー）
        if let Some(error) = env_config_conflict(
            std::env::var(crate::config::CONFIG_ENV_VAR).ok().as_deref(),
            &config_display,
        ) {
            return Err(error.into());
        }

        // 1・2. 資格情報と設定ファイル
        // 質問の前の設定ファイルの中身（無ければ`None`）。置き換えると答えた
        // 後も、質問の間にほかで編集・作成されていれば、書かずに止める（#785）
        let config_before = if use_previous_as_is {
            None
        } else {
            read_config_state(&self.config_path)?
        };
        let write_config = if use_previous_as_is {
            false
        } else if self.config_path.exists() {
            self.io
                .say(&format!("A config file already exists: {config_display}"));
            match &replacing {
                // 写すと選んだので、既定は置き換える（PR #606のレビュー）
                Some((previous, _)) if carry.is_some() => confirm(
                    self.io,
                    &format!(
                        "Replace it with one that has the settings copied from {previous}? (a backup copy is kept)"
                    ),
                    true,
                )?,
                _ => confirm(
                    self.io,
                    "Replace it with a new one? (a backup copy is kept; answer n to keep it and add to it)",
                    false,
                )?,
            }
        } else {
            true
        };
        let mut plaintext_files: Vec<String> = Vec::new();
        if write_config {
            if let Some((previous, plaintext)) = replacing {
                if plaintext {
                    plaintext_files.push(previous.clone());
                }
                self.superseded.push(previous);
            }
        }
        // この実行で書いた設定の、サイトのURLと資格情報の名前（確認が
        // 失敗したときに、資格情報を入れ直すため）。サイトを足すと増える（#657）
        let mut written: Vec<(String, String)> = Vec::new();
        // データベースを聞くか（#645）。既にある設定ファイルを残すときは、
        // `[database]`が無ければ、足すかを聞く
        let mut offer_database = true;
        // データベースだけと選んだか（WordPressのサイトを足すかは聞かない）
        let mut only_database = false;
        if write_config {
            // 何を使うか（#645）。WordPressを使わず、データベースだけでもよい
            let uses = self.choose_uses()?;
            // 資格情報ストアが使えるかを、質問の前に確かめる（PR #583のレビュー）。
            // データベースだけなら、パスワードを入れるときに確かめる
            // （パスワードの無いデータベースには要らない。PR #671のレビュー）
            if uses.wordpress() {
                check_store(self.store)?;
            }
            let (content, wordpress) = self.new_config(uses, carry.as_ref())?;
            // 書く間はCtrl+Cで消さず、書けたら消すものから外す（#774）。
            // ここまでに作った項目（WordPressとデータベース。#779）は、
            // すべてこの設定ファイルが指す
            // ファイルのロックは、Ctrl+Cが使う`unwritten_entries`より先に取る
            // （待つ間も、Ctrl+Cで片付けられるように。PR #832のレビュー）
            let lock = lock_config(&self.config_path)?;
            let backup = {
                let mut unwritten = self.unwritten_entries.lock();
                let backup =
                    write_config_file_if_unchanged(&self.config_path, &content, &config_before)?;
                unwritten.clear();
                backup
            };
            drop(lock);
            if let Some(backup) = backup {
                self.io.say(&format!(
                    "Kept the previous config file as {}",
                    backup.display()
                ));
                self.remember_secret_backup(&backup);
            }
            self.io
                .say(&format!("Wrote the config file: {config_display}\n"));
            if carry.is_some() {
                self.note_copied_secrets_and_env(&content);
            }
            written.extend(wordpress);
            // データベースは聞き終えた（使わないと選んだときは聞かない）
            offer_database = false;
            only_database = !uses.wordpress();
        } else {
            self.io.say(
                "Keeping the config file as it is. Checking it and registering mcp-rs with it.\n",
            );
        }

        // 2a. WordPressのサイトを足す（#657）。WordPressを使う設定ファイルなら、
        // 2つ目以降のサイトを足せる。既にある設定ファイルを残し、WordPressが
        // 無ければ、最初のサイトを足せる（#645）。データベースだけと選んだ
        // ときは聞かない
        if !only_database {
            written.extend(self.wordpress_sites_step()?);
        }

        // 2b. データベース（#590）。設定ファイルに`[database]`が無ければ
        // 聞き、その節だけを書き足す（ファイルは置き換えない）
        if offer_database {
            self.database_step()?;
        }

        // 3. 確かめる。認証が通らなければ、その場で資格情報を入れ直せる
        // （PR #583のレビュー。やり直しで、既定の答えのまま同じ失敗に
        // 戻らないように）
        // WordPressを使わない設定（データベースだけ、#645。`enabled = false`
        // も含む）では、データベースにつながらなければ登録しない（使える
        // ツールが無いため。PR #671のレビュー）
        let mut uses_wordpress;
        let log_file;
        loop {
            self.io
                .say("Checking the config file (like `mcp-rs check`)...");
            // 書いた設定ファイルそのものを確かめる（`MCP_RS_CONFIG`は見ない。
            // PR #671のレビュー）
            let report = crate::check::check_file(Some(&config_display), false).await;
            self.io.say(&report.render());
            // WordPressを使うかは、確かめたのと同じ読み込みの結果で決める
            // （PR #671のレビュー）
            uses_wordpress = report_uses_wordpress(&report);
            let not_blocking: &[&str] = if uses_wordpress {
                &crate::check::DATABASE_ITEMS
            } else {
                &[]
            };
            let database_connected = report
                .find(crate::check::DATABASE_ITEMS[1])
                .is_some_and(|(status, _)| status == crate::check::Status::Ok);
            // データベースだけのエラーでは、登録を止めない。mcp-rsは、
            // データベースのツールが無いまま起動する（#590）
            if report.count_errors_except(not_blocking) == 0
                && (uses_wordpress || database_connected)
            {
                if report.count(crate::check::Status::Error) > 0 {
                    self.io.say(
                        "The database cannot be used yet: until the errors above are fixed, mcp-rs starts without the database tools. Fix [database] in the config file, then check again with mcp-rs check.\n",
                    );
                }
                log_file = report.find("log file").map(|(_, file)| file.to_string());
                // データベースにつながらなかったら、入れ直したデータベースの
                // 資格情報は確定せずに前の中身に戻す（同じ項目を使うほかの設定を
                // 壊さない。PR #773の3回目のレビュー）。WordPressの登録は続ける
                if !database_connected {
                    self.restore_replaced_entries_of(|kind| kind == CredentialKind::Database);
                }
                // 確認が通ったので、入れ直した資格情報を確定する（#710。この後の
                // 登録の失敗では戻さない）
                self.replaced_entries.clear();
                break;
            }
            // 入れ直しで直るのは、サインインのエラーだけ（URLの誤り・サイトに
            // つながらない等は、入れ直しても直らない。PR #583のレビュー）。
            // 複数のサイト（#657）では、サイトごとの項目を見る
            let sign_in_failed = written
                .iter()
                .find(|(_, entry)| {
                    report
                        .find(&sign_in_item(&self.config_path, entry))
                        .is_some_and(|(status, _)| status == crate::check::Status::Error)
                })
                .cloned();
            if let Some((url, entry)) = sign_in_failed {
                let question = if written.len() > 1 {
                    format!("If the username or the Application Password for {url} was wrong, enter them again?")
                } else {
                    "If the username or the Application Password was wrong, enter them again?"
                        .to_string()
                };
                if confirm(self.io, &question, true)? {
                    self.enter_credentials(&url, &entry, false)?;
                    continue;
                }
            }
            self.restore_replaced_entries();
            if uses_wordpress {
                self.io.say(
                    "mcp-rs would not work with this config file yet, so it was not registered with any client. Fix the errors above, then run mcp-rs init again. To enter the credentials again, answer y to replacing the config file and n to using the stored credentials.",
                );
            } else {
                // パスワードを入れ直すコマンド（項目の名前と設定ファイルが要る。
                // PR #671のレビュー）
                let keyring = std::fs::read_to_string(&self.config_path)
                    .ok()
                    .and_then(|text| {
                        text.trim_start_matches('\u{feff}')
                            .parse::<toml::Table>()
                            .ok()
                    })
                    .and_then(|table| {
                        table
                            .get("database")
                            .and_then(|db| db.get("keyring"))
                            .and_then(toml::Value::as_str)
                            .map(|name| name.trim().to_string())
                    })
                    .unwrap_or_else(|| "<name>".to_string());
                self.io.say(&format!(
                    "mcp-rs would have no tools to use with this config file yet (no WordPress, and no database connection), so it was not registered with any client. Fix [database] in the config file (it needs enabled = true or no enabled; to store the password again: mcp-rs database-keyring set {} --config {}), then run mcp-rs init again.",
                    quote_arg(&keyring),
                    quote_arg(&config_display)
                ));
            }
            return Ok(false);
        }

        // HTTPモードの設定ファイルは、クライアントに登録しない（#710）。
        // クライアントはSTDIOで起動するが、この設定ではHTTPサーバーが動き、
        // つながらない。`check`はHTTPの設定を確かめずに通す
        if uses_http_transport(&config_display) {
            self.io.say(&format!(
                "{config_display} sets [transport] type = \"http\", so mcp-rs would start as an HTTP server, and MCP clients that start it (over STDIO) could not connect. It was not registered with any client. To use it from these clients, set type = \"stdio\" (or remove [transport]) and run mcp-rs init again. To run mcp-rs as an HTTP server, start it yourself and connect the clients to its URL."
            ));
            return Ok(false);
        }

        // 4. クライアントに登録する
        let exe = winget_exe_path(&std::env::current_exe()?, |link| {
            std::fs::read_link(link).ok()
        });
        let exe = stable_exe_path(&exe, |path| path.exists());
        let launch = Launch {
            exe: exe.display().to_string(),
            config: config_display,
        };
        self.io.say(&format!(
            "MCP clients will start mcp-rs as:\n  {} --config {}\nIf you move mcp-rs or the config file, run mcp-rs init again.\n",
            launch.exe, launch.config
        ));
        let mut restart: Vec<&str> = Vec::new();
        if self.register_claude_desktop(&launch)? {
            restart.push("Claude Desktop: quit it from the system tray (menu bar on macOS) and start it again. Closing the window leaves it running. If mcp-rs does not appear, check Settings > Developer");
        }
        if self.register_cli(&launch, &Cli::CLAUDE_CODE)? {
            restart.push("Claude Code: start a new session, then check with /mcp");
        }
        if self.register_cli(&launch, &Cli::COPILOT)? {
            restart.push("VS Code (Copilot): restart VS Code and start a new chat, then ask it to call mcp_rs_status");
        }
        if restart.is_empty() {
            self.io.say("\nmcp-rs was not registered with any client.");
        } else {
            self.io.say("\nDone. To start using mcp-rs:");
            for line in &restart {
                self.io.say(&format!("  - {line}"));
            }
        }
        // ログの場所は、実行ファイルの場所で決まる（#602）
        let moved_from: Vec<&str> = self
            .previous
            .iter()
            .filter(|registration| !same_file(&registration.exe, &launch.exe))
            .map(|registration| registration.exe.as_str())
            .collect();
        if let (Some(log_file), Some(old)) = (&log_file, moved_from.first()) {
            self.io.say(&format!(
                "\nLogs: mcp-rs now writes its log to {log_file}. The mcp-rs you used before ({old}) wrote it in another folder (next to it, or in the .mcp-rs/logs folder of your home folder)."
            ));
        }
        for file in plaintext_files {
            self.io.say(&format!(
                "\nNote: {file} still has a password in plain text. mcp-rs no longer uses that file: delete it, or remove the password from it."
            ));
        }
        // どのクライアントにも登録しなかったときは、聞かずに残す（PR #707の
        // レビュー。新しい設定ファイルをまだ使っていないので、前の設定が
        // 要るかもしれない）
        let registered = !restart.is_empty();
        self.offer_to_delete_secret_backups(registered)?;
        Ok(true)
    }

    /// 今の登録が使う設定ファイルのうち、これから書く設定ファイルと違い、
    /// 実際にあるもの（#602）。そのファイルと、それを使う登録の説明を返す
    fn previous_config(&self) -> Option<(String, Vec<String>)> {
        let ours = self.config_path.display().to_string();
        // これから書く設定ファイルを使う登録があれば、移行は済んでいる。
        // ほかの設定ファイルの登録は、意図して並べたもの（2つ目のサイト等）
        // として扱い、今までどおり既定で残す（PR #606のレビュー）
        if self
            .previous
            .iter()
            .any(|registration| same_config_file(registration.config.as_deref(), &ours))
        {
            return None;
        }
        let mut found: Option<(String, Vec<String>)> = None;
        for registration in &self.previous {
            let Some(path) = registration
                .config
                .clone()
                .or_else(crate::config::user_config_path)
            else {
                continue;
            };
            if same_config_file(Some(&path), &ours) || !Path::new(&path).is_file() {
                continue;
            }
            let label = format!("{} \"{}\"", registration.client, registration.name);
            match &mut found {
                Some((first, used_by)) if same_config_file(Some(&path), first) => {
                    used_by.push(label)
                }
                Some(_) => {}
                None => found = Some((path, vec![label])),
            }
        }
        found
    }

    /// 前の設定ファイルをどうするかを聞く（#602）
    fn choose_previous(
        &mut self,
        path: &str,
        used_by: &[String],
    ) -> Result<PreviousChoice, Box<dyn std::error::Error>> {
        // 読めない（UTF-8でない・権限が無い）、またはTOMLでないときも、
        // 置き換える設定かを聞く（#705。以前は聞かずに置き換えるものとし、
        // 読めないときは`init`全体が止まった）
        let parsed = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                text.trim_start_matches('\u{feff}')
                    .parse::<toml::Table>()
                    .map_err(|_| "it is not valid TOML".to_string())
            })
            .map_err(|reason| (reason, false))
            // 知らない新しい版等、写せない設定は、選ばせる前に知らせる。
            // 平文の秘密が残ることは、写せなくても知らせる（PR #968のレビュー）
            .and_then(
                |table| match crate::config_migrate::upgrade_table(&mut table.clone()) {
                    Ok(_) => Ok(table),
                    Err(reason) => Err((reason, has_plaintext_secret(&table))),
                },
            );
        let table = match parsed {
            Ok(table) => table,
            Err((reason, plaintext)) => {
                self.io.say(&format!(
                    "mcp-rs is registered with another config file: {path} ({}), but it cannot be read ({reason}), so nothing is copied from it.",
                    used_by.join(", ")
                ));
                if !confirm(
                    self.io,
                    "Is it the setup that the new config file replaces? (answer n for a setup you keep, such as one for another site)",
                    true,
                )? {
                    self.kept_config = Some(path.to_string());
                    self.io.say("Keeping it as it is.\n");
                    return Ok(PreviousChoice::NotReplacing);
                }
                self.io.say("");
                return Ok(PreviousChoice::LeaveOut(plaintext));
            }
        };
        // 複数のWordPressのサイト（#640）。サイトを写す作りはまだ無いので
        // （#657）、置き換えずに、そのまま使う
        if table
            .get("handlers")
            .and_then(|h| h.get("wordpress"))
            .and_then(|w| w.get("sites"))
            .is_some()
        {
            // `--config`で書く場所を決めたときは、黙って切り替えず、聞く（#684）
            if self.explicit_config {
                self.io.say(&format!(
                    "mcp-rs is registered with {path} ({}), which uses more than one WordPress site ([handlers.wordpress.sites]).",
                    used_by.join(", ")
                ));
                self.io.say(&format!(
                    "  1. Set up the config file you gave with --config: {}",
                    self.config_path.display()
                ));
                self.io.say(&format!(
                    "  2. Keep using {path} instead (mcp-rs init can add a site to it)"
                ));
                loop {
                    match self.io.ask("Choose 1 or 2 [1]: ")?.as_str() {
                        "" | "1" => {
                            self.io.say(&format!("Keeping {path} as it is.\n"));
                            self.kept_config = Some(path.to_string());
                            return Ok(PreviousChoice::NotReplacing);
                        }
                        "2" => return Ok(PreviousChoice::UseAsIs),
                        _ => self.io.say("Answer 1 or 2."),
                    }
                }
            }
            self.io.say(&format!(
                "mcp-rs is registered with {path} ({}), which uses more than one WordPress site ([handlers.wordpress.sites]). mcp-rs init keeps using it, and can add a site to it.\n",
                used_by.join(", ")
            ));
            return Ok(PreviousChoice::UseAsIs);
        }
        self.suggested_url = table
            .get("handlers")
            .and_then(|h| h.get("wordpress"))
            .and_then(|w| w.get("url"))
            .and_then(toml::Value::as_str)
            .filter(|url| !url.contains("${"))
            .map(str::to_string);
        let plaintext = has_plaintext_secret(&table);
        let extras = extra_settings(&table);
        let site = table
            .get("handlers")
            .and_then(|h| h.get("wordpress"))
            .and_then(|w| w.get("url"))
            .and_then(toml::Value::as_str)
            .map(|url| format!("for {url}"))
            .unwrap_or_else(|| "without a WordPress site".to_string());
        self.io.say(&format!(
            "mcp-rs is already registered with another config file: {path} ({site}; {})",
            used_by.join(", ")
        ));
        // 移行する前の設定か、意図して並べた別の設定（2つ目のサイト等）かは、
        // 見分けられないので聞く（PR #606のレビュー）
        if !confirm(
            self.io,
            "Is it the setup that the new config file replaces? (answer n for a setup you keep, such as one for another site)",
            true,
        )? {
            self.suggested_url = None;
            // 同じ名前の登録が使っていれば、置き換える前に、失われるものを
            // 示し、既定では置き換えない（PR #688のレビュー）
            self.kept_config = Some(path.to_string());
            self.io.say("Keeping it as it is. To use that site from the new config file instead, add it when mcp-rs init asks to add another WordPress site; mcp-rs init then offers to remove the registration that uses the other config file.\n");
            return Ok(PreviousChoice::NotReplacing);
        }
        if extras.is_empty() {
            self.io.say(
                "It has nothing that a new config file for WordPress would not have, so the new one replaces it.\n",
            );
            return Ok(PreviousChoice::LeaveOut(plaintext));
        }
        self.io
            .say("It has settings that a new config file for WordPress would not have:");
        for extra in &extras {
            self.io.say(&format!("  - {extra}"));
        }
        self.io.say("  1. Copy these settings into the new config file (the WordPress credentials go to the OS credential store, not the file)");
        self.io.say("  2. Keep using that config file as it is");
        self.io.say("  3. Leave these settings out");
        loop {
            let answer = self.io.ask("Choose 1, 2 or 3 [1]: ")?;
            match answer.as_str() {
                "" | "1" => return Ok(PreviousChoice::CarryOver(Box::new(table))),
                "2" => return Ok(PreviousChoice::UseAsIs),
                "3" => return Ok(PreviousChoice::LeaveOut(plaintext)),
                _ => self.io.say("Answer 1, 2 or 3."),
            }
        }
    }

    /// 写した設定に、平文の秘密や`${VAR}`が残るとき、知らせる（PR #606の
    /// レビュー）。前の登録の`env`は、新しい登録に写らない
    fn note_copied_secrets_and_env(&mut self, content: &str) {
        let Ok(table) = content.parse::<toml::Table>() else {
            return;
        };
        if has_plaintext_secret(&table) {
            self.io.say(
                "Note: the new config file has a password or an API key in plain text, copied from the previous one ([database] or [transport.http]). Move it to an environment variable (${...}) when you can.",
            );
        }
        if !content.contains("${") {
            return;
        }
        let names: Vec<String> = self
            .previous
            .iter()
            .flat_map(|registration| registration.env.iter().cloned())
            .collect();
        if names.is_empty() {
            self.io.say(
                "Note: the new config file reads environment variables (${...}). MCP clients pass them only when they are registered with them, so the check below fails if they are not set for mcp-rs.",
            );
        } else {
            self.io.say(&format!(
                "Note: the new config file reads environment variables (${{...}}). The previous registration passed {}, but the new registration does not pass any. If the check below fails, set them for mcp-rs (for example in the client's settings), or move the values to the OS credential store.",
                names.join(", ")
            ));
        }
    }

    /// この実行で入れ直した、既にあった資格情報の項目を、前の中身に戻す
    /// （#710）。確認が通らずに終わるときに呼ぶ
    fn restore_replaced_entries(&mut self) {
        self.restore_replaced_entries_of(|_| true);
    }

    /// 入れ直した項目のうち、`kind`が真になる種類だけを前の中身に戻す。
    /// ほかの項目は残す（PR #773の3回目のレビュー。つながらなかった
    /// データベースの項目だけを戻す）
    fn restore_replaced_entries_of(&mut self, kind: impl Fn(CredentialKind) -> bool) {
        // ロックを持ったまま戻す（Ctrl+Cを受けたタスクは、終わるまで待つ）
        let mut replaced = self.replaced_entries.lock();
        let (restored, kept): (ReplacedList, ReplacedList) = std::mem::take(&mut *replaced)
            .into_iter()
            .partition(|(_, _, entry_kind)| kind(*entry_kind));
        *replaced = kept;
        for (entry, previous, kind) in restored {
            match self.store.set(&entry, &previous) {
                Ok(()) => self.io.say(&format!(
                    "Restored the previous credentials named '{entry}' in the OS credential store (the ones entered now did not work)."
                )),
                Err(e) => self.io.say(&format!(
                    "Could not restore the previous credentials named '{entry}' ({e}). Enter them again with: mcp-rs {} set {}",
                    kind.command(),
                    quote_arg(&entry)
                )),
            }
        }
    }

    /// `entry`を入れ直していれば、その項目だけを前の中身に戻す（PR #712の
    /// レビュー。足せなかったサイトの項目）。戻したら`true`
    fn restore_replaced_entry(&mut self, entry: &str) -> bool {
        let mut replaced = self.replaced_entries.lock();
        let Some(index) = replaced.iter().position(|(name, ..)| name == entry) else {
            return false;
        };
        let (entry, previous, kind) = replaced.remove(index);
        match self.store.set(&entry, &previous) {
            Ok(()) => true,
            Err(e) => {
                self.io.say(&format!(
                    "Could not restore the previous credentials named '{entry}' ({e}). Enter them again with: mcp-rs {} set {}",
                    kind.command(),
                    quote_arg(&entry)
                ));
                false
            }
        }
    }

    /// 平文のパスワードを含む控えなら、後で消すかを聞くために覚える（#599）
    fn remember_secret_backup(&mut self, backup: &Path) {
        let plaintext = std::fs::read_to_string(backup)
            .ok()
            .and_then(|text| {
                text.trim_start_matches('\u{feff}')
                    .parse::<toml::Table>()
                    .ok()
            })
            .is_some_and(|table| has_plaintext_secret(&table));
        if plaintext {
            self.secret_backups.push(backup.to_path_buf());
        }
    }

    /// 平文のパスワードを含む控えを、消すかを聞く（#599）。確認が通って
    /// 登録した後に呼ぶ（#705）。どのクライアントにも登録しなかったとき
    /// （`registered`が`false`）は、聞かずに残し、場所を知らせる。消せなくても、
    /// 知らせて続ける
    fn offer_to_delete_secret_backups(&mut self, registered: bool) -> io::Result<()> {
        for backup in std::mem::take(&mut self.secret_backups) {
            if !registered {
                self.io.say(&format!(
                    "\nNote: the backup copy {} has a password in plain text. mcp-rs was not registered with any client, so it was kept. Delete it, or remove the password from it, once mcp-rs works with the new config file.",
                    backup.display()
                ));
                continue;
            }
            if !confirm(
                self.io,
                &format!(
                    "\nThe backup copy {} has a password in plain text, which the new config file does not need. It is the config file as it was before mcp-rs init changed it, so deleting it also deletes any settings that were not copied to the new one. Delete the backup copy?",
                    backup.display()
                ),
                true,
            )? {
                continue;
            }
            match std::fs::remove_file(&backup) {
                Ok(()) => self.io.say("Deleted the backup copy."),
                Err(e) => self.io.say(&format!(
                    "Could not delete the backup copy ({e}). Delete it yourself: {}",
                    backup.display()
                )),
            }
        }
        Ok(())
    }

    /// サイトのURLを聞き、資格情報を資格情報ストアに入れる（入っていれば
    /// 使うかを聞く）。設定ファイルに書くURLと、資格情報の名前を返す。
    /// `taken`は、設定ファイルに既にあるサイト（#657）。同じURL・同じ
    /// 資格情報の名前は使わない
    fn wordpress_credentials(
        &mut self,
        taken: &[ConfiguredSite],
        reserved: &[String],
    ) -> Result<(String, String), Box<dyn std::error::Error>> {
        self.io.say("WordPress site");
        self.io.say("  mcp-rs signs in with an Application Password (WordPress: Users > Profile > Application Passwords).");
        let url = loop {
            let answer = match &self.suggested_url {
                Some(suggested) => {
                    let answer = self.io.ask(&format!("Site URL [{suggested}]: "))?;
                    if answer.is_empty() {
                        suggested.clone()
                    } else {
                        answer
                    }
                }
                None => self
                    .io
                    .ask("Site URL (for example https://example.com): ")?,
            };
            // 入力したURLは表示しない（パスワードがあるため）
            if url_has_credentials(&answer) {
                self.io.say(
                    "Enter the URL without a username or password (mcp-rs asks for them next, and keeps them in the OS credential store).",
                );
                continue;
            }
            match normalize_site_url(&answer) {
                Some(url) => match taken.iter().find(|site| site.url == url) {
                    Some(site) => self.io.say(&format!(
                        "{url} is already in the config file{}. Enter another site.",
                        site.label()
                    )),
                    None => break url,
                },
                None => self.io.say(
                    "Enter a URL that starts with https:// (mcp-rs connects to WordPress over HTTPS only, and over http:// only to a site on this machine, such as http://localhost:8888).",
                ),
            }
        };
        let mut used: Vec<String> = taken.iter().filter_map(|s| s.keyring.clone()).collect();
        used.extend(reserved.iter().map(|name| name.trim().to_string()));
        let suggested = unique_name(&default_entry_name(&url), &used);
        let entry = loop {
            let answer = self.io.ask(&format!(
                "Name for these credentials in the OS credential store [{suggested}]: "
            ))?;
            let entry = if answer.is_empty() {
                suggested.clone()
            } else {
                answer
            };
            // データベースのパスワードを上書きしない（PR #671のレビュー）
            if reserved.iter().any(|name| name.trim() == entry) {
                self.io.say(&format!(
                    "'{entry}' holds the database password. Choose another name."
                ));
                continue;
            }
            // 別のサイトの資格情報を上書きしない（#657）
            match taken
                .iter()
                .find(|site| site.keyring.as_deref() == Some(&entry))
            {
                Some(site) => self.io.say(&format!(
                    "'{entry}' holds the credentials of {}{}. Choose another name.",
                    site.url,
                    site.label()
                )),
                None => break entry,
            }
        };

        match load_wordpress_credentials(self.store, &entry) {
            Ok(stored) if site_origin(&url).as_deref() == Some(stored.site_url.as_str()) => {
                let reuse = confirm(
                    self.io,
                    &format!(
                        "Credentials named '{entry}' for {} (user {}) are already stored. Use them?",
                        stored.site_url, stored.username
                    ),
                    true,
                )?;
                if reuse {
                    return Ok((url, entry));
                }
            }
            Ok(_) => {
                if !confirm(
                    self.io,
                    &format!(
                        "Credentials named '{entry}' are stored for another site. Replace them?"
                    ),
                    false,
                )? {
                    return Err(format!(
                        "kept the credentials named '{entry}'. Run mcp-rs init again and choose another name"
                    )
                    .into());
                }
            }
            Err(KeyringError::NotFound(_)) => {}
            // 前の形の登録・mcp-rsのものではない登録は、上書きを聞く
            Err(KeyringError::Invalid(_)) | Err(KeyringError::MissingSiteUrl(_)) => {
                if !confirm(
                    self.io,
                    &format!("An entry named '{entry}' exists but cannot be used. Replace it?"),
                    false,
                )? {
                    return Err(format!(
                        "kept the entry named '{entry}'. Run mcp-rs init again and choose another name"
                    )
                    .into());
                }
            }
            Err(e) => return Err(e.into()),
        }
        // 新しい項目か、既にある項目の前の中身かは、`enter_credentials`が
        // 入力の後に読み直して決める（#710・#774。入力の間に別のところで
        // 作られた項目を、新しい項目として消さない。PR #778のレビュー）。
        // 新しい項目は、書いた後のエラーでも消すものに残る（読み戻しの失敗で
        // 項目が残ることがあるため）
        self.enter_credentials(&url, &entry, true)?;
        if self.unwritten_entries.contains(&entry) && !self.new_entries.contains(&entry) {
            self.new_entries.push(entry.clone());
        }
        Ok((url, entry))
    }

    /// 設定ファイルを新しく書くときに、何を使うかを聞く（#645）
    fn choose_uses(&mut self) -> io::Result<Uses> {
        self.io.say("What should the AI use through mcp-rs?");
        self.io.say("  1. A WordPress site");
        self.io
            .say("  2. A database (PostgreSQL, MySQL or MariaDB), without WordPress");
        self.io.say("  3. Both");
        loop {
            match self.io.ask("Choose 1, 2 or 3 [1]: ")?.as_str() {
                "" | "1" => return Ok(Uses::WordPress),
                "2" => return Ok(Uses::Database),
                "3" => return Ok(Uses::Both),
                _ => self.io.say("Answer 1, 2 or 3."),
            }
        }
    }

    /// 新しく書く設定ファイルの中身と、WordPressのサイト（URLと資格情報の
    /// 名前）を作る（#645）。データベースを使うなら、書く前に聞き、
    /// `[database]`も含める（PR #671のレビュー。途中で止めても、未完成の
    /// 設定ファイルで前のものを置き換えない）
    #[allow(clippy::type_complexity)]
    fn new_config(
        &mut self,
        uses: Uses,
        carry: Option<&toml::Table>,
    ) -> Result<(String, Option<(String, String)>), Box<dyn std::error::Error>> {
        let wordpress = if uses.wordpress() {
            // 写す`[database]`の資格情報の名前は使わない（PR #671のレビュー）
            let reserved = carry.map(database_keyring).unwrap_or_default();
            Some(self.wordpress_credentials(&[], &reserved)?)
        } else {
            None
        };
        // WordPressだけと選んだら、前の設定の`[database]`は写さない（#684。
        // 写すと、データベースのツールも登録される）
        let without_database;
        let carry = match carry {
            Some(old) if !uses.database() && old.contains_key("database") => {
                let mut old = old.clone();
                old.remove("database");
                self.io.say(
                    "The new config file leaves out [database] of the previous one, as you chose WordPress only.\n",
                );
                without_database = old;
                Some(&without_database)
            }
            other => other,
        };
        let site = wordpress
            .as_ref()
            .map(|(url, entry)| (url.as_str(), entry.as_str()));
        let mut content = match carry {
            Some(old) => carry_over_toml(old, site)?,
            None => config_toml(site),
        };
        if uses.database() {
            if carry.is_some_and(|old| old.contains_key("database")) {
                self.io
                    .say("The new config file keeps [database] copied from the previous one.\n");
            } else {
                // WordPressの資格情報の項目を、データベースのパスワードで
                // 上書きしない（PR #671のレビュー）
                let reserved: Vec<String> =
                    wordpress.iter().map(|(_, entry)| entry.clone()).collect();
                let answers = self.ask_database(&reserved)?;
                content.push('\n');
                content.push_str(&database_toml(&answers)?);
            }
        }
        Ok((content, wordpress))
    }

    /// 既にある設定ファイルに`[database]`が無ければ、使うかを聞き、書き足す
    /// （#590）。既に`[database]`があれば、そのままにする
    fn database_step(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let content = match std::fs::read_to_string(&self.config_path) {
            Ok(content) => content,
            Err(_) => return Ok(()),
        };
        let table = match content
            .trim_start_matches('\u{feff}')
            .parse::<toml::Table>()
        {
            Ok(table) if table.contains_key("database") => {
                self.io
                    .say("The config file already has [database]. Keeping it as it is.\n");
                return Ok(());
            }
            Ok(table) => table,
            // 読めない設定ファイルには書き足さない（確認でエラーになる）
            Err(_) => return Ok(()),
        };
        if !confirm(
            self.io,
            "Also let the AI read a database (PostgreSQL, MySQL or MariaDB)?",
            false,
        )? {
            self.io.say("");
            return Ok(());
        }
        // WordPressのサイトが使う資格情報の項目は使わない（PR #671のレビュー）
        let reserved: Vec<String> = configured_sites(&table)
            .into_iter()
            .filter_map(|site| site.keyring)
            .collect();
        let answers = self.ask_database(&reserved)?;
        let section = database_toml(&answers)?;
        // 書く間はCtrl+Cで消さず、書けたら消すものから外す（#779）。質問の
        // 間に、ほかで設定ファイルが変わっていれば（`[database]`が足された
        // 等）、書き足さない（重複した`[database]`で壊さない）
        let backup = {
            // ファイルのロックは、Ctrl+Cが使う`unwritten_entries`より先に取る
            // （待つ間も、Ctrl+Cで片付けられるように。PR #832のレビュー）
            let _lock = lock_config(&self.config_path)?;
            let mut unwritten = self.unwritten_entries.lock();
            check_unchanged(&self.config_path, &content, "init")?;
            let backup = append_to_config_file(&self.config_path, &section)?;
            if let Some(entry) = &answers.keyring {
                unwritten.retain(|(name, _)| name != entry);
            }
            backup
        };
        self.io.say(&format!(
            "Kept the previous config file as {}",
            backup.display()
        ));
        self.remember_secret_backup(&backup);
        self.io.say(&format!(
            "Added [database] to the config file: {}\n",
            self.config_path.display()
        ));
        Ok(())
    }

    /// `[database]`の値を聞き、パスワードを資格情報ストアに入れる。設定
    /// ファイルに書けずに終わったら戻せるように、既にあった項目は前の中身を、
    /// 新しい項目は名前を覚える（#779。WordPressの`enter_credentials`と同じ）
    fn ask_database(
        &mut self,
        reserved: &[String],
    ) -> Result<DatabaseAnswers, Box<dyn std::error::Error>> {
        let questions = ask_database_questions(self.io, self.store, None, reserved)?;
        let Some(entry) = &questions.answers.keyring else {
            return Ok(questions.answers);
        };
        // ロックは`restore_on_interrupt`と同じ順（入れ直し、新しい項目）で
        // 取り、入れ終わるまで持つ（入れた直後のCtrl+Cでも残さない）
        let mut replaced = self.replaced_entries.lock();
        check_database_entry(self.store, entry, questions.new_name)?;
        if !replaced.iter().any(|(name, ..)| name == entry) {
            // 前の中身を読めなければ、戻せないので入れない
            match self.store.get(entry)? {
                Some(previous) => {
                    replaced.push((entry.clone(), previous, CredentialKind::Database))
                }
                None => self.unwritten_entries.push(entry, CredentialKind::Database),
            }
        }
        store_database_password(
            self.io,
            self.store,
            &questions.answers,
            entry,
            questions.password,
        )?;
        drop(replaced);
        Ok(questions.answers)
    }

    /// WordPressのサイトを足すかを聞き、足す（#657）。足したサイトの、URLと
    /// 資格情報の名前を返す（確認が失敗したときに入れ直すため）。設定
    /// ファイルにWordPressのサイトが無ければ（データベースだけ、#645）、
    /// 最初のサイトを足すかを聞く
    fn wordpress_sites_step(
        &mut self,
    ) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
        let mut added = Vec::new();
        loop {
            let Ok(original) = std::fs::read_to_string(&self.config_path) else {
                return Ok(added);
            };
            let text = original.trim_start_matches('\u{feff}').to_string();
            // 読めない設定ファイルには書き足さない（確認でエラーになる）
            let Ok(table) = text.parse::<toml::Table>() else {
                return Ok(added);
            };
            // 無効な（`enabled = true`でない）1つのサイトの形の
            // `[handlers.wordpress]`に残った`url`は、使うサイトではない。
            // 最初のサイトとして書き直す（#774。別のサイトとして足すと、
            // 資格情報を入れた後で断られる）
            let disabled_url = disabled_single_site_url(&table);
            let sites = if disabled_url.is_some() {
                Vec::new()
            } else {
                configured_sites(&table)
            };
            if let Some(url) = &disabled_url {
                self.io.say(&format!(
                    "[handlers.wordpress] is not enabled (url = \"{url}\"). A site added now replaces its url and keyring (removing username, password and encrypted_credentials), and sets enabled = true."
                ));
            }
            let question = if sites.is_empty() {
                "Also let the AI use a WordPress site?".to_string()
            } else {
                let urls: Vec<&str> = sites.iter().map(|site| site.url.as_str()).collect();
                format!(
                    "Add another WordPress site to this mcp-rs (now: {})?",
                    urls.join(", ")
                )
            };
            if !confirm(self.io, &question, false)? {
                self.io.say("");
                return Ok(added);
            }
            check_store(self.store)?;
            // 前の設定ファイルのURL（#602）は、最初のサイトの既定。足すサイトには使わない
            self.suggested_url = None;
            let (new_text, url, entry, note) = if sites.is_empty() {
                let (url, entry) = self.wordpress_credentials(&[], &database_keyring(&table))?;
                match add_first_site_toml(&text, &url, &entry) {
                    Ok(new_text) => (new_text, url, entry, None),
                    Err(e) => {
                        self.could_not_add(&e, &entry)?;
                        return Ok(added);
                    }
                }
            } else {
                match self.add_site(&text, &sites, &database_keyring(&table))? {
                    Some((new_text, url, entry, note)) => (new_text, url, entry, Some(note)),
                    None => return Ok(added),
                }
            };
            // 質問の間に、ほかで設定ファイルが変わっていれば、上書きしない
            // （PR #671のレビュー）。確かめてから書き終わるまでロックする
            // （PR #832のレビュー）
            let lock = match lock_config(&self.config_path) {
                Ok(lock) => lock,
                Err(e) => {
                    self.could_not_add(&format!("cannot write the config file ({e})"), &entry)?;
                    return Ok(added);
                }
            };
            if std::fs::read_to_string(&self.config_path).ok().as_deref() != Some(&original) {
                drop(lock);
                self.could_not_add(
                    "the config file was changed while mcp-rs init was asking. Run mcp-rs init again",
                    &entry,
                )?;
                return Ok(added);
            }
            // 書く間はCtrl+Cで消さず、書けたら消すものから外す（#774）
            let written = {
                let mut unwritten = self.unwritten_entries.lock();
                let written = write_config_file(&self.config_path, &new_text);
                if written.is_ok() {
                    unwritten.retain(|(name, _)| *name != entry);
                }
                written
            };
            drop(lock);
            let backup = match written {
                Ok(backup) => backup,
                Err(e) => {
                    self.could_not_add(&format!("cannot write the config file ({e})"), &entry)?;
                    return Ok(added);
                }
            };
            if let Some(backup) = backup {
                self.io.say(&format!(
                    "Kept the previous config file as {}",
                    backup.display()
                ));
                self.remember_secret_backup(&backup);
            }
            // 書けてから知らせる（PR #671のレビュー）
            if let Some(note) = note {
                self.io.say(&note);
            }
            self.io.say(&format!(
                "Updated the config file: {}\n",
                self.config_path.display()
            ));
            added.push((url, entry));
        }
    }

    /// サイトを書けなかったと知らせ、この実行で新しく作った資格情報の
    /// 項目なら消す（PR #671のレビュー。どの設定ファイルも指さない項目を
    /// 残さない）
    fn could_not_add(
        &mut self,
        reason: &str,
        entry: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let credentials = if self.forget_new_entry(entry)? {
            format!("The credentials stored as '{entry}' were deleted again.")
        } else if self.restore_replaced_entry(entry) {
            // 足せなかったサイトのために入れ直した、既にあった項目は戻す
            // （PR #712のレビュー。ほかのサイトの確認が通っても確定しない）
            format!("The credentials named '{entry}' were put back as they were.")
        } else {
            format!("The credentials named '{entry}' are kept in the OS credential store.")
        };
        self.io.say(&format!(
            "Could not add the site: {reason}. The config file is kept as it is; add the site by hand (see the WordPress guide). {credentials}\n"
        ));
        Ok(())
    }

    /// この実行で新しく作った資格情報の項目なら消す。消したら`true`
    fn forget_new_entry(&mut self, entry: &str) -> Result<bool, Box<dyn std::error::Error>> {
        match self.new_entries.iter().position(|name| name == entry) {
            Some(index) => {
                // 消せてから、消すものの一覧から外す（#779。消せなければ、
                // 終わるときにもう一度消す）
                self.store.delete(entry)?;
                self.new_entries.remove(index);
                self.unwritten_entries.remove(entry);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// 2つ目以降のサイトを聞き、足した設定ファイルの中身と、足したサイトの
    /// URL・資格情報の名前、書けたら出す文を返す（#657）。1つのサイトの形
    /// （`[handlers.wordpress]`に`url`）なら、今のサイトにも名前を付けて、
    /// `sites`の下に移す
    #[allow(clippy::type_complexity)]
    fn add_site(
        &mut self,
        text: &str,
        sites: &[ConfiguredSite],
        reserved: &[String],
    ) -> Result<Option<(String, String, String, String)>, Box<dyn std::error::Error>> {
        let mut names: Vec<String> = sites.iter().filter_map(|s| s.name.clone()).collect();
        // 1つのサイトの形なら、今のサイトの名前を聞く
        let existing = match sites {
            [site] if site.name.is_none() => {
                self.io.say(&format!(
                    "With more than one site, each site has a name, which the AI passes as the `site` argument of the tools. The site {} moves to [handlers.wordpress.sites.<name>] and stays the default site (used when a tool call names no site).",
                    site.url
                ));
                let name = self.ask_site_name(
                    &format!("Name for {}", site.url),
                    &suggested_site_name(&site.url, &names),
                    &names,
                )?;
                names.push(name.clone());
                Some(name)
            }
            _ => None,
        };
        let (url, entry) = self.wordpress_credentials(sites, reserved)?;
        // 名前を聞く途中で止まっても、新しく作った資格情報を残さない
        // （PR #671のレビュー）
        let name = match self.ask_site_name(
            &format!("Name for {url}"),
            &suggested_site_name(&url, &names),
            &names,
        ) {
            Ok(name) => name,
            Err(e) => {
                self.forget_new_entry(&entry)?;
                return Err(e.into());
            }
        };
        match add_site_toml(text, existing.as_deref(), &name, &url, &entry) {
            Ok((new_text, default_site)) => Ok(Some((
                new_text,
                url.clone(),
                entry,
                format!(
                    "Added the site '{name}' ({url}). Tool calls without a `site` argument use '{default_site}' (default_site in [handlers.wordpress])."
                ),
            ))),
            Err(e) => {
                self.could_not_add(&e, &entry)?;
                Ok(None)
            }
        }
    }

    /// サイトの名前を聞く（#657）。英小文字・数字・`_`・`-`で、ほかの
    /// サイトと違う名前
    fn ask_site_name(
        &mut self,
        question: &str,
        suggested: &str,
        taken: &[String],
    ) -> io::Result<String> {
        loop {
            let answer = ask_with_default(self.io, question, suggested)?;
            if taken.contains(&answer) {
                self.io.say(&format!(
                    "'{answer}' is already a site name. Choose another."
                ));
                continue;
            }
            match crate::config::check_wordpress_site_name(&answer) {
                Ok(()) => return Ok(answer),
                Err(e) => self.io.say(&e),
            }
        }
    }

    /// ユーザー名とアプリケーションパスワードを聞き、`entry`の名前で入れる。
    /// `not_in_config`は、`entry`をまだ設定ファイルに書いていないとき`true`。
    /// そのときは、入力の後に読み直して無かった項目を、入れる前にCtrl+Cで
    /// 消すものに加える（#774。入れた直後のCtrl+Cでも残さない。入力の失敗・
    /// 入力の間に別のところで作られた項目は加えない。PR #778のレビュー）
    fn enter_credentials(
        &mut self,
        url: &str,
        entry: &str,
        not_in_config: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let username = loop {
            let answer = self.io.ask("WordPress username: ")?;
            if !answer.is_empty() {
                break answer;
            }
            self.io.say("The username is empty.");
        };
        let application_password = loop {
            let answer = self
                .io
                .ask_hidden("Application Password (not shown while typing): ")?;
            if !answer.is_empty() {
                break answer;
            }
            self.io.say("The Application Password is empty.");
        };
        // 既にある項目は、書く前に前の中身を覚える（#710。確認が通らずに
        // 終わったら戻す）。入れ直しのどの経路（使わないと答えた・サイン
        // インに失敗して入れ直す）でも、最初の中身だけを覚える。読めなければ
        // 戻せないので、書かない（PR #712のレビュー）
        let mut replaced = self.replaced_entries.lock();
        if !self.new_entries.iter().any(|name| name == entry)
            && !replaced.iter().any(|(name, ..)| name == entry)
        {
            // ロックは`restore_on_interrupt`と同じ順（入れ直し、新しい項目）
            // で取る
            match self.store.get(entry)? {
                Some(previous) => {
                    replaced.push((entry.to_string(), previous, CredentialKind::WordPress))
                }
                None if not_in_config => self
                    .unwritten_entries
                    .push(entry, CredentialKind::WordPress),
                None => {}
            }
        }
        store_wordpress_credentials(
            self.store,
            entry,
            &WordPressKeyringCredentials {
                site_url: url.to_string(),
                username,
                application_password,
            },
        )?;
        drop(replaced);
        self.io.say(&format!(
            "Stored the credentials as '{entry}' in the OS credential store.\n"
        ));
        Ok(())
    }

    /// Claude Desktopの設定ファイルに足す。登録したら`true`
    fn register_claude_desktop(
        &mut self,
        launch: &Launch,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let paths = select_claude_desktop_configs(&claude_desktop_config_candidates());
        if paths.is_empty() {
            if cfg!(any(target_os = "windows", target_os = "macos")) {
                self.io.say("Claude Desktop: not found (skipped).");
            }
            return Ok(false);
        }
        let list = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if !confirm(
            self.io,
            &format!("Register mcp-rs with Claude Desktop ({list})?"),
            true,
        )? {
            self.io.say(&format!(
                "Skipped. To add it yourself, put this under \"mcpServers\" in {list}:\n{}\n",
                claude_desktop_entry_text(launch)
            ));
            return Ok(false);
        }
        let mut registered = false;
        for path in &paths {
            match self.add_claude_desktop_file(path, launch) {
                Ok(done) => registered |= done,
                Err(e) => self.io.say(&format!(
                    "Claude Desktop: could not update {}: {e}\nTo add it yourself, put this under \"mcpServers\":\n{}\n",
                    path.display(),
                    claude_desktop_entry_text(launch)
                )),
            }
        }
        Ok(registered)
    }

    /// Claude Desktopの設定ファイル1つに足す。足したら`true`
    fn add_claude_desktop_file(
        &mut self,
        path: &Path,
        launch: &Launch,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let config = read_claude_desktop_config(path)?;
        let mut replace = false;
        if claude_desktop_has_entry(&config) {
            let (question, default) = self.replace_question(
                &path.display().to_string(),
                same_name_server(&config).as_ref(),
            );
            replace = confirm(self.io, &question, default)?;
            if !replace {
                self.io.say("Kept the Claude Desktop settings as they are.");
                return Ok(false);
            }
        }
        let remove = self.choose_duplicates_to_remove(
            "Claude Desktop",
            &other_mcp_rs_servers(&config),
            launch,
        )?;
        match add_to_claude_desktop(path, launch, replace, &remove)? {
            Some(backup) => self.io.say(&format!(
                "Claude Desktop: registered in {} (the previous settings are kept as {}).",
                path.display(),
                backup.display()
            )),
            None => self.io.say(&format!(
                "Claude Desktop: registered in {}.",
                path.display()
            )),
        }
        Ok(true)
    }

    /// 同じ名前（`mcp-rs`）の登録を置き換えるかの質問と、その既定（PR #688の
    /// レビュー）。今の登録が使う設定ファイルを残すと選んだとき（`kept_config`）
    /// は、新しい設定ファイルに無いサイトと設定を挙げ、1つでもあれば、既定
    /// では置き換えない
    ///
    /// 比べるのは、置き換える登録（`existing`）が実際に読む設定ファイル
    /// （クライアントごとに違うことがある）。残すと選んでいなくても、別の
    /// 設定ファイル（意図して並べたもの等）を読む登録なら比べる。新しい
    /// 設定ファイル・置き換えると選んだ前の設定ファイルを読む登録は、既定で
    /// 置き換える。登録を読めなければ、残すと選んだ設定ファイルで比べる。
    /// 残すと選んだのに、その設定ファイルを確かめられない（相対パス・
    /// 読めない）ときは、既定では置き換えない（PR #688のレビュー）
    fn replace_question(&self, client: &str, existing: Option<&OtherServer>) -> (String, bool) {
        let question = format!("{client} already has a server named \"{SERVER_NAME}\".");
        let kept = self.kept_config.as_deref();
        let path = match existing {
            Some(server) => server
                .effective_config()
                .map(crate::config::expand_config_path)
                .or_else(crate::config::user_config_path),
            None => kept.map(str::to_string),
        };
        let ours = self.config_path.display().to_string();
        if existing.is_none() && kept.is_none()
            || path.as_deref().is_some_and(|path| {
                same_config_file(Some(path), &ours)
                    || self
                        .superseded
                        .iter()
                        .any(|replaced| same_config_file(Some(path), replaced))
            })
        {
            return (format!("{question} Replace it?"), true);
        }
        // 相対パスは、クライアントが起動するフォルダで決まり、ここで読む
        // ファイルと違うことがある（`choose_duplicates_to_remove`と同じ）
        let checked = path
            .as_deref()
            .filter(|path| !Path::new(path).is_relative())
            .and_then(|path| other_config_sites(path).map(|sites| (path, sites)));
        // 残すと選んでいなければ、確かめられない設定ファイルは、今までどおり
        // 既定で置き換える（無いファイル等、失われるものが分からない）
        if checked.is_none() && kept.is_none() {
            return (format!("{question} Replace it?"), true);
        }
        let Some((path, (urls, extras))) = checked else {
            return (
                format!(
                    "{question} It uses {}, which mcp-rs init cannot check, so it may have sites or settings that the new config file does not have. Replace it?",
                    path.as_deref().unwrap_or("a config file mcp-rs init cannot find")
                ),
                false,
            );
        };
        let new_urls = self.new_config_site_urls();
        let lost: Vec<String> = urls
            .iter()
            .filter(|url| !new_urls.contains(url))
            .map(|url| format!("the site {url}"))
            .chain(self.changed_site_names(path, true))
            .chain(extras)
            .collect();
        if lost.is_empty() {
            return (format!("{question} Replace it?"), true);
        }
        (
            format!(
                "{question} It uses {path}, which has settings that the new config file does not have, which would be lost: {}. Replace it?",
                lost.join(", ")
            ),
            false,
        )
    }

    /// 新しい設定ファイルで使うサイト（最初のサイトも、前からあるサイトも、
    /// この実行で足したサイトも）のURL（比べる形。PR #688のレビュー）。
    /// `enabled = false`のサイトは、移したとはみなさない。今の設定ファイル
    /// だけで決める（#774。実行中に手で消したサイトは、移したとみなさない）
    fn new_config_site_urls(&self) -> Vec<String> {
        read_toml(&self.config_path)
            .map(|table| enabled_site_urls(&table))
            .unwrap_or_default()
    }

    /// 設定ファイル（`path`）を新しい設定ファイルに置き換えると変わる、
    /// サイトの名前と`site`を省いた呼び出しのサイト（PR #688のレビュー）。
    /// どちらかを読めなければ無し。`same_server`は`changed_site_names`を参照
    fn changed_site_names(&self, path: &str, same_server: bool) -> Vec<String> {
        match (read_toml(Path::new(path)), read_toml(&self.config_path)) {
            (Some(old), Some(new)) => changed_site_names(&old, &enabled_sites(&new), same_server),
            _ => Vec::new(),
        }
    }

    /// 別の名前で登録された mcp-rs（手で登録したもの等）を、1つずつ消すかを
    /// 聞く。消すものの名前を返す。同じ mcp-rs が2つ動くと、同じツールが
    /// 2組並び、AIがどちらを使うか分からなくなる（#575）
    ///
    /// 同じ設定ファイルを使うものは重複なので、既定は「はい」。別の設定
    /// ファイル（2つ目のサイト・データベース用等）のものは、意図して並べて
    /// いることがあるので、そのパスを見せて、既定は「いいえ」にする（PR #583
    /// のレビュー。Claude Code・Copilotの登録は、消すと控えが残らない）
    fn choose_duplicates_to_remove(
        &mut self,
        client: &str,
        others: &[OtherServer],
        launch: &Launch,
    ) -> io::Result<Vec<String>> {
        let mut remove = Vec::new();
        for other in others {
            // 質問ごとに、今の設定ファイルを読み直す（#779。質問の間に手で
            // サイトを消したら、足したサイトとみなさない）
            let new_urls = self.new_config_site_urls();
            let name = &other.name;
            // 起動で実際に読む設定ファイルで照合する（PR #671のレビュー）
            let effective = other.effective_config();
            let replaced = self
                .superseded
                .iter()
                .find(|path| same_config_file(effective, path));
            let same_config = same_config_file(effective, &launch.config) || replaced.is_some();
            // この実行で足したサイトを使う、別の設定ファイルの登録（#657）。
            // `~`は起動と同じく展開する。相対パスは、クライアントが起動する
            // フォルダで決まり、ここで読むファイルと違うことがあるので、
            // 既定では消さない。その設定ファイルに、足していないサイトや
            // データベース・プラグインがあれば、既定では消さない（PR #671の
            // レビュー）
            let other_path = effective
                .map(crate::config::expand_config_path)
                .or_else(crate::config::user_config_path);
            let relative = other_path
                .as_deref()
                .is_some_and(|path| Path::new(path).is_relative());
            // 新しい設定ファイルの最初のサイトも、足したサイトとみなす
            // （PR #688のレビュー）
            let is_added = |url: &String| new_urls.contains(url);
            // 足していないサイトと、サイトごとの設定（`post_types`等）・
            // `[server]`等を、消すと失われるものとして挙げる（#684）
            let (added, covered, lost) = match other_path.as_deref().and_then(other_config_sites) {
                Some((urls, extras)) if !same_config => {
                    let mut lost: Vec<String> = urls
                        .iter()
                        .filter(|url| !is_added(url))
                        .map(|url| format!("the site {url}"))
                        .collect();
                    // 変わるサイトの名前（PR #688のレビュー）
                    if let Some(path) = other_path.as_deref() {
                        lost.extend(self.changed_site_names(path, false));
                    }
                    lost.extend(extras);
                    (
                        urls.iter().find(|url| is_added(url)).cloned(),
                        lost.is_empty(),
                        lost,
                    )
                }
                _ => (None, false, Vec::new()),
            };
            let question = if let Some(url) = &added {
                let rest = if covered && !relative && other.env_config.is_none() {
                    "Remove it, so that only one mcp-rs uses the site?".to_string()
                } else if !lost.is_empty() {
                    format!(
                        "It has settings that the new config file does not have, which would be lost: {}. Remove it?",
                        lost.join(", ")
                    )
                } else {
                    "It may also have other sites or settings, or it is a relative path. Remove it?"
                        .to_string()
                };
                format!(
                    "{client} also starts mcp-rs as \"{name}\" with another config file ({}) for {url}, which the new config file now has as a site. {rest}",
                    effective.unwrap_or("~/.config/mcp-rs/config.toml")
                )
            } else if let Some(replaced) = replaced {
                format!(
                    "{client} also starts mcp-rs as \"{name}\" with the previous config file ({replaced}), which the new one replaces. Remove it, so that only one mcp-rs runs?"
                )
            } else if same_config {
                format!(
                    "{client} also starts mcp-rs as \"{name}\" with the same config file. Remove it, so that only one mcp-rs runs? (otherwise the same tools appear twice)"
                )
            } else {
                format!(
                    "{client} also starts mcp-rs as \"{name}\" with another config file ({}). If it is the setup you are replacing, remove it (otherwise the same tools may appear twice). Remove it?",
                    effective.unwrap_or("~/.config/mcp-rs/config.toml")
                )
            };
            // `MCP_RS_CONFIG`で別の設定ファイルを読む登録は、既定では消さない
            let overridden = other.env_config.is_some();
            let default = same_config || (added.is_some() && covered && !relative && !overridden);
            if confirm(self.io, &question, default)? {
                remove.push(name.clone());
            } else if same_config {
                self.io.say(&format!(
                    "Kept \"{name}\". {client} will start two mcp-rs servers with the same tools; remove one of them later."
                ));
            } else {
                self.io.say(&format!("Kept \"{name}\"."));
            }
        }
        Ok(remove)
    }

    /// `claude`・`copilot`のコマンドで登録する。登録したら`true`。
    /// コマンドが動かなくても、ほかのクライアントの登録に進む
    fn register_cli(
        &mut self,
        launch: &Launch,
        cli: &Cli,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let manual = cli.add_command_text(launch);
        let Some(program) = find_program(cli.program) else {
            self.io.say(&format!(
                "{}: the `{}` command was not found (skipped). If you use it, register mcp-rs with:\n  {manual}\n",
                cli.label, cli.program
            ));
            return Ok(false);
        };
        if !confirm(
            self.io,
            &format!("Register mcp-rs with {}?", cli.label),
            true,
        )? {
            self.io
                .say(&format!("Skipped. To register it yourself:\n  {manual}\n"));
            return Ok(false);
        }
        // 登録の内容（環境変数等）は表示しない
        let exists = Command::new(&program)
            .args(["mcp", "get", SERVER_NAME])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        // クライアントの設定ファイル（内容は表示しない）
        let config_file = cli.config_file();
        let client_config = config_file
            .as_ref()
            .and_then(|path| read_json_file(path).ok());
        // 置き換える前の登録（登録に失敗したら戻す。#710）
        let previous_entry = client_config
            .as_ref()
            .and_then(|config| config.get("mcpServers"))
            .and_then(|servers| servers.get(SERVER_NAME))
            .cloned();
        // Claude Codeで、`mcp get`で見つかるのに、ユーザーの設定に無い登録は、
        // 別のスコープ（このフォルダのlocal・project）にある。`--scope user`
        // では消せず、このフォルダではそちらが使われ続ける（#710）
        let in_other_scope =
            cli.has_scopes() && exists && previous_entry.is_none() && client_config.is_some();
        if exists {
            // 別のスコープの登録は、ここでは読めない。そのときは、残すと
            // 選んだ設定ファイルで比べる
            let existing = client_config.as_ref().and_then(same_name_server);
            let (question, default) = self.replace_question(cli.label, existing.as_ref());
            if !confirm(self.io, &question, default)? {
                self.io
                    .say(&format!("Kept the {} settings as they are.", cli.label));
                return Ok(false);
            }
        }
        // 別の名前のmcp-rs。消すかは、前の登録を消す前に聞き終える（#710。
        // 以前は消してから聞き、途中で終わると、前の登録が失われた）
        let others = client_config
            .as_ref()
            .map(other_mcp_rs_servers)
            .unwrap_or_default();
        let remove = self.choose_duplicates_to_remove(cli.label, &others, launch)?;
        let mut removed_previous = false;
        if exists && !in_other_scope {
            // 聞いている間に、別の手段（ほかのターミナルの`mcp add`等）で
            // 登録が変わっていたら、消さずに残す（PR #711のレビュー。消して
            // 登録に失敗すると、古い内容を戻してしまう）
            let current_entry = config_file
                .as_ref()
                .and_then(|path| read_json_file(path).ok())
                .and_then(|config| config.get("mcpServers")?.get(SERVER_NAME).cloned());
            if current_entry != previous_entry {
                self.io.say(&format!(
                    "{}: \"{SERVER_NAME}\" was changed while mcp-rs init was asking, so it was kept as it is. Run mcp-rs init again to replace it.",
                    cli.label
                ));
                return Ok(false);
            }
            // 消せなくても、登録を試す（PR #583のレビュー）
            match run_quietly(&program, &cli.remove_args(SERVER_NAME)) {
                Ok(()) => removed_previous = true,
                Err(reason) => self.io.say(&format!(
                    "{}: could not remove the existing \"{SERVER_NAME}\" ({reason}). Trying to register mcp-rs anyway.",
                    cli.label
                )),
            }
        }
        match run_quietly(&program, &cli.add_args(launch)) {
            Ok(()) => {
                self.io.say(&format!("{}: registered.", cli.label));
                if in_other_scope {
                    self.io.say(&format!(
                        "{}: another \"{SERVER_NAME}\" is registered outside your user settings (for example only for one folder, or in a project's .mcp.json). Where it applies, {} uses it instead of this one. Check with `{} mcp get {SERVER_NAME}`, and remove it there if it is an old one.",
                        cli.label, cli.label, cli.program
                    ));
                }
                for name in remove {
                    match run_quietly(&program, &cli.remove_args(&name)) {
                        Ok(()) => self.io.say(&format!("{}: removed \"{name}\".", cli.label)),
                        Err(reason) => self.io.say(&format!(
                            "{}: could not remove \"{name}\" ({reason}). Remove it with `{} {}`.",
                            cli.label,
                            cli.program,
                            cli.remove_args(&name).join(" ")
                        )),
                    }
                }
                Ok(true)
            }
            Err(reason) => {
                self.io.say(&format!(
                    "{}: registering failed ({reason}).\nRegister it yourself with:\n  {manual}\n",
                    cli.label
                ));
                // 消した前の登録を戻す（#710）
                if let (true, Some(path), Some(entry)) =
                    (removed_previous, config_file.as_ref(), previous_entry)
                {
                    match restore_server(path, SERVER_NAME, entry) {
                        Ok(()) => self.io.say(&format!(
                            "{}: restored the previous \"{SERVER_NAME}\".\n",
                            cli.label
                        )),
                        Err(e) => self.io.say(&format!(
                            "{}: could not restore the previous \"{SERVER_NAME}\" ({e}).\n",
                            cli.label
                        )),
                    }
                }
                Ok(false)
            }
        }
    }
}

/// 設定ファイルがHTTPモード（`[transport] type = "http"`）か（#710）
fn uses_http_transport(config_path: &str) -> bool {
    // 起動と同じく、`type`と`transport_type`のどちらでも読む
    std::fs::read_to_string(config_path)
        .ok()
        .and_then(|text| {
            text.trim_start_matches('\u{feff}')
                .parse::<toml::Table>()
                .ok()
        })
        .and_then(|table| {
            let transport = table.get("transport")?;
            transport
                .get("type")
                .or_else(|| transport.get("transport_type"))
                .and_then(toml::Value::as_str)
                .map(|kind| kind.trim() == "http")
        })
        .unwrap_or(false)
}

/// クライアントの設定ファイルの`mcpServers`に、`name`の登録を戻す（#710）。
/// 既に同じ名前があれば、何もしない
fn restore_server(path: &Path, name: &str, entry: serde_json::Value) -> Result<(), String> {
    let mut config = read_json_file(path)?;
    let servers = config
        .as_object_mut()
        .ok_or_else(|| format!("{} is not a JSON object", path.display()))?
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| format!("mcpServers in {} is not an object", path.display()))?;
    if servers.contains_key(name) {
        return Ok(());
    }
    servers.insert(name.to_string(), entry);
    let content = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    write_atomically(path, &content, true).map_err(|e| e.to_string())
}

/// 資格情報ストアが使えるかを確かめる（`os-keyring`無しのビルド、
/// Secret Serviceの無いLinux等では使えない）
pub(crate) fn check_store(store: &dyn SecretStore) -> Result<(), Box<dyn std::error::Error>> {
    match store.get("mcp-rs-init-check") {
        Ok(_) => Ok(()),
        Err(e) => Err(format!(
            "the OS credential store cannot be used ({e}). mcp-rs init keeps the WordPress credentials there; see the README for other ways (environment variables or encrypted credentials)"
        )
        .into()),
    }
}

/// コマンドを動かす。出力は表示しない（登録の内容に秘密があることがある）。
/// 失敗したら、エラーの出力の最後の行を返す
pub(crate) fn run_quietly(program: &Path, args: &[String]) -> Result<(), String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run {}: {e}", program.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let last = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no error message")
        .trim()
        .to_string();
    Err(last)
}

/// クライアントが起動するmcp-rs
struct Launch {
    exe: String,
    config: String,
}

impl Launch {
    /// mcp-rsに渡す引数
    fn args(&self) -> Vec<String> {
        vec!["--config".to_string(), self.config.clone()]
    }
}

/// 登録のコマンドを持つクライアント
pub(crate) struct Cli {
    pub(crate) label: &'static str,
    pub(crate) program: &'static str,
    /// `mcp add`の、名前より前に付ける引数
    add_options: &'static [&'static str],
    /// `mcp remove`の、名前より後に付ける引数
    remove_options: &'static [&'static str],
    /// 登録を書く設定ファイル（別の名前のmcp-rsを探すために読む）
    config_file: fn() -> Option<PathBuf>,
}

impl Cli {
    /// Claude Code。どのフォルダで開いても使えるよう、ユーザーの設定に入れる
    /// （`--scope project`は、共有の`.mcp.json`に書くので使わない）
    pub(crate) const CLAUDE_CODE: Cli = Cli {
        label: "Claude Code",
        program: "claude",
        add_options: &["--scope", "user"],
        remove_options: &["--scope", "user"],
        config_file: claude_code_config_file,
    };
    /// Copilot CLI（VS CodeのCopilotのチャットも、これの登録を使う）。
    /// `~/.copilot/mcp-config.json`に書く
    pub(crate) const COPILOT: Cli = Cli {
        label: "GitHub Copilot (VS Code)",
        program: "copilot",
        add_options: &[],
        remove_options: &[],
        config_file: copilot_config_file,
    };

    fn add_args(&self, launch: &Launch) -> Vec<String> {
        let mut args: Vec<String> = ["mcp", "add"].iter().map(|s| s.to_string()).collect();
        args.extend(self.add_options.iter().map(|s| s.to_string()));
        args.push(SERVER_NAME.to_string());
        args.push("--".to_string());
        args.push(launch.exe.clone());
        args.extend(launch.args());
        args
    }

    pub(crate) fn remove_args(&self, name: &str) -> Vec<String> {
        let mut args: Vec<String> = ["mcp", "remove", name]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(self.remove_options.iter().map(|s| s.to_string()));
        args
    }

    pub(crate) fn config_file(&self) -> Option<PathBuf> {
        (self.config_file)()
    }

    /// 登録にスコープ（ユーザー・local・project）があるか（Claude Code）
    fn has_scopes(&self) -> bool {
        !self.remove_options.is_empty()
    }

    /// 手で実行するときのコマンド
    fn add_command_text(&self, launch: &Launch) -> String {
        let args: Vec<String> = self.add_args(launch).iter().map(|a| quote_arg(a)).collect();
        format!("{} {}", self.program, args.join(" "))
    }
}

/// ホームフォルダ
fn home_dir() -> Option<PathBuf> {
    crate::config::home_dir_from_env().map(PathBuf::from)
}

/// Claude Codeのユーザーの設定（`--scope user`の登録）。
/// `CLAUDE_CONFIG_DIR`があれば、その中
fn claude_code_config_file() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir).join(".claude.json")),
        None => Some(home_dir()?.join(".claude.json")),
    }
}

/// Copilot CLIのユーザーの設定。`COPILOT_HOME`があれば、その中（#710。
/// Copilot CLIは、`COPILOT_HOME`で設定の場所を変えられる。以前は見ず、
/// 前の登録・別の名前の登録を、使っていないファイルで探していた）
fn copilot_config_file() -> Option<PathBuf> {
    copilot_config_file_in(
        std::env::var_os("COPILOT_HOME").filter(|dir| !dir.is_empty()),
        home_dir(),
    )
}

fn copilot_config_file_in(
    copilot_home: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let dir = match copilot_home {
        Some(dir) => PathBuf::from(dir),
        None => home?.join(".copilot"),
    };
    Some(dir.join("mcp-config.json"))
}

/// `command`が mcp-rs の実行ファイルか（ファイル名で見分ける）
fn is_mcp_rs_command(command: &str) -> bool {
    let file = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    file == "mcp-rs" || file == "mcp-rs.exe"
}

/// 別の名前で mcp-rs を起動する登録
#[derive(Debug, PartialEq, Eq)]
struct OtherServer {
    name: String,
    /// `--config`の値（無ければ`None`。`~/.config/mcp-rs/config.toml`を読む）
    config: Option<String>,
    /// 登録の`env`で渡す`MCP_RS_CONFIG`（#632）。起動では`--config`より
    /// 優先される（PR #671のレビュー）
    env_config: Option<String>,
}

impl OtherServer {
    /// 起動で実際に読む設定ファイル（`MCP_RS_CONFIG`、無ければ`--config`）
    fn effective_config(&self) -> Option<&str> {
        self.env_config.as_deref().or(self.config.as_deref())
    }
}

/// `mcpServers`のうち、`mcp-rs`以外の名前で mcp-rs を起動するもの
fn other_mcp_rs_servers(config: &serde_json::Value) -> Vec<OtherServer> {
    let Some(servers) = config
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    servers
        .iter()
        .filter(|(name, server)| {
            name.as_str() != SERVER_NAME
                && server
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(is_mcp_rs_command)
        })
        .map(|(name, server)| mcp_rs_server(name, server))
        .collect()
}

/// `mcpServers`の`mcp-rs`の登録（PR #688のレビュー。置き換える前に、それが
/// 読む設定ファイルを調べる）
fn same_name_server(config: &serde_json::Value) -> Option<OtherServer> {
    config
        .get("mcpServers")
        .and_then(|servers| servers.get(SERVER_NAME))
        .map(|server| mcp_rs_server(SERVER_NAME, server))
}

/// `mcpServers`の1つの登録の、名前と設定ファイル
fn mcp_rs_server(name: &str, server: &serde_json::Value) -> OtherServer {
    let args: Vec<&str> = server
        .get("args")
        .and_then(serde_json::Value::as_array)
        .map(|args| args.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let env_config = crate::config::config_path_from_env(
        server
            .get("env")
            .and_then(|env| env.get(crate::config::CONFIG_ENV_VAR))
            .and_then(serde_json::Value::as_str),
    );
    OtherServer {
        name: name.to_string(),
        config: config_arg(&args),
        env_config,
    }
}

/// mcp-rsの引数の`--config`の値
fn config_arg(args: &[&str]) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if *arg == "--config" {
            return rest.next().map(|path| path.to_string());
        }
        if let Some(path) = arg.strip_prefix("--config=") {
            return Some(path.to_string());
        }
    }
    None
}

/// 環境変数`MCP_RS_CONFIG`（`value`）が、ここで書く設定ファイル（`ours`）と
/// 違うときのエラーの文。違わなければ`None`。相対パスは比べずに断る。
/// クライアントは、それぞれの作業フォルダで読むため（#774）
fn env_config_conflict(value: Option<&str>, ours: &str) -> Option<String> {
    let other = crate::config::config_path_from_env(value)?;
    let variable = crate::config::CONFIG_ENV_VAR;
    let expanded = crate::config::expand_config_path(&other);
    if Path::new(&expanded).is_relative() {
        return Some(format!(
            "the environment variable {variable} is set to the relative path {other}, and mcp-rs uses it instead of --config. MCP clients that pass it on (such as Claude Code and VS Code) read it from their own working folder, so it may not be {ours}. Remove the variable, or set it to an absolute path, and run mcp-rs init again"
        ));
    }
    if same_config_file(Some(&expanded), ours) {
        return None;
    }
    Some(format!(
        "the environment variable {variable} is set to {other}, and mcp-rs uses it instead of --config. MCP clients that pass it on (such as Claude Code and VS Code) would start mcp-rs with that file, not with {ours}. Remove the variable and run mcp-rs init again, or run mcp-rs init --config {}",
        quote_arg(&other)
    ))
}

/// 2つの設定ファイルが同じか（`None`は`--config`無し、つまり
/// `~/.config/mcp-rs/config.toml`）。`~/`を展開し、区切り文字をそろえ、
/// Windowsでは大文字・小文字を区別しない
fn same_config_file(other: Option<&str>, ours: &str) -> bool {
    let normalize = |path: &str| {
        normalize_path(
            &crate::config::expand_config_path(path.trim()),
            cfg!(windows),
        )
    };
    let other = match other {
        Some(path) => path.to_string(),
        None => match crate::config::user_config_path() {
            Some(path) => path,
            None => return false,
        },
    };
    normalize(&other) == normalize(ours)
}

/// 表示するコマンドの引数を、貼り付けるシェル（WindowsはPowerShell、
/// ほかはsh・bash）でそのまま渡る形にする（#710）。以前は空白と引用符
/// だけを見て`"…"`で囲んだので、`$`・`` ` ``等を含むパスは、貼ると
/// 展開されて別のパスになった
fn quote_arg(arg: &str) -> String {
    quote_arg_for(arg, cfg!(windows))
}

fn quote_arg_for(arg: &str, powershell: bool) -> String {
    // そのままで渡る文字（PowerShellでは、先頭の`@`と`,`は特別）
    let bare = if powershell {
        !arg.starts_with('@')
            && arg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./:\\".contains(c))
    } else {
        arg.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=+@%,".contains(c))
    };
    if !arg.is_empty() && bare {
        return arg.to_string();
    }
    // 単一引用符の中は、何も展開されない
    if powershell {
        // PowerShellは、`'`と同じく`‘`・`’`・`‚`・`‛`も引用符とみなす。
        // 重ねると1文字になる
        let mut quoted = String::from("'");
        for c in arg.chars() {
            if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                quoted.push(c);
            }
            quoted.push(c);
        }
        quoted.push('\'');
        quoted
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// URLにユーザー名・パスワード（`https://user:pass@…`）があるか
fn url_has_credentials(input: &str) -> bool {
    url::Url::parse(input.trim())
        .is_ok_and(|url| !url.username().is_empty() || url.password().is_some())
}

/// 入力されたサイトのURLを、設定ファイルに書く形にする（前後の空白と、
/// 末尾の`/`を除く）。`https://`のURLでなければ`None`（WordPressの
/// ハンドラーは、`https://`でしか起動しない。PR #583のレビュー）
fn normalize_site_url(input: &str) -> Option<String> {
    let url = input.trim().trim_end_matches('/');
    site_origin(url)?;
    // ユーザー名・パスワードの入ったURLは、設定ファイルに平文で残るので
    // 受け付けない（#710）
    if url_has_credentials(url) {
        return None;
    }
    // ハンドラーと同じく、小文字の`https://`だけを受け付ける。手元の機械の
    // 使い捨てのサイトは、`http://`も受け付ける（#839）
    // `?`・`#`の付いたURLは、ハンドラーが断るので、ここで聞き直す
    // （PR #925のレビュー）
    if url.contains(['?', '#']) {
        return None;
    }
    (url.starts_with("https://")
        || (url.starts_with("http://") && crate::security::keyring_store::is_local_http_url(url)))
    .then(|| url.to_string())
}

/// 資格情報の名前の既定（サイトのホスト名。既定でないポートがあれば付ける）
fn default_entry_name(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            let host = parsed.host_str()?.to_string();
            Some(match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| "wordpress".to_string())
}

/// 書く設定ファイル。`wordpress`（サイトのURLと資格情報の名前）があれば
/// WordPressを使い、資格情報はOSの資格情報ストアから読む。無ければ
/// WordPressを使わない（データベースだけ、#645。`[database]`は後で書き足す）
fn config_toml(wordpress: Option<(&str, &str)>) -> String {
    let mut text = format!(
        "# mcp-rs config file, written by `mcp-rs init` (mcp-rs {version}).
# Check it with: mcp-rs check --config <this file>
# Settings: https://n-takatsu.github.io/mcp-rs/docs/guides/#config-file

config_version = {config_version}

[transport]
type = \"stdio\"

[server]
# Logs go to a file, never to standard output in STDIO mode
log_level = \"warn\"
",
        version = env!("CARGO_PKG_VERSION"),
        config_version = crate::config_migrate::CURRENT_VERSION,
    );
    text.push('\n');
    match wordpress {
        Some((url, entry)) => text.push_str(&wordpress_toml(url, entry)),
        // `--config`で読むときは`[handlers]`が要る（無いと起動しない）
        None => {
            text.push_str("# Without WordPress (mcp-rs init can add a site later)\n[handlers]\n")
        }
    }
    text
}

/// 1つのサイトの`[handlers.wordpress]`の節
fn wordpress_toml(url: &str, entry: &str) -> String {
    let quote = |s: &str| toml::Value::String(s.to_string()).to_string();
    format!(
        "[handlers.wordpress]
enabled = true
url = {url}
# The username and the Application Password are kept in the OS credential
# store under this name (mcp-rs wordpress-keyring show {entry_plain})
keyring = {entry}
",
        url = quote(url),
        entry = quote(entry),
        entry_plain = entry,
    )
}

/// 確かめた設定で、WordPressを使うか（#645）。`[handlers.wordpress]`が
/// 無い・`enabled = false`・`enabled`が無いときは、`WordPress`の項目が
/// SKIP・WARNになる（PR #671のレビュー。登録の判断は、確かめた設定と同じ
/// 読み込みの結果で行う）
fn report_uses_wordpress(report: &crate::check::Report) -> bool {
    !report.find("WordPress").is_some_and(|(status, _)| {
        matches!(
            status,
            crate::check::Status::Skip | crate::check::Status::Warn
        )
    })
}

/// 設定ファイルにあるWordPressのサイト（#657）
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConfiguredSite {
    /// `[handlers.wordpress.sites.<名前>]`の名前。1つのサイトの形なら`None`
    name: Option<String>,
    url: String,
    keyring: Option<String>,
}

impl ConfiguredSite {
    /// 表示に付ける名前（` (site 'blog')`）
    fn label(&self) -> String {
        self.name
            .as_deref()
            .map(|name| format!(" (site '{name}')"))
            .unwrap_or_default()
    }
}

/// 比べるための、サイトのURL（末尾の`/`を除く）。`${VAR}`は、起動と同じく
/// 展開する（PR #671のレビュー。展開できなければ、そのまま）
fn comparable_site_url(url: &str) -> String {
    let url = if url.contains("${") {
        crate::config::McpConfig::expand_env_vars(url).unwrap_or_else(|_| url.to_string())
    } else {
        url.to_string()
    };
    normalize_site_url(&url).unwrap_or_else(|| url.trim().trim_end_matches('/').to_string())
}

/// 設定で使う（`enabled`の）WordPressのサイトのURL（比べる形。PR #688の
/// レビュー）
fn enabled_site_urls(table: &toml::Table) -> Vec<String> {
    enabled_sites(table)
        .sites
        .into_iter()
        .map(|(_, url)| url)
        .collect()
}

/// 設定で使うサイト（`sites`の名前と、比べる形のURL）と、`site`を省いた
/// ツールの呼び出しが使うサイトのURL
#[derive(Debug, Default, PartialEq, Eq)]
struct EnabledSites {
    /// 1つのサイトの形なら、名前は`None`
    sites: Vec<(Option<String>, String)>,
    default: Option<String>,
}

/// 設定で使うサイト（PR #688のレビュー）。全体の`enabled`が`true`で
/// なければ無し。`sites`の各サイトは、`enabled = false`と書いたもの以外
/// （起動と同じ）。`${VAR}`のURLは、登録が渡す環境変数で決まるので、含めない
fn enabled_sites(table: &toml::Table) -> EnabledSites {
    let Some(wordpress) = table.get("handlers").and_then(|h| h.get("wordpress")) else {
        return EnabledSites::default();
    };
    let enabled = |value: &toml::Value, default: bool| {
        value
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(default)
    };
    if !enabled(wordpress, false) {
        return EnabledSites::default();
    }
    let url = |value: &toml::Value| {
        value
            .get("url")
            .and_then(toml::Value::as_str)
            .filter(|url| !url.contains("${"))
            .map(comparable_site_url)
    };
    match wordpress.get("sites").and_then(toml::Value::as_table) {
        Some(sites) if !sites.is_empty() => {
            let sites: Vec<(Option<String>, String)> = sites
                .iter()
                .filter(|(_, site)| enabled(site, true))
                .filter_map(|(name, site)| url(site).map(|url| (Some(name.clone()), url)))
                .collect();
            // 起動と同じく、`default_site`を省けるのは、使うサイトが1つの
            // ときだけで、そのサイトが既定になる（PR #688のレビュー）
            let default = match wordpress.get("default_site").and_then(toml::Value::as_str) {
                Some(name) => sites
                    .iter()
                    .find(|(site, _)| site.as_deref() == Some(name))
                    .map(|(_, url)| url.clone()),
                None if sites.len() == 1 => Some(sites[0].1.clone()),
                None => None,
            };
            EnabledSites { sites, default }
        }
        _ => {
            let url = url(wordpress);
            EnabledSites {
                default: url.clone(),
                sites: url.map(|url| (None, url)).into_iter().collect(),
            }
        }
    }
}

/// 別の設定ファイル（`old`）を新しい設定（`new`）に置き換えると、変わる
/// サイトの名前と、`site`を省いた呼び出しが使うサイト（PR #688のレビュー）。
/// 新しい設定にも同じURLがあるのに名前が違うと、`site`にその名前を渡す
/// 呼び出しが失敗する。`site`を省いた呼び出しは、別のサイトに送られる。
/// 新しい設定に無いサイトは、ほかで挙げるので、ここでは挙げない
///
/// `site`を省いた呼び出しのサイトは、`same_server`（同じ名前の登録を置き換える。
/// 同じサーバーへの呼び出しの送り先が変わる）なら、前の設定が1つのサイトの
/// 形でも比べる。別の名前の登録を消すときは、前の設定が複数のサイトの形の
/// ときだけ比べる。1つのサイトの登録を、ほかのサイトと同じmcp-rsへまとめる
/// のは#657の流れで、そのサイトは引数`site`で選ぶ
fn changed_site_names(old: &toml::Table, new: &EnabledSites, same_server: bool) -> Vec<String> {
    let old = enabled_sites(old);
    let mut changed: Vec<String> = old
        .sites
        .iter()
        .filter_map(|(name, url)| {
            let name = name.as_ref()?;
            // 新しい設定が1つのサイトの形なら、引数`site`は無く、どの呼び出しも
            // そのサイトに送られるので、名前の変更には当たらない
            let new_names: Vec<&String> = new
                .sites
                .iter()
                .filter(|(_, new_url)| new_url == url)
                .filter_map(|(new_name, _)| new_name.as_ref())
                .collect();
            let renamed = !new_names.is_empty() && !new_names.contains(&name);
            renamed.then(|| format!("the site name '{name}' for {url}"))
        })
        .collect();
    // `site`を省いた呼び出しが使うサイトが変わる
    let named = old.sites.iter().any(|(name, _)| name.is_some());
    if let Some(default) = old.default.as_ref().filter(|_| named || same_server) {
        if new.default.as_ref() != Some(default) && new.sites.iter().any(|(_, url)| url == default)
        {
            changed.push(format!(
                "tool calls without `site` going to {default} (default_site)"
            ));
        }
    }
    changed
}

/// TOMLの設定ファイルを読む。読めなければ`None`
fn read_toml(path: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(path)
        .ok()?
        .trim_start_matches('\u{feff}')
        .parse()
        .ok()
}

/// `[handlers.wordpress]`が1つのサイトの形（`sites`が無い）で、
/// `enabled = true`でないときの、残った`url`（#774）。それ以外は`None`
fn disabled_single_site_url(table: &toml::Table) -> Option<String> {
    let wordpress = table.get("handlers")?.get("wordpress")?;
    let has_sites = wordpress
        .get("sites")
        .and_then(toml::Value::as_table)
        .is_some_and(|sites| !sites.is_empty());
    let enabled = wordpress.get("enabled").and_then(toml::Value::as_bool) == Some(true);
    if has_sites || enabled {
        return None;
    }
    wordpress
        .get("url")
        .and_then(toml::Value::as_str)
        .map(str::to_string)
}

/// 設定にあるWordPressのサイト（#657）
fn configured_sites(table: &toml::Table) -> Vec<ConfiguredSite> {
    let Some(wordpress) = table.get("handlers").and_then(|h| h.get("wordpress")) else {
        return Vec::new();
    };
    let site = |name: Option<String>, value: &toml::Value| {
        let url = value.get("url").and_then(toml::Value::as_str)?;
        Some(ConfiguredSite {
            name,
            url: comparable_site_url(url),
            // 資格情報ストアと同じく、前後の空白を除く（PR #671のレビュー）
            keyring: value
                .get("keyring")
                .and_then(toml::Value::as_str)
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty()),
        })
    };
    match wordpress.get("sites").and_then(toml::Value::as_table) {
        Some(sites) if !sites.is_empty() => sites
            .iter()
            .filter_map(|(name, value)| site(Some(name.clone()), value))
            .collect(),
        _ => site(None, wordpress).into_iter().collect(),
    }
}

/// `[database]`のパスワードを入れた、資格情報ストアの項目の名前
fn database_keyring(table: &toml::Table) -> Vec<String> {
    table
        .get("database")
        .and_then(|db| db.get("keyring"))
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| vec![name.to_string()])
        .unwrap_or_default()
}

/// 別の設定ファイルの、WordPressのサイトのURLと、`init`が書く設定に無いもの
/// （`[database]`・`[[plugins]]`・サイトごとの`post_types`・`[server]`等。
/// #657・#684）。読めなければ`None`
fn other_config_sites(path: &str) -> Option<(Vec<String>, Vec<String>)> {
    let table = std::fs::read_to_string(path)
        .ok()?
        .trim_start_matches('\u{feff}')
        .parse::<toml::Table>()
        .ok()?;
    // `${VAR}`のURLは、その登録が渡す環境変数で決まり、ここでは分からない。
    // 一致とはみなさず、既定では残す（PR #671のレビュー）
    let raw_urls = |value: &toml::Value| {
        value
            .get("url")
            .and_then(toml::Value::as_str)
            .is_some_and(|url| url.contains("${"))
    };
    let wordpress = table.get("handlers").and_then(|h| h.get("wordpress"));
    let unknown = wordpress.is_some_and(|w| {
        raw_urls(w)
            || w.get("sites")
                .and_then(toml::Value::as_table)
                .is_some_and(|sites| sites.values().any(raw_urls))
    });
    let urls = if unknown {
        Vec::new()
    } else {
        configured_sites(&table)
            .into_iter()
            .map(|site| site.url)
            .collect()
    };
    let mut extras = Vec::new();
    if unknown {
        extras.push("a site URL from an environment variable (${...})".to_string());
    }
    extras.extend(extra_settings(&table));
    Some((urls, extras))
}

/// `taken`に無い名前（あれば`-2`・`-3`…を付ける）
fn unique_name(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|name| name == base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !taken.contains(name))
        .unwrap_or_else(|| base.to_string())
}

/// サイトの名前の既定（#657）。ホスト名の最初の部分（`www.`は除く。
/// 例: `blog.example.com`は`blog`）を、使える文字（英小文字・数字・`_`・`-`）
/// にしたもの
fn suggested_site_name(url: &str, taken: &[String]) -> String {
    const MAX: usize = 28; // `-2`等を付けても32文字に収まるように
    let host = url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .unwrap_or_default();
    let base = if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        host.clone()
    } else {
        host.split('.')
            .find(|label| *label != "www" && !label.is_empty())
            .unwrap_or_default()
            .to_string()
    };
    let mut name: String = base
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    name = name.trim_matches('-').chars().take(MAX).collect();
    if name.is_empty() {
        name = "site".to_string();
    }
    unique_name(&name, taken)
}

/// `[handlers.wordpress]`のうち、サイトごとに書くもの（`sites`の形では、
/// 各サイトの表に書く。#640。`debug_log`は#839）
const SITE_KEYS: [&str; 6] = [
    "url",
    "username",
    "password",
    "keyring",
    "encrypted_credentials",
    "debug_log",
];

/// 設定ファイルの中身に、サイトを足す（#657）。コメント等は残す。
/// `existing`があれば、1つのサイトの形の今のサイトを、その名前で`sites`の
/// 下に移し、既定のサイトにする。足した中身と、既定のサイトの名前を返す
pub(crate) fn add_site_toml(
    text: &str,
    existing: Option<&str>,
    name: &str,
    url: &str,
    entry: &str,
) -> Result<(String, String), String> {
    // 足す前に使っていた既定のサイト（`default_site`が無ければ、有効な
    // 最初のサイト。PR #671のレビュー）
    let previous_default = toml::from_str::<crate::config::McpConfig>(text)
        .ok()
        .and_then(|config| config.handlers.wordpress)
        .and_then(|wordpress| wordpress.site_list().ok())
        .and_then(|sites| sites.into_iter().next().map(|(name, _)| name));
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.message().to_string())?;
    let wordpress = doc
        .get_mut("handlers")
        .and_then(toml_edit::Item::as_table_mut)
        .and_then(|handlers| handlers.get_mut("wordpress"))
        .and_then(toml_edit::Item::as_table_mut)
        .ok_or("[handlers.wordpress] is not written as a table")?;
    // 1つのサイトの形から、`sites`の形にする
    let moved = match existing {
        Some(existing) => {
            let mut site = toml_edit::Table::new();
            for key in SITE_KEYS {
                if let Some((key, item)) = wordpress.remove_entry(key) {
                    site.insert_formatted(&key, item);
                }
            }
            site.decor_mut().set_prefix("\n");
            Some((existing.to_string(), site))
        }
        None => None,
    };
    if wordpress.get("sites").is_none() {
        let mut sites = toml_edit::Table::new();
        sites.set_implicit(true);
        wordpress.insert("sites", toml_edit::Item::Table(sites));
    }
    // 既定のサイト。無ければ、今のサイト（`site`を省いた呼び出しは、
    // 今までと同じサイトへ行く）
    let default_site = match wordpress.get("default_site").and_then(|v| v.as_str()) {
        Some(default_site) => default_site.to_string(),
        None => {
            let first = match &moved {
                Some((name, _)) => name.clone(),
                None => previous_default
                    .ok_or("the sites in [handlers.wordpress.sites] cannot be used as they are")?,
            };
            wordpress.insert("default_site", toml_edit::value(first.clone()));
            first
        }
    };
    let sites = wordpress
        .get_mut("sites")
        .and_then(toml_edit::Item::as_table_mut)
        .ok_or("[handlers.wordpress.sites] is not written as tables")?;
    if let Some((existing, site)) = moved {
        sites.insert(&existing, toml_edit::Item::Table(site));
    }
    let mut site = toml_edit::Table::new();
    site.decor_mut().set_prefix(format!(
        "\n# Added by mcp-rs init. The username and the Application Password are kept\n# in the OS credential store (mcp-rs wordpress-keyring show {entry})\n"
    ));
    site.insert("url", toml_edit::value(url));
    site.insert("keyring", toml_edit::value(entry));
    sites.insert(name, toml_edit::Item::Table(site));
    let text = doc.to_string();
    check_sites_config(&text)?;
    Ok((text, default_site))
}

/// WordPressのサイトが無い設定ファイルの中身に、最初のサイトを足す（#645）。
/// `[handlers.wordpress]`が無ければ節を書き足し、あれば（`enabled = false`
/// 等、PR #671のレビュー）、その節に`url`・`keyring`・`enabled = true`を書く
fn add_first_site_toml(text: &str, url: &str, entry: &str) -> Result<String, String> {
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| e.message().to_string())?;
    let new_text = if table
        .get("handlers")
        .and_then(|h| h.get("wordpress"))
        .is_none()
    {
        let mut new_text = text.to_string();
        if !new_text.is_empty() && !new_text.ends_with('\n') {
            new_text.push('\n');
        }
        new_text.push('\n');
        new_text.push_str(&wordpress_toml(url, entry));
        new_text
    } else {
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .map_err(|e: toml_edit::TomlError| e.message().to_string())?;
        let wordpress = doc
            .get_mut("handlers")
            .and_then(toml_edit::Item::as_table_like_mut)
            .and_then(|handlers| handlers.get_mut("wordpress"))
            .and_then(toml_edit::Item::as_table_like_mut)
            .ok_or("[handlers.wordpress] is not a table")?;
        // 前の資格情報は`keyring`と一緒に使えないので消す。ほかの設定
        // （`timeout_seconds`等）は残す（PR #778のレビュー）
        for key in ["username", "password", "encrypted_credentials"] {
            wordpress.remove(key);
        }
        // 別のサイトに替えるときは、前のサイトの`debug_log`を残さない
        // （新しいサイトのログとして、前のサイトのログを返すため。PR #925の
        // レビュー）
        if !wordpress
            .get("url")
            .and_then(toml_edit::Item::as_str)
            .is_some_and(|old| crate::handlers::wordpress_sites::same_site(old, url))
        {
            wordpress.remove("debug_log");
        }
        wordpress.insert("enabled", toml_edit::value(true));
        wordpress.insert("url", toml_edit::value(url));
        wordpress.insert("keyring", toml_edit::value(entry));
        doc.to_string()
    };
    check_sites_config(&new_text)?;
    Ok(new_text)
}

/// 設定ファイルの中身を、起動と同じ形で読み、WordPressのサイトの一覧を
/// 作れるかを確かめる（#657）
fn check_sites_config(text: &str) -> Result<(), String> {
    let config: crate::config::McpConfig =
        toml::from_str(text).map_err(|e| e.message().to_string())?;
    if let Some(wordpress) = &config.handlers.wordpress {
        wordpress.site_list()?;
    }
    Ok(())
}

/// `mcp-rs check`の、サイトのサインインの項目の名前（#657）。使うサイトが
/// 2つ以上なら、サイトの名前が付く。サイトは、資格情報の名前（サイトごとに
/// 違う）で探す（PR #671のレビュー。URLは`${VAR}`で書けるため）
fn sign_in_item(path: &Path, entry: &str) -> String {
    let entry = entry.trim();
    let name = crate::config::McpConfig::read_file(&path.display().to_string())
        .ok()
        .and_then(|config| config.handlers.wordpress)
        .and_then(|wordpress| wordpress.site_list().ok())
        .filter(|sites| sites.len() > 1)
        .and_then(|sites| {
            sites
                .into_iter()
                .find(|(_, site)| site.keyring.as_deref().map(str::trim) == Some(entry))
                .map(|(name, _)| name)
        });
    match name {
        Some(name) => format!("WordPress sign-in ({name})"),
        None => "WordPress sign-in".to_string(),
    }
}

/// 設定ファイルを新しく書くときに使うもの（#645）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uses {
    WordPress,
    Database,
    Both,
}

impl Uses {
    fn wordpress(self) -> bool {
        self != Uses::Database
    }

    fn database(self) -> bool {
        self != Uses::WordPress
    }
}

/// `[database]`の値を聞く。パスワードは資格情報ストアに入れる（#590）。
/// `entry`があれば、その名前で入れる（`database-keyring set <名前>`、#628。
/// そのときは、パスワードを空にできない）。`reserved`は、ほかで使う
/// 資格情報の項目の名前（WordPressのサイト等。PR #671のレビュー）。
/// 入れる前の項目の中身も返す（無ければ・入れなければ`None`）。入れて
/// 読み戻せなかったら、前の中身に戻す（PR #782のレビュー）
#[cfg(test)]
pub(crate) fn ask_database(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    entry: Option<&str>,
    reserved: &[String],
) -> Result<(DatabaseAnswers, PreviousEntry), Box<dyn std::error::Error>> {
    ask_database_unstored(io, store, entry, reserved)?.store(io, store)
}

/// `ask_database`と同じく聞くが、まだ資格情報ストアに入れない（#861）。
/// 呼ぶ側が、設定ファイルのロックの中で`store`を呼ぶため
pub(crate) fn ask_database_unstored(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    entry: Option<&str>,
    reserved: &[String],
) -> Result<PendingDatabase, Box<dyn std::error::Error>> {
    Ok(PendingDatabase(ask_database_questions(
        io, store, entry, reserved,
    )?))
}

/// 聞き終えて、まだ資格情報ストアに入れていない`[database]`の答え（#861）
pub(crate) struct PendingDatabase(DatabaseQuestions);

impl PendingDatabase {
    pub(crate) fn answers(&self) -> &DatabaseAnswers {
        &self.0.answers
    }

    /// パスワードを資格情報ストアに入れる。入れる前の項目の中身も返す。入れて
    /// 読み戻せなかったら、前の中身に戻す（PR #782のレビュー）
    pub(crate) fn store(
        self,
        io: &mut dyn Prompt,
        store: &dyn SecretStore,
    ) -> Result<(DatabaseAnswers, PreviousEntry), Box<dyn std::error::Error>> {
        let questions = self.0;
        let mut previous = None;
        if let Some(entry) = &questions.answers.keyring {
            check_database_entry(store, entry, questions.new_name)?;
            previous = store.get(entry.trim()).map_err(|e| e.to_string())?;
            if let Err(e) =
                store_database_password(io, store, &questions.answers, entry, questions.password)
            {
                return Err(put_back_entry(store, entry, previous, e));
            }
        }
        Ok((questions.answers, previous))
    }
}

/// 資格情報の項目の、入れる前の中身（無ければ`None`）
pub(crate) type PreviousEntry = Option<Zeroizing<String>>;

/// 入れた項目を前の中身に戻し（前に無ければ消し）、エラーにその結果を
/// 書き添える（#774・#779）
pub(crate) fn put_back_entry(
    store: &dyn SecretStore,
    name: &str,
    previous: PreviousEntry,
    e: Box<dyn std::error::Error>,
) -> Box<dyn std::error::Error> {
    let restored = match &previous {
        Some(previous) => store.set(name.trim(), previous),
        None => store.delete(name.trim()).map(|_| ()),
    };
    match restored {
        Ok(()) => format!("{e} (put '{name}' back as it was)"),
        Err(r) => format!("{e} (and could not put '{name}' back as it was: {r})"),
    }
    .into()
}

/// `ask_database_questions`の答え。パスワードは、まだ資格情報ストアに
/// 入れていない（#779）
struct DatabaseQuestions {
    answers: DatabaseAnswers,
    password: Zeroizing<String>,
    /// 項目の名前を、資格情報ストアに無い名前として選んだか（#779）
    new_name: bool,
}

/// `[database]`の値を聞く。パスワードは入れない（`ask_database`）
fn ask_database_questions(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    entry: Option<&str>,
    reserved: &[String],
) -> Result<DatabaseQuestions, Box<dyn std::error::Error>> {
    // 名前を渡されたとき（`database-keyring set <名前>`）は、質問を始める前に
    // 項目があるかを読む。無かった項目が質問の間に作られていたら、上書き
    // しない（PR #782のレビュー）
    let given_is_new = match entry {
        Some(entry) => database_entry(store, entry)?.is_none(),
        None => false,
    };
    io.say("Database");
    let engine = loop {
        let answer = io
            .ask("Engine: postgresql, mysql or mariadb [postgresql]: ")?
            .to_ascii_lowercase();
        match answer.as_str() {
            "" => break "postgresql".to_string(),
            "postgresql" | "mysql" | "mariadb" => break answer,
            _ => io.say("Enter postgresql, mysql or mariadb."),
        }
    };
    let host = ask_with_default(io, "Host", "localhost")?;
    let default_port = if engine == "postgresql" { 5432 } else { 3306 };
    let port = loop {
        let answer = io.ask(&format!("Port [{default_port}]: "))?;
        if answer.is_empty() {
            break default_port;
        }
        match answer.parse::<u16>() {
            Ok(port) if port > 0 => break port,
            _ => io.say("Enter a port number (1-65535)."),
        }
    };
    let database = ask_required(io, "Database name: ", "The database name is empty.")?;
    io.say("  Use a database user that can only read what the AI needs. mcp-rs refuses SQL that writes, but the user's permissions are the real limit.");
    let username = ask_required(io, "User name: ", "The user name is empty.")?;
    let password = match entry {
        Some(_) => ask_database_password(io)?,
        None => {
            io.ask_hidden("Password (not shown while typing; leave empty if there is none): ")?
        }
    };
    let mut new_name = false;
    let keyring = if password.is_empty() {
        None
    } else {
        // パスワードを入れるときだけ、資格情報ストアが要る（PR #671のレビュー）。
        // 既にある項目を確かめるので、名前を聞く前に確かめる
        check_store(store)?;
        let entry = match entry {
            Some(entry) => {
                new_name = given_is_new;
                entry.to_string()
            }
            None => {
                let reserved: Vec<String> = reserved
                    .iter()
                    .map(|name| name.trim().to_string())
                    .collect();
                let suggested = unique_name(&format!("{database}@{host}"), &reserved);
                loop {
                    let answer = io.ask(&format!(
                        "Name for this password in the OS credential store [{suggested}]: "
                    ))?;
                    let answer = if answer.is_empty() {
                        suggested.clone()
                    } else {
                        answer
                    };
                    if reserved.contains(&answer) {
                        io.say(&format!(
                            "'{answer}' holds the credentials of a WordPress site. Choose another name."
                        ));
                        continue;
                    }
                    // 設定ファイルに無い項目（別の設定ファイルのWordPressの
                    // サイト等）も、確かめずに上書きしない（#692）
                    match database_entry(store, &answer)? {
                        None => {
                            new_name = true;
                            break answer;
                        }
                        Some(DatabaseEntry::Other) => io.say(&format!(
                            "'{answer}' already holds other credentials (for example a WordPress site's) in the OS credential store. Choose another name."
                        )),
                        Some(DatabaseEntry::Database {
                            host: stored_host,
                            port: stored_port,
                            username: stored_user,
                        }) => {
                            if confirm(
                                io,
                                &format!(
                                    "'{answer}' already holds the database credentials for {stored_user}@{stored_host}:{stored_port}. Replace them?"
                                ),
                                false,
                            )? {
                                break answer;
                            }
                        }
                    }
                }
            }
        };
        Some(entry)
    };

    let loopback = is_loopback_host(&host);
    let ssl_default = if loopback { "prefer" } else { "verify-full" };
    if !loopback {
        io.say("  The database is on another machine: verify-full encrypts the connection and checks the server's certificate and host name.");
    }
    let ssl_mode = loop {
        let answer = ask_with_default(io, "TLS (ssl_mode)", ssl_default)?;
        let check = crate::config::DatabaseSettings {
            engine: engine.clone(),
            database: database.clone(),
            username: username.clone(),
            ssl_mode: Some(answer.clone()),
            // `verify-ca`の確認（ssl_root_certが要る）は、次の質問の後で行う
            ssl_root_cert: Some("-".to_string()),
            ..Default::default()
        };
        match check.validate() {
            Ok(()) => break answer,
            Err(e) => io.say(&e),
        }
    };
    let mysql = crate::config::DatabaseSettings {
        engine: engine.clone(),
        ..Default::default()
    }
    .is_mysql();
    let ssl_root_cert = if mysql && ssl_mode == "verify-ca" {
        // MySQLの`verify-ca`は、CAファイルが無いと最後の確認で断る。
        // パスワードを入れた後で止まらないよう、ここで必須にする（#692）
        Some(ask_required(
            io,
            "CA certificate file (PEM) that signed the server certificate (required for verify-ca): ",
            "verify-ca needs the CA certificate file. Enter its path.",
        )?)
    } else if ssl_mode.starts_with("verify") {
        let answer = io.ask(
            "CA certificate file (PEM) for a private CA, such as Amazon RDS (leave empty for a public CA): ",
        )?;
        (!answer.is_empty()).then_some(answer)
    } else {
        None
    };

    let allow_write = confirm(
        io,
        "Also let the AI change data (INSERT, UPDATE, DELETE)?",
        false,
    )? && confirm(
        io,
        &format!("The AI will be able to change and delete data in '{database}'. Allow it?"),
        false,
    )?;

    let answers = DatabaseAnswers {
        engine,
        host,
        port,
        database,
        username,
        keyring,
        ssl_mode,
        ssl_root_cert,
        allow_write,
    };
    answers.settings().validate()?;
    // 資格情報は、すべての質問と確認が済んでから入れる（#774。途中で止めた
    // ときに、どの設定にも無い項目を残したり、既にある項目を上書きしたまま
    // にしたりしない）
    Ok(DatabaseQuestions {
        answers,
        password,
        new_name,
    })
}

/// 質問の間に変わった項目には、パスワードを入れない。別の種類の項目
/// （#774）や、新しい名前として選んだのに作られていた項目（#779。別の
/// ところで使い始めた項目を上書きしない）なら、エラー
fn check_database_entry(
    store: &dyn SecretStore,
    entry: &str,
    new_name: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    match database_entry(store, entry)? {
        Some(DatabaseEntry::Other) => Err(format!(
            "'{entry}' now holds other credentials (for example a WordPress site's) in the OS credential store. Run the command again and choose another name"
        )
        .into()),
        Some(DatabaseEntry::Database { .. }) if new_name => Err(format!(
            "'{entry}' was created in the OS credential store while the questions were asked. Run the command again and choose another name"
        )
        .into()),
        _ => Ok(()),
    }
}

/// `[database]`のパスワードを、`entry`の名前で資格情報ストアに入れる
fn store_database_password(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    answers: &DatabaseAnswers,
    entry: &str,
    password: Zeroizing<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    store_database_credentials(
        store,
        entry,
        &DatabaseKeyringCredentials {
            host: answers.host.clone(),
            port: answers.port,
            username: answers.username.clone(),
            password,
        },
    )?;
    io.say(&format!(
        "Stored the password as '{entry}' in the OS credential store."
    ));
    Ok(())
}

/// `[既定]`付きで聞く。空の答えは`default`
pub(crate) fn ask_with_default(
    io: &mut dyn Prompt,
    question: &str,
    default: &str,
) -> io::Result<String> {
    let answer = io.ask(&format!("{question} [{default}]: "))?;
    Ok(if answer.is_empty() {
        default.to_string()
    } else {
        answer
    })
}

/// 空でない答えを聞く
pub(crate) fn ask_required(io: &mut dyn Prompt, question: &str, empty: &str) -> io::Result<String> {
    loop {
        let answer = io.ask(question)?;
        if !answer.is_empty() {
            return Ok(answer);
        }
        io.say(empty);
    }
}

/// 空でないパスワードを、画面に出さずに聞く（#628）
pub(crate) fn ask_database_password(io: &mut dyn Prompt) -> io::Result<Zeroizing<String>> {
    loop {
        let password = io.ask_hidden("Password (not shown while typing): ")?;
        if !password.is_empty() {
            return Ok(password);
        }
        io.say("The password is empty.");
    }
}

/// クライアントに登録する、mcp-rsの実行ファイルのパス（#578）。Homebrewで
/// 入れたmcp-rsは、版ごとのフォルダ（`<prefix>/Cellar/mcp-rs/<版>/bin/mcp-rs`）
/// にあり、更新すると古い版のフォルダは消える。そのパスを登録すると、
/// 更新の後にクライアントが起動できなくなるので、版によらない
/// `<prefix>/opt/mcp-rs/bin/mcp-rs`があれば、そちらにする。`exists`は、
/// パスがあるかを確かめる関数（テストで差し替える）
fn stable_exe_path(exe: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let components: Vec<_> = exe.components().collect();
    if let Some(cellar) = components
        .iter()
        .position(|component| component.as_os_str() == "Cellar")
    {
        // Cellar/<formula>/<版>/<残り>
        if components.len() > cellar + 3 {
            let prefix: PathBuf = components[..cellar].iter().collect();
            let rest: PathBuf = components[cellar + 3..].iter().collect();
            let opt = prefix
                .join("opt")
                .join(components[cellar + 1].as_os_str())
                .join(rest);
            if exists(&opt) {
                return opt;
            }
        }
    }
    exe.to_path_buf()
}

/// wingetのリンク（`…\WinGet\Links\mcp-rs.exe`）から起動したときは、リンクの
/// 先（`…\WinGet\Packages\NTakatsu.McpRs_<ソース>\mcp-rs.exe`）を登録する
/// （#634）。先のパスは、更新しても変わらない（リリースのwinget用のzipに、
/// 版の名前のフォルダを入れないため）。リンクは、利用者の権限によって
/// 作られず、更新のときに無くなることもある。`read_link`は、リンクの先を
/// 読む関数（テストで差し替える）
fn winget_exe_path(exe: &Path, read_link: impl Fn(&Path) -> Option<PathBuf>) -> PathBuf {
    use crate::update_check::InstallMethod;
    if InstallMethod::detect(exe) != InstallMethod::Winget {
        return exe.to_path_buf();
    }
    read_link(exe)
        .filter(|target| target.is_absolute())
        .unwrap_or_else(|| exe.to_path_buf())
}

/// `mcp-rs init`で聞いた、`[database]`の値（#590）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DatabaseAnswers {
    engine: String,
    host: String,
    port: u16,
    database: String,
    username: String,
    /// パスワードを入れた、資格情報ストアの項目の名前。パスワードが無ければ`None`
    keyring: Option<String>,
    ssl_mode: String,
    ssl_root_cert: Option<String>,
    allow_write: bool,
}

impl DatabaseAnswers {
    /// 確かめるための`DatabaseSettings`
    fn settings(&self) -> crate::config::DatabaseSettings {
        crate::config::DatabaseSettings {
            engine: self.engine.clone(),
            host: Some(self.host.clone()),
            port: Some(self.port),
            database: self.database.clone(),
            username: self.username.clone(),
            keyring: self.keyring.clone(),
            ssl_mode: Some(self.ssl_mode.clone()),
            ssl_root_cert: self.ssl_root_cert.clone(),
            allow_write: self.allow_write.then_some(true),
            ..Default::default()
        }
    }
}

/// 設定ファイルに書き足す`[database]`の節。値はTOMLとして書く（引用符等を
/// エスケープする）。パスワードは書かず、`keyring`で資格情報ストアを指す
pub(crate) fn database_toml(answers: &DatabaseAnswers) -> Result<String, toml::ser::Error> {
    let mut root = toml::Table::new();
    root.insert(
        "database".to_string(),
        toml::Value::try_from(answers.settings())?,
    );
    Ok(format!(
        "# Database (added by mcp-rs init). The password is in the OS credential store (keyring)\n{}",
        toml::to_string(&root)?
    ))
}

/// ループバック（同じマシン）のホストか。TLSの既定を決める
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    host.eq_ignore_ascii_case("localhost")
        || host.starts_with('/')
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `lock_config`が、ほかの実行のロックが外れるのを待つ長さ
const CONFIG_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 設定ファイルを確かめてから置き換え終わるまで、ほかのmcp-rsのコマンドを
/// 待たせるロック（PR #832のレビュー）。返したファイルを捨てると外れる。
/// `check_unchanged`の後、置き換えの前に、ほかの実行が書くと、その変更が
/// 消えるため。ロックは、設定ファイルの隣の`.<名前>.mcp-rs-lock`に掛ける
/// （設定ファイルは名前の付け替えで置き換わり、Windowsではロックしたファイルを
/// 別に開いて読めないため）。シンボリックリンクは、リンク先の隣に置く。
/// ロック用のファイルは消さない（消すと、待っていた実行と次の実行が別の
/// ファイルをロックする）
pub(crate) fn lock_config(path: &Path) -> io::Result<std::fs::File> {
    lock_config_within(path, CONFIG_LOCK_TIMEOUT)
}

/// `lock_config`。ほかの実行のロックを`timeout`まで待つ
fn lock_config_within(path: &Path, timeout: std::time::Duration) -> io::Result<std::fs::File> {
    let resolved = symlink_target(path)?;
    let path = resolved.as_deref().unwrap_or(path);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        create_private_dir_all(parent)?;
    }
    let lock_path = path.with_file_name(format!(".{name}.mcp-rs-lock"));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot open the lock file {}: {e}", lock_path.display()),
            )
        })?;
    // 止まった実行がロックを持ち続けても、待ち続けない（Ctrl+Cでの片付けを
    // 止めない。PR #832のレビュー）
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "another mcp-rs command is changing the config file (it holds {}). Try again when it has finished",
                        lock_path.display()
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("cannot lock {}: {e}", lock_path.display()),
                ));
            }
        }
    }
}

/// 質問の間に、ほかで設定ファイルが変わっていないかを確かめる（#779）。
/// `original`は、質問の前に読んだ中身。変わっていれば（読めなくなった
/// ときも）、`mcp-rs <command>`をやり直すように知らせるエラー
pub(crate) fn check_unchanged(path: &Path, original: &str, command: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(original) {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "the config file was changed while mcp-rs {command} was asking. Run mcp-rs {command} again"
    )))
}

/// 設定ファイルの最後に`section`を書き足す（#590）。前のファイルを控えに
/// 残し、そのパスを返す。置き換えは`write_config_file`と同じく、一時
/// ファイルを経て行い、Unixでは本人だけが読めるようにする
pub(crate) fn append_to_config_file(path: &Path, section: &str) -> io::Result<PathBuf> {
    let mut content = std::fs::read_to_string(path)?;
    let backup = make_backup(path, true)?;
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push('\n');
    content.push_str(section);
    write_atomically(path, &content, true)?;
    Ok(backup)
}

/// 設定ファイルの今の中身。無ければ`None`（#785）。質問の前と書く直前で
/// 比べ、質問の間の編集・作成を見つけるため
fn read_config_state(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// `before`（質問の前の`read_config_state`）から変わっていなければ、
/// `write_config_file`で書く（#785）。質問の間に編集・作成・削除されて
/// いれば、書かずにエラー（編集を黙って置き換えない）。呼ぶ側が
/// `lock_config`のロックを持つ（PR #832のレビュー）
fn write_config_file_if_unchanged(
    path: &Path,
    content: &str,
    before: &Option<Vec<u8>>,
) -> io::Result<Option<PathBuf>> {
    if read_config_state(path)? != *before {
        return Err(io::Error::other(
            "the config file was changed while mcp-rs init was asking, so it was not replaced. Run mcp-rs init again",
        ));
    }
    write_config_file(path, content)
}

/// `path`に`content`を書く。フォルダが無ければ作る。前のファイルがあれば、
/// 別の名前で残し、そのパスを返す。Unixでは、フォルダを本人だけ（700）、
/// ファイルと控えを本人だけが読める（600）ようにする（#599）。Windowsでは、
/// ファイルと控えを本人・SYSTEM・Administratorsだけが使えるACLで作る（#674）。後で
/// `[database]`のパスワード等を書き足すことがあるため
fn write_config_file(path: &Path, content: &str) -> io::Result<Option<PathBuf>> {
    if let Some(parent) = path.parent() {
        create_private_dir_all(parent)?;
    }
    let backup = if path.exists() {
        Some(make_backup(path, true)?)
    } else {
        None
    };
    write_atomically(path, content, true)?;
    Ok(backup)
}

/// フォルダを作る。Unixでは、新しく作るフォルダを本人だけ（700）にする
fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// Unixでは、ファイルを本人だけが読み書きできる（600）ようにする
pub(crate) fn make_private(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// 同じフォルダの別の名前に書いてから、名前を変えて置き換える（#599）。
/// 途中で止まっても、元のファイルが壊れない。`private`なら、本人だけが
/// 読めるようにする（Unixは600、Windowsは本人・SYSTEM・Administratorsだけの
/// ACL。#674）
pub(crate) fn write_atomically(path: &Path, content: &str, private: bool) -> io::Result<()> {
    // シンボリックリンク（dotfilesの管理等）は、リンク先に書く（#705）。
    // リンクのまま名前を付け替えると、リンクが普通のファイルに置き換わる
    let resolved = symlink_target(path)?;
    let path = resolved.as_deref().unwrap_or(path);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = path.with_file_name(format!(".{name}.mcp-rs-init-{}", std::process::id()));
    let result = (|| {
        // 本人だけが読めるファイルは、作るときから600にする（書いた後に
        // 変えると、その間に読まれ得る。PR #671のレビュー）。前の実行が
        // 残した一時ファイルは消してから、新しく作る
        // （Windowsでは、本人・SYSTEM・Administratorsだけが使えるACLで
        // 作る。#674）。名前を変えても、ACLはそのまま
        let _ = std::fs::remove_file(&temporary);
        let mut file = if private {
            crate::private_file::create_new_private(&temporary)?
        } else {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?
        };
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        if private {
            make_private(&temporary)?;
        }
        std::fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// `path`がシンボリックリンクなら、たどった先のパス（リンク先がまだ
/// 無ければ、そのパス）。シンボリックリンクでなければ`None`
fn symlink_target(path: &Path) -> io::Result<Option<PathBuf>> {
    /// たどるリンクの数の上限（循環したリンクで止まらないように）
    const MAX_LINKS: usize = 40;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {}
        _ => return Ok(None),
    }
    if let Ok(target) = std::fs::canonicalize(path) {
        return Ok(Some(target));
    }
    // リンク先がまだ無い。リンクを末尾までたどる（途中のリンクを普通の
    // ファイルに置き換えない。PR #707のレビュー）。相対パスは、そのリンクの
    // 場所から
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        let link = std::fs::read_link(&current)?;
        current = match current.parent() {
            Some(parent) if link.is_relative() => parent.join(link),
            _ => link,
        };
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {}
            _ => return Ok(Some(current)),
        }
    }
    Err(io::Error::other(format!(
        "{} has too many levels of symbolic links",
        path.display()
    )))
}

/// 2つのファイルのパスが同じか（Windowsでは、区切り文字をそろえ、大文字・
/// 小文字を区別しない）
fn same_file(a: &str, b: &str) -> bool {
    normalize_path(a, cfg!(windows)) == normalize_path(b, cfg!(windows))
}

/// パスを比べる形にする。Windowsでは、区切り文字（`\`）をそろえ、大文字・
/// 小文字を区別しない。ほかでは、`\`は名前の文字なので変えない（#710）
fn normalize_path(path: &str, windows: bool) -> String {
    let path = path.trim();
    if windows {
        path.replace('\\', "/").to_lowercase()
    } else {
        path.to_string()
    }
}

/// クライアントにある、mcp-rsの登録（#602）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registration {
    pub(crate) client: &'static str,
    pub(crate) name: String,
    pub(crate) exe: String,
    /// `--config`の値（無ければ`None`）
    pub(crate) config: Option<String>,
    /// 登録で渡している環境変数の名前（値は持たない）
    env: Vec<String>,
}

/// 前の設定ファイルをどうするか（#602）
enum PreviousChoice {
    /// 新しい設定ファイルに写す
    CarryOver(Box<toml::Table>),
    /// そのまま使う
    UseAsIs,
    /// 写さない（平文のパスワードがあったか）
    LeaveOut(bool),
    /// 置き換える前の設定ではない（2つ目のサイト等）。何もしない
    NotReplacing,
}

/// `mcpServers`のうち、mcp-rsを起動する登録
pub(crate) fn mcp_rs_registrations(
    client: &'static str,
    config: &serde_json::Value,
) -> Vec<Registration> {
    let Some(servers) = config
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    servers
        .iter()
        .filter_map(|(name, server)| {
            let exe = server.get("command").and_then(serde_json::Value::as_str)?;
            if !is_mcp_rs_command(exe) {
                return None;
            }
            let args: Vec<&str> = server
                .get("args")
                .and_then(serde_json::Value::as_array)
                .map(|args| args.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default();
            let env = server
                .get("env")
                .and_then(serde_json::Value::as_object)
                .map(|env| env.keys().cloned().collect())
                .unwrap_or_default();
            Some(Registration {
                client,
                name: name.clone(),
                exe: exe.to_string(),
                config: config_arg(&args),
                env,
            })
        })
        .collect()
}

/// Claude Desktop・Claude Code・Copilotにある、mcp-rsの登録（#602）。
/// 読めない設定ファイルは飛ばす。内容は表示しない
fn discover_registrations() -> Vec<Registration> {
    let mut found = Vec::new();
    for path in select_claude_desktop_configs(&claude_desktop_config_candidates()) {
        if let Ok(config) = read_json_file(&path) {
            found.extend(mcp_rs_registrations("Claude Desktop", &config));
        }
    }
    for (client, path) in [
        ("Claude Code", claude_code_config_file()),
        ("GitHub Copilot", copilot_config_file()),
    ] {
        if let Some(config) = path.and_then(|path| read_json_file(&path).ok()) {
            found.extend(mcp_rs_registrations(client, &config));
        }
    }
    found
}

/// `[handlers.wordpress]`の資格情報の項目（新しい設定には写さない）
const WORDPRESS_CREDENTIAL_KEYS: [&str; 4] =
    ["username", "password", "encrypted_credentials", "keyring"];

/// 前の設定にあって、`init`が書く設定（`config_toml`）に無いもの（#602）
fn extra_settings(old: &toml::Table) -> Vec<String> {
    let mut extras = Vec::new();
    // 使っていない古い書き方は、写さないので挙げない（#658）
    let mut current = old.clone();
    let _ = crate::config_migrate::upgrade_table(&mut current);
    for (key, value) in &current {
        match key.as_str() {
            crate::config_migrate::VERSION_KEY => {}
            "transport" => {
                if let Some(table) = value.as_table() {
                    let kind = table
                        .get("type")
                        .or_else(|| table.get("transport_type"))
                        .and_then(toml::Value::as_str);
                    if kind.is_some_and(|kind| kind != "stdio") {
                        extras.push(format!(
                            "[transport] type = \"{}\" (the new config file uses stdio, which MCP clients need)",
                            kind.unwrap_or_default()
                        ));
                    }
                    for (sub, _) in table
                        .iter()
                        .filter(|(sub, v)| v.is_table() && *sub != "stdio")
                    {
                        extras.push(format!("[transport.{sub}]"));
                    }
                }
            }
            "server" => {
                if let Some(table) = value.as_table() {
                    for (sub, value) in table {
                        if sub == "log_level" && value.as_str() == Some("warn") {
                            continue;
                        }
                        extras.push(format!("[server] {sub}"));
                    }
                }
            }
            "handlers" => {
                if let Some(table) = value.as_table() {
                    for (handler, value) in table {
                        if handler != "wordpress" {
                            extras.push(format!("[handlers.{handler}]"));
                            continue;
                        }
                        let Some(wordpress) = value.as_table() else {
                            continue;
                        };
                        for (sub, value) in wordpress {
                            match sub.as_str() {
                                // `init`がサイトを足すときに書く
                                "enabled" | "url" | "default_site" => {}
                                key if WORDPRESS_CREDENTIAL_KEYS.contains(&key) => {}
                                // サイトごとの設定（`post_types`等。#684）
                                "sites" => {
                                    for (name, site) in value.as_table().into_iter().flatten() {
                                        for (key, _) in site.as_table().into_iter().flatten() {
                                            if !["enabled", "url"].contains(&key.as_str())
                                                && !WORDPRESS_CREDENTIAL_KEYS
                                                    .contains(&key.as_str())
                                            {
                                                extras.push(format!(
                                                    "[handlers.wordpress.sites.{name}] {key}"
                                                ));
                                            }
                                        }
                                    }
                                }
                                _ => extras.push(format!("[handlers.wordpress] {sub}")),
                            }
                        }
                    }
                }
            }
            "plugins" => {
                let names: Vec<&str> = value
                    .as_array()
                    .map(|plugins| {
                        plugins
                            .iter()
                            .filter_map(|p| p.get("name").and_then(toml::Value::as_str))
                            .collect()
                    })
                    .unwrap_or_default();
                extras.push(format!("[[plugins]] {}", names.join(", ")));
            }
            other => extras.push(format!("[{other}]")),
        }
    }
    extras
}

/// 前の設定を写した、新しい設定ファイル（#602）。`[handlers.wordpress]`は、
/// 資格情報を外して`url`・`keyring`にし、`[transport]`はSTDIOにする
/// （MCPのクライアントはSTDIOで起動する）。前のファイルのコメントは写らない。
/// `wordpress`が無ければ（データベースだけ、#645）、`[handlers.wordpress]`を
/// 写さない
fn carry_over_toml(
    old: &toml::Table,
    wordpress: Option<(&str, &str)>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut table = old.clone();
    // 今の版の形で書く（#658）
    crate::config_migrate::upgrade_table(&mut table)?;
    let transport = table
        .entry("transport")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let Some(transport) = transport.as_table_mut() {
        transport.insert("type".to_string(), toml::Value::String("stdio".to_string()));
    }
    let Some((url, entry)) = wordpress else {
        // `[handlers]`は残す（`--config`で読むときに要る）
        match table
            .get_mut("handlers")
            .and_then(toml::Value::as_table_mut)
        {
            Some(handlers) => {
                handlers.remove("wordpress");
            }
            None => {
                table.insert(
                    "handlers".to_string(),
                    toml::Value::Table(toml::Table::new()),
                );
            }
        }
        let body = toml::to_string(&table)?;
        return Ok(format!(
            "# mcp-rs config file, written by `mcp-rs init` (mcp-rs {}) from a previous\n# config file, without WordPress.\n# Check it with: mcp-rs check --config <this file>\n\n{body}",
            env!("CARGO_PKG_VERSION")
        ));
    };
    let handlers = table
        .entry("handlers")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let Some(handlers) = handlers.as_table_mut() {
        let wordpress = handlers
            .entry("wordpress")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let Some(wordpress) = wordpress.as_table_mut() {
            for key in WORDPRESS_CREDENTIAL_KEYS {
                wordpress.remove(key);
            }
            // 別のサイトに替えるときは、前のサイトの`debug_log`を残さない
            if !wordpress
                .get("url")
                .and_then(toml::Value::as_str)
                .is_some_and(|old| crate::handlers::wordpress_sites::same_site(old, url))
            {
                wordpress.remove("debug_log");
            }
            wordpress.insert("enabled".to_string(), toml::Value::Boolean(true));
            wordpress.insert("url".to_string(), toml::Value::String(url.to_string()));
            wordpress.insert(
                "keyring".to_string(),
                toml::Value::String(entry.to_string()),
            );
        }
    }
    let body = toml::to_string(&table)?;
    Ok(format!(
        "# mcp-rs config file, written by `mcp-rs init` (mcp-rs {}) from a previous\n# config file. The WordPress username and Application Password are kept in\n# the OS credential store (mcp-rs wordpress-keyring show {entry}).\n# Check it with: mcp-rs check --config <this file>\n\n{body}",
        env!("CARGO_PKG_VERSION")
    ))
}

/// 平文のパスワード・APIキーを含む設定か（`${VAR}`は平文ではない、#599）
fn has_plaintext_secret(table: &toml::Table) -> bool {
    let plain = |value: Option<&toml::Value>| {
        value
            .and_then(toml::Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && !s.contains("${"))
    };
    let get = |path: &[&str]| -> Option<&toml::Value> {
        let mut value = table.get(path[0])?;
        for key in &path[1..] {
            value = value.get(key)?;
        }
        Some(value)
    };
    let api_key = get(&["transport", "http", "api_keys"])
        .and_then(toml::Value::as_array)
        .is_some_and(|keys| keys.iter().any(|k| plain(k.get("key"))));
    // 各サイトの`password`も（#657、PR #671のレビュー）
    let site_password = get(&["handlers", "wordpress", "sites"])
        .and_then(toml::Value::as_table)
        .is_some_and(|sites| sites.values().any(|site| plain(site.get("password"))));
    plain(get(&["handlers", "wordpress", "password"]))
        || plain(get(&["database", "password"]))
        || site_password
        || api_key
}

/// `path`の控えのパス（`<name>.bak-<日時>`）
pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}.bak-{stamp}"))
}

/// `path`の控えを作り、そのパスを返す。同じ秒の控えがあれば、`-2`・`-3`…を
/// 付けた名前にし、前の控えを上書きしない（PR #671のレビュー）。`private`
/// なら、作るときから本人だけが読めるようにする（Windowsも。#674）
pub(crate) fn make_backup(path: &Path, private: bool) -> io::Result<PathBuf> {
    let base = backup_path(path);
    let mut source = std::fs::File::open(path)?;
    for n in 1.. {
        let candidate = if n == 1 {
            base.clone()
        } else {
            PathBuf::from(format!("{}-{n}", base.display()))
        };
        let opened = if private {
            crate::private_file::create_new_private(&candidate)
        } else {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
        };
        match opened {
            Ok(mut backup) => {
                io::copy(&mut source, &mut backup)?;
                drop(backup);
                if private {
                    make_private(&candidate)?;
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("the loop returns")
}

/// Claude Desktopの設定ファイルの名前
const CLAUDE_DESKTOP_CONFIG: &str = "claude_desktop_config.json";

/// Claude Desktopの設定ファイルがあり得る場所（先にあるものを優先する）。
/// Claude Desktopが無いOS（Linux）は空。
///
/// Windowsは`%APPDATA%\Claude`。Microsoft Store版（MSIX）は、
/// `%LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude`を読む
/// ことがあるという報告がある（PR #583のレビュー）ので、そちらも見る
pub(crate) fn claude_desktop_config_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            candidates.push(
                PathBuf::from(appdata)
                    .join("Claude")
                    .join(CLAUDE_DESKTOP_CONFIG),
            );
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let packages = PathBuf::from(local).join("Packages");
            if let Ok(entries) = std::fs::read_dir(&packages) {
                let mut packaged: Vec<PathBuf> = entries
                    .flatten()
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with("Claude_"))
                    .map(|entry| {
                        entry
                            .path()
                            .join("LocalCache")
                            .join("Roaming")
                            .join("Claude")
                            .join(CLAUDE_DESKTOP_CONFIG)
                    })
                    .collect();
                packaged.sort();
                candidates.extend(packaged);
            }
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Claude")
                    .join(CLAUDE_DESKTOP_CONFIG),
            );
        }
    }
    candidates
}

/// 書く設定ファイルを選ぶ。あるファイルはすべて（どちらをClaude Desktopが
/// 読むか分からないので、両方に足す）。1つも無ければ、`Claude`のフォルダが
/// ある最初の場所（Claude Desktopを入れたが、設定をまだ保存していない）
pub(crate) fn select_claude_desktop_configs(candidates: &[PathBuf]) -> Vec<PathBuf> {
    let existing: Vec<PathBuf> = candidates.iter().filter(|p| p.is_file()).cloned().collect();
    if !existing.is_empty() {
        return existing;
    }
    candidates
        .iter()
        .find(|p| p.parent().is_some_and(Path::is_dir))
        .cloned()
        .into_iter()
        .collect()
}

/// Claude Desktopに足す1件
fn claude_desktop_entry(launch: &Launch) -> serde_json::Value {
    serde_json::json!({
        "command": launch.exe,
        "args": launch.args(),
    })
}

/// 手で足すときに表示する形
fn claude_desktop_entry_text(launch: &Launch) -> String {
    let entry = serde_json::json!({ SERVER_NAME: claude_desktop_entry(launch) });
    serde_json::to_string_pretty(&entry).unwrap_or_default()
}

/// Claude Desktopの設定ファイルを読む。無ければ空。内容は表示しない
/// （ほかのMCPサーバーの環境変数に、秘密が入っていることがある）
fn read_claude_desktop_config(
    path: &Path,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    read_json_file(path).map_err(|e| {
        format!(
            "{e}. Fix it in Claude Desktop (Settings > Developer > Edit Config), then run mcp-rs init again"
        )
        .into()
    })
}

/// JSONのファイルを読む。無ければ空のオブジェクト。エラーの文に内容は入れない
pub(crate) fn read_json_file(path: &Path) -> Result<serde_json::Value, String> {
    if !path.exists() {
        return Ok(serde_json::json!({}));
    }
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let content = content.trim_start_matches('\u{feff}');
    if content.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let value: serde_json::Value = serde_json::from_str(content).map_err(|e| {
        format!(
            "cannot read {} as JSON (line {}, column {})",
            path.display(),
            e.line(),
            e.column()
        )
    })?;
    if !value.is_object() {
        return Err(format!("{} is not a JSON object", path.display()));
    }
    Ok(value)
}

/// Claude Desktopの設定に、もう`mcp-rs`の登録があるか
fn claude_desktop_has_entry(config: &serde_json::Value) -> bool {
    config
        .get("mcpServers")
        .and_then(|servers| servers.get(SERVER_NAME))
        .is_some()
}

/// Claude Desktopの設定ファイルの`mcpServers`から、`names`の登録を消す
/// （`mcp-rs uninstall`、#636）。ほかの項目と順番は変えない。前のファイルは
/// 別の名前で残し、そのパスを返す
pub(crate) fn remove_from_claude_desktop(
    path: &Path,
    names: &[String],
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let mut config = read_json_file(path)?;
    let servers = config
        .get_mut("mcpServers")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("the Claude Desktop config file has no \"mcpServers\" object")?;
    for name in names {
        servers.shift_remove(name);
    }
    let content = serde_json::to_string_pretty(&config)? + "\n";
    let backup = make_backup(path, true)?;
    // ほかのサーバーの`env`（トークン等）が入っていることがあるので、控えと
    // 同じく本人だけが読めるように書く（#692）
    write_atomically(path, &content, true)?;
    Ok(backup)
}

/// Claude Desktopの設定ファイルの`mcpServers`に、mcp-rsを足す。ほかの項目と
/// 順番は変えない。`remove`の名前の登録（別の名前のmcp-rs）は消す。前の
/// ファイルは別の名前で残し、そのパスを返す。`replace`が無いのに、もう
/// 登録があればエラー
fn add_to_claude_desktop(
    path: &Path,
    launch: &Launch,
    replace: bool,
    remove: &[String],
) -> Result<Option<PathBuf>, Box<dyn std::error::Error>> {
    let mut config = read_claude_desktop_config(path)?;
    let root = config
        .as_object_mut()
        .ok_or("the Claude Desktop config file is not a JSON object")?;
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or("\"mcpServers\" in the Claude Desktop config file is not a JSON object")?;
    if servers.contains_key(SERVER_NAME) && !replace {
        return Err(format!("Claude Desktop already has a server named \"{SERVER_NAME}\"").into());
    }
    servers.insert(SERVER_NAME.to_string(), claude_desktop_entry(launch));
    for name in remove {
        // `remove`は、preserve_orderでは順番を変える（最後の項目と入れ替える）
        servers.shift_remove(name);
    }
    let content = serde_json::to_string_pretty(&config)? + "\n";
    let backup = if path.exists() {
        Some(make_backup(path, true)?)
    } else {
        None
    };
    // Claude Desktopが同時に書いても、途中で止まっても、壊れたファイルを
    // 残さない（#599）。ほかのサーバーの`env`（トークン等）が入っている
    // ことがあるので、控えと同じく本人だけが読めるように書く（#692）
    write_atomically(path, &content, true)?;
    Ok(backup)
}

/// `PATH`から、コマンドのファイルを探す。Windowsでは`.exe`・`.cmd`・`.bat`も
/// 探す（npmで入れた`claude.cmd`等。`Command::new`は`.exe`しか補わない）
pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: &[&str] = if cfg!(windows) {
        &["exe", "cmd", "bat"]
    } else {
        &[""]
    };
    find_program_in(name, std::env::split_paths(&path), extensions)
}

pub(crate) fn find_program_in(
    name: &str,
    dirs: impl Iterator<Item = PathBuf>,
    extensions: &[&str],
) -> Option<PathBuf> {
    // `PATH`の相対パス（空の項目は今のフォルダ）は見ない（#599）。開いた
    // フォルダの`claude`等を動かさないため
    for dir in dirs.filter(|dir| dir.is_absolute()) {
        for extension in extensions {
            let candidate = if extension.is_empty() {
                dir.join(name)
            } else {
                dir.join(format!("{name}.{extension}"))
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::keyring_store::MemoryStore;
    use std::collections::VecDeque;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn launch() -> Launch {
        Launch {
            exe: "C:/Users/me/.mcp-rs/bin/mcp-rs.exe".to_string(),
            config: "C:/Users/me/.config/mcp-rs/config.toml".to_string(),
        }
    }

    /// 決めた答えを順に返し、表示を覚える
    #[derive(Default)]
    struct Script {
        answers: VecDeque<String>,
        shown: Vec<String>,
    }

    impl Script {
        fn new(answers: &[&str]) -> Self {
            Self {
                answers: answers.iter().map(|s| s.to_string()).collect(),
                shown: Vec::new(),
            }
        }
    }

    impl Prompt for Script {
        fn ask(&mut self, question: &str) -> io::Result<String> {
            self.shown.push(question.to_string());
            self.answers
                .pop_front()
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no more answers"))
        }
        fn ask_hidden(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
            self.ask(question).map(Zeroizing::new)
        }
        fn say(&mut self, text: &str) {
            self.shown.push(text.to_string());
        }
    }

    fn setup<'a>(io: &'a mut dyn Prompt, store: &'a dyn SecretStore) -> Setup<'a> {
        Setup {
            io,
            store,
            config_path: PathBuf::from("unused.toml"),
            explicit_config: false,
            kept_config: None,
            previous: Vec::new(),
            superseded: Vec::new(),
            suggested_url: None,
            new_entries: Vec::new(),
            secret_backups: Vec::new(),
            replaced_entries: ReplacedEntries::default(),
            unwritten_entries: UnwrittenEntries::default(),
        }
    }

    /// `urls`のサイトを使う新しい設定ファイルを`dir`に書き、`config_path`に
    /// する（#774。足したサイトは、今の設定ファイルだけで決める）
    fn write_new_sites(setup: &mut Setup, dir: &Path, urls: &[&str]) {
        let mut text = String::from("[handlers.wordpress]\nenabled = true\n");
        for (i, url) in urls.iter().enumerate() {
            text.push_str(&format!(
                "\n[handlers.wordpress.sites.s{i}]\nurl = \"{url}\"\nkeyring = \"s{i}\"\n"
            ));
        }
        let path = dir.join("new-sites.toml");
        std::fs::write(&path, text).unwrap();
        setup.config_path = path;
    }

    /// 手で登録していた設定（#602の実機の例）
    const PREVIOUS_CONFIG: &str = r#"
[server]
bind_addr = "127.0.0.1:8080"
log_level = "info"

[transport]
type = "stdio"

[transport.http]
port = 8080

[handlers.wordpress]
url = "https://example.com"
username = "editor"
password = "plain secret"
enabled = true
timeout_seconds = 30
upload_allowed_dirs = ["C:/Users/me/Pictures/mcp-upload"]

[handlers.wordpress.rate_limit]
requests_per_second = 10
burst_size = 20
enabled = true

[[plugins]]
name = "fs"
command = "node"
args = ["server.js", "C:/data"]

[audit]
file_path = "C:/Users/me/.mcp-rs/logs/audit.log"
"#;

    #[test]
    fn test_extra_settings_lists_what_a_new_file_would_lose() {
        let old: toml::Table = PREVIOUS_CONFIG.parse().unwrap();
        let extras = extra_settings(&old);
        for expected in [
            "[server] log_level",
            "[transport.http]",
            "[handlers.wordpress] timeout_seconds",
            "[handlers.wordpress] upload_allowed_dirs",
            "[handlers.wordpress] rate_limit",
            "[[plugins]] fs",
            "[audit]",
        ] {
            assert!(
                extras.iter().any(|e| e == expected),
                "{expected}: {extras:?}"
            );
        }
        // 使っていない古い設定は、写さないので挙げない（#658）
        assert!(
            !extras.iter().any(|e| e.contains("bind_addr")),
            "{extras:?}"
        );
        // 資格情報・url・enabledは、新しい設定にもある（資格情報は資格情報ストアへ）
        assert!(!extras
            .iter()
            .any(|e| e.contains("password") || e.contains("username")));
        assert!(!extras
            .iter()
            .any(|e| e.ends_with(" url") || e.ends_with(" enabled")));
        // 新しい設定と同じものだけなら、何も無い
        let fresh: toml::Table = config_toml(Some(("https://example.com", "example.com")))
            .parse()
            .unwrap();
        assert!(
            extra_settings(&fresh).is_empty(),
            "{:?}",
            extra_settings(&fresh)
        );
    }

    /// 写した設定は、起動と同じ形で読め、資格情報を含まない（#602）
    #[test]
    fn test_carry_over_toml_keeps_settings_without_credentials() {
        let old: toml::Table = PREVIOUS_CONFIG.parse().unwrap();
        let text = carry_over_toml(&old, Some(("https://example.com", "example.com"))).unwrap();
        assert!(!text.contains("plain secret"), "{text}");
        assert!(!text.contains("editor"), "{text}");
        let config: crate::config::McpConfig = toml::from_str(&text).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.url, "https://example.com");
        assert_eq!(wordpress.keyring.as_deref(), Some("example.com"));
        assert_eq!(wordpress.enabled, Some(true));
        assert_eq!(config.plugins.len(), 1);
        assert_eq!(config.plugins[0].name, "fs");
        assert_eq!(config.transport.transport_type.as_deref(), Some("stdio"));
        let table: toml::Table = text.parse().unwrap();
        // 今の版の形で書く（#658）
        assert_eq!(
            table["config_version"].as_integer(),
            Some(crate::config_migrate::CURRENT_VERSION)
        );
        assert!(!text.contains("bind_addr"), "{text}");
        assert!(extra_settings(&table)
            .iter()
            .any(|e| e == "[handlers.wordpress] upload_allowed_dirs"));
        assert!(!has_plaintext_secret(&table));
    }

    #[test]
    fn test_has_plaintext_secret() {
        let secret = |text: &str| has_plaintext_secret(&text.parse::<toml::Table>().unwrap());
        assert!(secret(PREVIOUS_CONFIG));
        assert!(!secret(
            "[handlers.wordpress]\npassword = \"${WORDPRESS_PASSWORD}\""
        ));
        assert!(!secret("[handlers.wordpress]\nkeyring = \"example.com\""));
        assert!(secret("[database]\npassword = \"db secret\""));
        assert!(secret(
            "[transport.http]\n[[transport.http.api_keys]]\nkey = \"k\""
        ));
        assert!(!secret(
            "[transport.http]\n[[transport.http.api_keys]]\nkey = \"${KEY}\""
        ));
    }

    #[test]
    fn test_mcp_rs_registrations() {
        let config = serde_json::json!({ "mcpServers": {
            "mcp-rs-wordpress": {
                "command": "C:/Program Files/MCP-rs/mcp-rs.exe",
                "args": ["--config", "C:/old/mcp-config.toml"],
                "env": { "WORDPRESS_PASSWORD": "secret" }
            },
            "mcp-rs": { "command": "C:/Users/me/.mcp-rs/bin/mcp-rs.exe" },
            "other": { "command": "npx" }
        }});
        assert_eq!(
            mcp_rs_registrations("Claude Desktop", &config),
            vec![
                Registration {
                    client: "Claude Desktop",
                    name: "mcp-rs-wordpress".to_string(),
                    exe: "C:/Program Files/MCP-rs/mcp-rs.exe".to_string(),
                    config: Some("C:/old/mcp-config.toml".to_string()),
                    // 名前だけ（値は持たない）
                    env: vec!["WORDPRESS_PASSWORD".to_string()],
                },
                Registration {
                    client: "Claude Desktop",
                    name: "mcp-rs".to_string(),
                    exe: "C:/Users/me/.mcp-rs/bin/mcp-rs.exe".to_string(),
                    config: None,
                    env: Vec::new(),
                },
            ]
        );
    }

    /// 前の設定ファイルを見つけ、写すかを聞く。写すと、新しい設定に入り、
    /// その設定ファイルを使う登録は、重複として既定で消す（#602）
    #[test]
    fn test_previous_config_is_carried_over() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("mcp-config.toml");
        std::fs::write(&old_path, PREVIOUS_CONFIG).unwrap();
        let old = old_path.display().to_string();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", "", ""]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = dir.path().join("new").join("config.toml");
        setup.previous = vec![Registration {
            client: "Claude Desktop",
            name: "mcp-rs-wordpress".to_string(),
            exe: "C:/Program Files/MCP-rs/mcp-rs.exe".to_string(),
            config: Some(old.clone()),
            env: Vec::new(),
        }];
        let (path, used_by) = setup.previous_config().unwrap();
        assert_eq!(path, old);
        assert_eq!(used_by, ["Claude Desktop \"mcp-rs-wordpress\""]);
        // Enterだけで、写す（1）
        let choice = setup.choose_previous(&path, &used_by).unwrap();
        assert!(matches!(choice, PreviousChoice::CarryOver(_)));
        assert_eq!(setup.suggested_url.as_deref(), Some("https://example.com"));
        setup.superseded.push(path);
        // 前の設定ファイルを使う登録は、既定で消す
        let launch = Launch {
            exe: "mcp-rs".to_string(),
            config: setup.config_path.display().to_string(),
        };
        let others = vec![OtherServer {
            name: "mcp-rs-wordpress".to_string(),
            config: Some(old),
            env_config: None,
        }];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch)
            .unwrap();
        assert_eq!(remove, ["mcp-rs-wordpress"]);
        assert!(io.shown.iter().any(|s| s.contains("[[plugins]] fs")));
    }

    /// 移行が済んでいる（これから書く設定ファイルを使う登録がある）ときは、
    /// 別の設定ファイルの登録を、移行する前の設定として扱わない（PR #606の
    /// レビュー。2つ目のサイトの登録が消えた）
    #[test]
    fn test_previous_config_is_ignored_after_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let second = dir.path().join("second-blog.toml");
        std::fs::write(&second, PREVIOUS_CONFIG).unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = dir.path().join("config.toml");
        let registration = |name: &str, config: &Path| Registration {
            client: "Claude Desktop",
            name: name.to_string(),
            exe: "mcp-rs".to_string(),
            config: Some(config.display().to_string()),
            env: Vec::new(),
        };
        setup.previous = vec![
            registration("mcp-rs", &setup.config_path.clone()),
            registration("second-blog", &second),
        ];
        assert_eq!(setup.previous_config(), None);
        // 移行が済んでいなければ、見つける
        setup.previous.remove(0);
        assert!(setup.previous_config().is_some());
    }

    /// 置き換える前の設定かを先に聞き、nなら何もしない（PR #606のレビュー）
    #[test]
    fn test_previous_config_can_be_kept_as_another_setup() {
        let dir = tempfile::tempdir().unwrap();
        let second = dir.path().join("second-blog.toml");
        std::fs::write(&second, PREVIOUS_CONFIG).unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["n"]);
        let mut setup = setup(&mut io, &store);
        let choice = setup
            .choose_previous(&second.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::NotReplacing));
        // 2つ目のサイトのURLを、新しい設定の既定にしない
        assert_eq!(setup.suggested_url, None);
        assert!(setup.superseded.is_empty());
        // 同じ名前の登録がそれを使っていれば、既定では置き換えない
        // （PR #688のレビュー）
        setup.config_path = dir.path().join("new.toml");
        let existing = OtherServer {
            name: SERVER_NAME.to_string(),
            config: Some(second.display().to_string()),
            env_config: None,
        };
        let (question, default) = setup.replace_question("Claude Desktop", Some(&existing));
        assert!(!default, "{question}");
        assert!(
            question.contains("which would be lost: the site "),
            "{question}"
        );
    }

    /// 複数のWordPressのサイトを使う設定は、聞かずにそのまま使う（#640）
    #[test]
    fn test_previous_config_with_sites_is_used_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("sites.toml");
        std::fs::write(
            &old_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n\
             [handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[]);
        let mut setup = setup(&mut io, &store);
        let choice = setup
            .choose_previous(&old_path.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::UseAsIs));
        assert!(io.shown.join("\n").contains("more than one WordPress site"));
    }

    /// 2を選ぶと、前の設定ファイルをそのまま使う
    #[test]
    fn test_previous_config_can_be_used_as_is() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("mcp-config.toml");
        std::fs::write(&old_path, PREVIOUS_CONFIG).unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", "4", "2"]);
        let mut setup = setup(&mut io, &store);
        let choice = setup
            .choose_previous(&old_path.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::UseAsIs));
        assert!(io.shown.iter().any(|s| s == "Answer 1, 2 or 3."));
    }

    /// 平文のパスワードを含む控えは、消すかを聞く（#599）
    #[test]
    fn test_secret_backup_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, PREVIOUS_CONFIG).unwrap();
        let backup = write_config_file(&path, "[server]\n").unwrap().unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut s = setup(&mut io, &store);
        // 覚えるだけで、まだ聞かない（#705）
        s.remember_secret_backup(&backup);
        assert!(backup.exists());
        s.offer_to_delete_secret_backups(true).unwrap();
        assert!(!backup.exists());
        // どのクライアントにも登録しなかったときは、聞かずに残す（PR #707の
        // レビュー）
        let backup = write_config_file(&path, "[server]\n").unwrap().unwrap();
        std::fs::write(&backup, PREVIOUS_CONFIG).unwrap();
        let mut io = Script::new(&[]);
        let mut s = setup(&mut io, &store);
        s.remember_secret_backup(&backup);
        s.offer_to_delete_secret_backups(false).unwrap();
        assert!(backup.exists());
        assert!(io.shown.iter().any(|line| line.contains("so it was kept")));
        // 平文のパスワードが無い控えは、聞かずに残す
        let backup = write_config_file(&path, "[server]\nlog_level = \"warn\"\n")
            .unwrap()
            .unwrap();
        let mut io = Script::new(&[]);
        let mut s = setup(&mut io, &store);
        s.remember_secret_backup(&backup);
        s.offer_to_delete_secret_backups(true).unwrap();
        assert!(backup.exists());
    }

    /// シンボリックリンクの設定ファイルは、リンクのまま、リンク先に書く（#705）
    #[cfg(unix)]
    #[test]
    fn test_write_atomically_keeps_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dotfiles").join("config.toml");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, "old").unwrap();
        let link = dir.path().join("config.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_atomically(&link, "new", true).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        // リンク先がまだ無いとき（相対パスのリンク）も、リンク先に作る
        let missing = dir.path().join("missing.toml");
        std::os::unix::fs::symlink("dotfiles/missing.toml", &missing).unwrap();
        write_atomically(&missing, "created", true).unwrap();
        assert!(std::fs::symlink_metadata(&missing)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dotfiles").join("missing.toml")).unwrap(),
            "created"
        );
        // 連鎖したリンク（a → b → c、cがまだ無い）は、末尾のcに作り、aとbは
        // リンクのまま（PR #707のレビュー）
        let a = dir.path().join("a.toml");
        let b = dir.path().join("dotfiles").join("b.toml");
        std::os::unix::fs::symlink("dotfiles/b.toml", &a).unwrap();
        std::os::unix::fs::symlink("c.toml", &b).unwrap();
        write_atomically(&a, "chained", true).unwrap();
        for link in [&a, &b] {
            assert!(std::fs::symlink_metadata(link)
                .unwrap()
                .file_type()
                .is_symlink());
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dotfiles").join("c.toml")).unwrap(),
            "chained"
        );
        // 循環したリンクは、エラーにする
        let loop_a = dir.path().join("loop-a.toml");
        let loop_b = dir.path().join("loop-b.toml");
        std::os::unix::fs::symlink("loop-b.toml", &loop_a).unwrap();
        std::os::unix::fs::symlink("loop-a.toml", &loop_b).unwrap();
        assert!(write_atomically(&loop_a, "x", true).is_err());
    }

    /// Unixでは、書いた設定ファイル・控え・フォルダを本人だけにする（#599）
    #[cfg(unix)]
    #[test]
    fn test_config_file_is_private_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("config.toml");
        write_config_file(&path, "a").unwrap();
        let backup = write_config_file(&path, "b").unwrap().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&backup), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }

    /// Windowsでは、設定ファイルと控えを、本人・SYSTEM・Administratorsだけが
    /// 使えるACLで作る（#674）
    #[cfg(windows)]
    #[test]
    fn test_config_file_is_private_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("config.toml");
        write_config_file(&path, "a").unwrap();
        let backup = write_config_file(&path, "b").unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "a");
        crate::private_file::assert_private_on_windows(&path);
        crate::private_file::assert_private_on_windows(&backup);
    }

    /// 設定ファイルのロックは、外れるまでほかのロックを待たせる。リンクと
    /// リンク先は同じロック（PR #832のレビュー）
    #[test]
    fn test_lock_config_excludes_other_locks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("config.toml");
        let lock = lock_config(&path).unwrap();
        let lock_path = dir.path().join("new").join(".config.toml.mcp-rs-lock");
        let other = std::fs::OpenOptions::new()
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        // 外れなければ、待ち続けずにエラー
        let err = lock_config_within(&path, std::time::Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert!(err.to_string().contains("another mcp-rs command"));
        drop(lock);
        other.try_lock().unwrap();
        drop(other);
        assert!(!path.exists());
        #[cfg(unix)]
        {
            let link = dir.path().join("link.toml");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let held = lock_config(&link).unwrap();
            let other = std::fs::OpenOptions::new()
                .write(true)
                .open(&lock_path)
                .unwrap();
            assert!(other.try_lock().is_err());
            drop(held);
        }
    }

    /// 書き換えは、一時ファイルを残さない（#599）
    #[test]
    fn test_write_atomically_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(&path, "old").unwrap();
        write_atomically(&path, "new", false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["claude_desktop_config.json"]);
    }

    #[test]
    fn test_parse_args() {
        assert_eq!(parse_args(&[]), Ok(InitArgs::default()));
        assert!(parse_args(&args(&["--help"])).unwrap().help);
        assert_eq!(
            parse_args(&args(&["--config", "a.toml"])).unwrap().config,
            Some("a.toml".to_string())
        );
        assert_eq!(
            parse_args(&args(&["--config=b.toml"])).unwrap().config,
            Some("b.toml".to_string())
        );
        assert!(parse_args(&args(&["--config"])).is_err());
        assert!(parse_args(&args(&["--config="])).is_err());
        // 次のオプションは、パスとして受け取らない。`-`で始まるパスは
        // `--config=`で渡せる（#710）
        assert!(parse_args(&args(&["--config", "--help"])).is_err());
        assert_eq!(
            parse_args(&args(&["--config=-odd.toml"])).unwrap().config,
            Some("-odd.toml".to_string())
        );
        // 知らない引数は、表示しない（パスワードを渡してしまったとき）
        let err = parse_args(&args(&["secret-password"])).unwrap_err();
        assert!(!err.contains("secret-password"), "{err}");
    }

    #[test]
    fn test_site_url_and_entry_name() {
        assert_eq!(
            normalize_site_url(" https://example.com/ "),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            normalize_site_url("https://example.com/blog"),
            Some("https://example.com/blog".to_string())
        );
        assert_eq!(normalize_site_url("example.com"), None);
        assert_eq!(normalize_site_url("ftp://example.com"), None);
        // mcp-rsは、https://でしかWordPressにつながない（PR #583のレビュー）
        assert_eq!(normalize_site_url("http://example.com"), None);
        assert_eq!(normalize_site_url("HTTPS://example.com"), None);
        // 手元の機械の使い捨てのサイトは、http://でもよい（#839）
        assert_eq!(
            normalize_site_url("http://localhost:8888/"),
            Some("http://localhost:8888".to_string())
        );
        assert_eq!(normalize_site_url("http://192.168.0.2"), None);
        // `?`・`#`の付いたURLは、聞き直す（PR #925のレビュー）
        assert_eq!(normalize_site_url("http://localhost:8888/?p=1"), None);
        assert_eq!(normalize_site_url("https://example.com/#top"), None);
        // ユーザー名・パスワードの入ったURLは、設定ファイルに書かない（#710）
        assert_eq!(normalize_site_url("https://admin:secret@example.com"), None);
        assert_eq!(normalize_site_url("https://admin@example.com"), None);
        assert!(url_has_credentials("https://admin:secret@example.com"));
        assert!(!url_has_credentials("https://example.com/blog"));
        assert_eq!(default_entry_name("https://example.com"), "example.com");
        assert_eq!(
            default_entry_name("http://localhost:8080/wp"),
            "localhost:8080"
        );
    }

    /// 書いた設定ファイルを、起動と同じ形で読める
    #[test]
    fn test_config_toml_loads() {
        let text = config_toml(Some(("https://example.com", "example \"site\"")));
        let config: crate::config::McpConfig = toml::from_str(&text).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.enabled, Some(true));
        assert_eq!(wordpress.url, "https://example.com");
        assert_eq!(wordpress.keyring.as_deref(), Some("example \"site\""));
        assert_eq!(config.transport.transport_type.as_deref(), Some("stdio"));
    }

    /// 何を使うかを聞く（#645）。Enterだけなら、今までどおりWordPress
    #[test]
    fn test_choose_uses() {
        let store = MemoryStore::default();
        let mut io = Script::new(&["", "4", "2", "3"]);
        let mut setup = setup(&mut io, &store);
        assert_eq!(setup.choose_uses().unwrap(), Uses::WordPress);
        assert_eq!(setup.choose_uses().unwrap(), Uses::Database);
        assert_eq!(setup.choose_uses().unwrap(), Uses::Both);
        assert!(io.shown.iter().any(|s| s == "Answer 1, 2 or 3."));
        assert!(Uses::Both.wordpress() && Uses::Both.database());
        assert!(!Uses::Database.wordpress() && !Uses::WordPress.database());
    }

    /// データベースだけの設定ファイルは、`[handlers.wordpress]`を持たず、
    /// 起動と同じ形で読める（#645）
    #[test]
    fn test_config_toml_without_wordpress() {
        let text = config_toml(None);
        assert!(!text.contains("wordpress]"), "{text}");
        let (_dir, path) = config_in_temp(&text);
        // `--config`で読む形（起動・mcp-rs checkと同じ）
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        assert!(config.handlers.wordpress.is_none());
        assert_eq!(config.transport.transport_type.as_deref(), Some("stdio"));
    }

    /// データベースだけを選ぶと、前の設定の`[handlers.wordpress]`（平文の
    /// パスワードを含む）を写さず、ほかの設定は写す（#645）
    #[test]
    fn test_carry_over_toml_without_wordpress() {
        let old: toml::Table = PREVIOUS_CONFIG.parse().unwrap();
        let text = carry_over_toml(&old, None).unwrap();
        assert!(!text.contains("plain secret"), "{text}");
        assert!(!text.contains("wordpress"), "{text}");
        let (_dir, path) = config_in_temp(&text);
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        assert!(config.handlers.wordpress.is_none());
        assert_eq!(config.plugins.len(), 1);
        assert_eq!(config.transport.transport_type.as_deref(), Some("stdio"));
        assert!(!has_plaintext_secret(&text.parse().unwrap()));
    }

    /// データベースだけを選ぶと、使うかを聞かずに設定を聞き、`[database]`を
    /// 含めた中身を作る（#645）。設定ファイルは、聞き終えてから1度に書く
    /// （PR #671のレビュー）
    #[test]
    fn test_new_config_for_a_database_only() {
        let store = MemoryStore::default();
        let mut io = Script::new(&["", "", "", "app", "reader", "", "", ""]);
        let (content, wordpress) = setup(&mut io, &store)
            .new_config(Uses::Database, None)
            .unwrap();
        assert_eq!(wordpress, None);
        assert!(!io.shown.iter().any(|s| s.contains("Also let the AI read")));
        let (_dir, path) = config_in_temp(&content);
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        assert!(config.handlers.wordpress.is_none());
        let db = config.database.unwrap();
        assert_eq!(db.engine, "postgresql");
        assert_eq!(db.database, "app");

        // 前の設定の`[database]`を写すときは、聞かない
        let old: toml::Table =
            "[database]\nengine = \"mysql\"\ndatabase = \"x\"\nusername = \"y\"\n"
                .parse()
                .unwrap();
        let mut io = Script::new(&[]);
        let (content, _) = setup(&mut io, &store)
            .new_config(Uses::Database, Some(&old))
            .unwrap();
        assert!(content.contains("engine = \"mysql\""), "{content}");
    }

    /// 両方を選ぶと、データベースのパスワードに、WordPressの資格情報の名前を
    /// 使わせない（PR #671のレビュー）
    #[test]
    fn test_new_config_keeps_the_wordpress_entry() {
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "https://example.com",
            "",
            "editor",
            "wp password",
            "",
            "",
            "",
            "app",
            "reader",
            "db password",
            "example.com", // WordPressの資格情報の名前
            "",            // app@localhost
            "",
            "",
        ]);
        let (content, wordpress) = setup(&mut io, &store).new_config(Uses::Both, None).unwrap();
        assert_eq!(
            wordpress,
            Some(("https://example.com".to_string(), "example.com".to_string()))
        );
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("'example.com' holds the credentials of a WordPress site")));
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "wp password"
        );
        let config: crate::config::McpConfig = toml::from_str(&content).unwrap();
        assert_eq!(
            config.database.unwrap().keyring.as_deref(),
            Some("app@localhost")
        );
        assert!(config.handlers.wordpress.is_some());
    }

    /// WordPressを使うかは、確かめた結果で決める。無い・`enabled = false`は
    /// 使わない（PR #671のレビュー。データベースにつながらなければ登録しない）
    #[tokio::test]
    async fn test_report_uses_wordpress() {
        let uses = |text: &str| {
            let (dir, path) = config_in_temp(text);
            let path = path.display().to_string();
            async move {
                let report = crate::check::check_file(Some(&path), true).await;
                drop(dir);
                report_uses_wordpress(&report)
            }
        };
        assert!(!uses(&config_toml(None)).await);
        assert!(
            !uses("[transport]\n[server]\n[handlers.wordpress]\nenabled = false\nurl = \"https://example.com\"\nkeyring = \"x\"\n")
                .await
        );
        assert!(uses(&config_toml(Some(("https://example.com", "example.com")))).await);
    }

    #[test]
    fn test_write_config_file_keeps_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new").join("config.toml");
        assert_eq!(write_config_file(&path, "first").unwrap(), None);
        let backup = write_config_file(&path, "second").unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "first");
    }

    #[test]
    fn test_add_to_claude_desktop_keeps_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        let before = r#"{
  "preferences": {"z": 1, "a": 2},
  "mcpServers": {
    "other": {"command": "other.exe", "env": {"TOKEN": "secret"}}
  },
  "after": true
}"#;
        std::fs::write(&path, before).unwrap();
        assert!(!claude_desktop_has_entry(
            &read_claude_desktop_config(&path).unwrap()
        ));

        let backup = add_to_claude_desktop(&path, &launch(), false, &[])
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), before);
        let after = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&after).unwrap();
        // ほかの項目と順番はそのまま
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["preferences", "mcpServers", "after"]);
        let pref_keys: Vec<&String> = value["preferences"].as_object().unwrap().keys().collect();
        assert_eq!(pref_keys, ["z", "a"]);
        assert_eq!(value["mcpServers"]["other"]["env"]["TOKEN"], "secret");
        assert_eq!(
            value["mcpServers"]["mcp-rs"],
            serde_json::json!({
                "command": "C:/Users/me/.mcp-rs/bin/mcp-rs.exe",
                "args": ["--config", "C:/Users/me/.config/mcp-rs/config.toml"]
            })
        );
        assert!(claude_desktop_has_entry(
            &read_claude_desktop_config(&path).unwrap()
        ));

        // もう登録があるときは、replaceが要る
        assert!(add_to_claude_desktop(&path, &launch(), false, &[]).is_err());
        assert!(add_to_claude_desktop(&path, &launch(), true, &[]).is_ok());
    }

    /// 別の名前で mcp-rs を起動する登録を見つける（#575）
    #[test]
    fn test_other_mcp_rs_servers() {
        let config = serde_json::json!({
            "mcpServers": {
                "mcp-rs": {"command": "C:/x/mcp-rs.exe"},
                "mcp-rs-wordpress": {"command": "C:/Program Files/MCP-rs/mcp-rs.exe"},
                "blog": {"command": "C:\\tools\\MCP-RS.EXE", "args": []},
                "unix": {"command": "/home/me/.mcp-rs/bin/mcp-rs"},
                "other": {"command": "npx", "args": ["mcp-rs"]},
                "similar": {"command": "/usr/bin/mcp-rs-helper"},
                "remote": {"url": "https://example.com/mcp"}
            }
        });
        let names: Vec<String> = other_mcp_rs_servers(&config)
            .into_iter()
            .map(|other| other.name)
            .collect();
        assert_eq!(names, ["mcp-rs-wordpress", "blog", "unix"]);
        assert!(other_mcp_rs_servers(&serde_json::json!({})).is_empty());
    }

    /// `--config`の値を読み、同じ設定ファイルかを見分ける（PR #583のレビュー）
    #[test]
    fn test_config_arg_and_same_config_file() {
        assert_eq!(
            config_arg(&["--config", "a.toml"]),
            Some("a.toml".to_string())
        );
        assert_eq!(config_arg(&["--config=b.toml"]), Some("b.toml".to_string()));
        assert_eq!(config_arg(&[]), None);
        let config = serde_json::json!({"mcpServers": {
            "second-blog": {"command": "mcp-rs", "args": ["--config", "/home/me/second-blog.toml"]}
        }});
        assert_eq!(
            other_mcp_rs_servers(&config),
            [OtherServer {
                name: "second-blog".to_string(),
                config: Some("/home/me/second-blog.toml".to_string()),
                env_config: None,
            }]
        );

        assert!(same_config_file(Some("/home/me/a.toml"), "/home/me/a.toml"));
        assert!(!same_config_file(
            Some("/home/me/second-blog.toml"),
            "/home/me/a.toml"
        ));
        if cfg!(windows) {
            assert!(same_config_file(
                Some("C:/Users/Me/Config.toml"),
                "c:\\users\\me\\config.toml"
            ));
        }
        // --config無しは、~/.config/mcp-rs/config.toml
        if let Some(user_config) = crate::config::user_config_path() {
            assert!(same_config_file(None, &user_config));
            assert!(!same_config_file(None, "/somewhere/else.toml"));
        }
    }

    /// 別の設定ファイルのmcp-rsは、既定では消さない。同じ設定ファイルの
    /// ものは、既定で消す
    #[test]
    fn test_choose_duplicates_to_remove() {
        let store = MemoryStore::default();
        let launch = Launch {
            exe: "mcp-rs".to_string(),
            config: "/home/me/a.toml".to_string(),
        };
        let others = vec![
            OtherServer {
                name: "old".to_string(),
                config: Some("/home/me/a.toml".to_string()),
                env_config: None,
            },
            OtherServer {
                name: "second-blog".to_string(),
                config: Some("/home/me/second-blog.toml".to_string()),
                env_config: None,
            },
        ];
        // Enterだけで進める
        let mut io = Script::new(&["", ""]);
        let remove = setup(&mut io, &store)
            .choose_duplicates_to_remove("Claude Code", &others, &launch)
            .unwrap();
        assert_eq!(remove, ["old"]);
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("/home/me/second-blog.toml") && s.contains("[y/N]")));
    }

    /// 別の名前の登録を消し、ほかの順番は変えない
    #[test]
    fn test_add_to_claude_desktop_removes_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(
            &path,
            r#"{"mcpServers": {"a": {"command": "a"}, "mcp-rs-wordpress": {"command": "mcp-rs.exe"}, "b": {"command": "b"}, "c": {"command": "c"}}}"#,
        )
        .unwrap();
        add_to_claude_desktop(&path, &launch(), false, &["mcp-rs-wordpress".to_string()]).unwrap();
        let value = read_claude_desktop_config(&path).unwrap();
        let names: Vec<&String> = value["mcpServers"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["a", "b", "c", "mcp-rs"]);
    }

    #[test]
    fn test_add_to_claude_desktop_without_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        assert_eq!(
            add_to_claude_desktop(&path, &launch(), false, &[]).unwrap(),
            None
        );
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value["mcpServers"]["mcp-rs"].is_object());
    }

    #[test]
    fn test_add_to_claude_desktop_refuses_broken_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(&path, "{ \"mcpServers\": { \"x\": SECRET } ").unwrap();
        let err = add_to_claude_desktop(&path, &launch(), false, &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("line"), "{err}");
        // 内容は出さず、ファイルも変えない
        assert!(!err.contains("SECRET"), "{err}");
        assert!(std::fs::read_to_string(&path).unwrap().contains("SECRET"));
    }

    /// パスを比べる形。Windowsだけ、区切り文字と大文字・小文字をそろえる（#710）
    #[test]
    fn test_normalize_path() {
        assert_eq!(
            normalize_path(r"C:\Users\Me\a.toml", true),
            normalize_path("c:/users/me/A.toml", true)
        );
        // Unixでは、`\`は名前の文字なので、`a\b.toml`と`a/b.toml`は別
        assert_ne!(
            normalize_path(r"/home/me/a\b.toml", false),
            normalize_path("/home/me/a/b.toml", false)
        );
        assert_ne!(
            normalize_path("/home/me/A.toml", false),
            normalize_path("/home/me/a.toml", false)
        );
    }

    /// 表示するコマンドの引数は、貼り付けたシェルで展開されない形にする（#710）
    #[test]
    fn test_quote_arg_for() {
        // sh・bash
        assert_eq!(
            quote_arg_for("/home/me/config.toml", false),
            "/home/me/config.toml"
        );
        assert_eq!(
            quote_arg_for("/home/me/my site", false),
            "'/home/me/my site'"
        );
        assert_eq!(quote_arg_for("/home/me/$site", false), "'/home/me/$site'");
        assert_eq!(quote_arg_for("/tmp/a`b", false), "'/tmp/a`b'");
        assert_eq!(quote_arg_for("it's", false), r"'it'\''s'");
        assert_eq!(quote_arg_for("", false), "''");
        // PowerShell
        assert_eq!(
            quote_arg_for(r"C:\Users\me\config.toml", true),
            r"C:\Users\me\config.toml"
        );
        assert_eq!(
            quote_arg_for(r"C:\Program Files\mcp-rs.exe", true),
            r"'C:\Program Files\mcp-rs.exe'"
        );
        assert_eq!(
            quote_arg_for(r"C:\$site\a.toml", true),
            r"'C:\$site\a.toml'"
        );
        assert_eq!(quote_arg_for("a,b", true), "'a,b'");
        assert_eq!(quote_arg_for("@x", true), "'@x'");
        assert_eq!(quote_arg_for("it's", true), "'it''s'");
        assert_eq!(quote_arg_for("it\u{2019}s", true), "'it\u{2019}\u{2019}s'");
    }

    /// 登録に失敗したら、消した前の登録を戻す。ほかの設定は残し、既に同じ
    /// 名前があれば変えない（#710）
    #[test]
    fn test_restore_server() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".claude.json");
        std::fs::write(
            &path,
            r#"{"numStartups": 3, "mcpServers": {"other": {"command": "x"}}}"#,
        )
        .unwrap();
        let entry = serde_json::json!({"command": "mcp-rs", "args": ["--config", "a.toml"]});
        restore_server(&path, "mcp-rs", entry.clone()).unwrap();
        let config = read_json_file(&path).unwrap();
        assert_eq!(config["mcpServers"]["mcp-rs"], entry);
        assert_eq!(config["mcpServers"]["other"]["command"], "x");
        assert_eq!(config["numStartups"], 3);
        // 既にあれば変えない
        restore_server(&path, "mcp-rs", serde_json::json!({"command": "new"})).unwrap();
        assert_eq!(
            read_json_file(&path).unwrap()["mcpServers"]["mcp-rs"],
            entry
        );
        // ファイルが無ければ作る
        let missing = dir.path().join("mcp-config.json");
        restore_server(&missing, "mcp-rs", entry.clone()).unwrap();
        assert_eq!(
            read_json_file(&missing).unwrap()["mcpServers"]["mcp-rs"],
            entry
        );
    }

    /// HTTPモードの設定ファイルは、クライアントに登録しない（#710）
    #[test]
    fn test_uses_http_transport() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str, content: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            path.display().to_string()
        };
        assert!(uses_http_transport(&path(
            "http.toml",
            "[transport]\ntype = \"http\"\n"
        )));
        assert!(!uses_http_transport(&path(
            "stdio.toml",
            "[transport]\ntype = \"stdio\"\n"
        )));
        assert!(uses_http_transport(&path(
            "legacy.toml",
            "[transport]\ntransport_type = \"http\"\n"
        )));
        assert!(!uses_http_transport(&path("none.toml", "[server]\n")));
    }

    /// Copilot CLIの設定は、`COPILOT_HOME`があればその中（#710）
    #[test]
    fn test_copilot_config_file_in() {
        let home = Some(PathBuf::from("/home/me"));
        assert_eq!(
            copilot_config_file_in(None, home.clone()),
            Some(PathBuf::from("/home/me/.copilot/mcp-config.json"))
        );
        assert_eq!(
            copilot_config_file_in(Some("/work/copilot".into()), home),
            Some(PathBuf::from("/work/copilot/mcp-config.json"))
        );
        assert_eq!(
            copilot_config_file_in(Some("/work/copilot".into()), None),
            Some(PathBuf::from("/work/copilot/mcp-config.json"))
        );
        assert_eq!(copilot_config_file_in(None, None), None);
    }

    #[test]
    fn test_cli_commands() {
        let launch = Launch {
            exe: "C:/Program Files/mcp-rs/mcp-rs.exe".to_string(),
            config: "C:/cfg/config.toml".to_string(),
        };
        assert_eq!(
            Cli::CLAUDE_CODE.add_args(&launch),
            args(&[
                "mcp",
                "add",
                "--scope",
                "user",
                "mcp-rs",
                "--",
                "C:/Program Files/mcp-rs/mcp-rs.exe",
                "--config",
                "C:/cfg/config.toml"
            ])
        );
        assert_eq!(
            Cli::CLAUDE_CODE.remove_args("mcp-rs"),
            args(&["mcp", "remove", "mcp-rs", "--scope", "user"])
        );
        assert_eq!(
            Cli::COPILOT.add_command_text(&launch),
            format!(
                "copilot mcp add mcp-rs -- {} --config C:/cfg/config.toml",
                quote_arg("C:/Program Files/mcp-rs/mcp-rs.exe")
            )
        );
        assert_eq!(
            Cli::COPILOT.remove_args("mcp-rs-wordpress"),
            args(&["mcp", "remove", "mcp-rs-wordpress"])
        );
    }

    #[test]
    fn test_find_program_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool.cmd"), "").unwrap();
        let dirs = || vec![PathBuf::from("/nonexistent"), dir.path().to_path_buf()].into_iter();
        assert_eq!(
            find_program_in("tool", dirs(), &["exe", "cmd"]),
            Some(dir.path().join("tool.cmd"))
        );
        assert_eq!(find_program_in("tool", dirs(), &["exe"]), None);
        assert_eq!(find_program_in("missing", dirs(), &["exe", "cmd"]), None);
        // 相対パスの項目（今のフォルダ等）は見ない（#599）
        let relative = || vec![PathBuf::from("."), PathBuf::from("")].into_iter();
        assert_eq!(find_program_in("tool", relative(), &["exe", "cmd"]), None);
    }

    /// 設定ファイルがあれば、すべてを選ぶ。無ければ、Claudeのフォルダがある
    /// 最初の場所（PR #583のレビュー。Microsoft Store版）
    #[test]
    fn test_select_claude_desktop_configs() {
        let dir = tempfile::tempdir().unwrap();
        let roaming = dir.path().join("Roaming").join("Claude");
        let packaged = dir.path().join("Packages").join("Claude");
        let roaming_file = roaming.join(CLAUDE_DESKTOP_CONFIG);
        let packaged_file = packaged.join(CLAUDE_DESKTOP_CONFIG);
        let candidates = vec![roaming_file.clone(), packaged_file.clone()];

        // Claude Desktopが無い
        assert!(select_claude_desktop_configs(&candidates).is_empty());
        // フォルダだけある（設定をまだ保存していない）
        std::fs::create_dir_all(&packaged).unwrap();
        assert_eq!(
            select_claude_desktop_configs(&candidates),
            vec![packaged_file.clone()]
        );
        std::fs::create_dir_all(&roaming).unwrap();
        assert_eq!(
            select_claude_desktop_configs(&candidates),
            vec![roaming_file.clone()]
        );
        // あるファイルはすべて
        std::fs::write(&packaged_file, "{}").unwrap();
        assert_eq!(
            select_claude_desktop_configs(&candidates),
            vec![packaged_file.clone()]
        );
        std::fs::write(&roaming_file, "{}").unwrap();
        assert_eq!(
            select_claude_desktop_configs(&candidates),
            vec![roaming_file, packaged_file]
        );
    }

    /// 資格情報ストアが使えなければ、質問の前に止める
    #[test]
    fn test_check_store() {
        struct Broken;
        impl SecretStore for Broken {
            fn get(&self, _: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
                Err(KeyringError::Unavailable("no Secret Service".to_string()))
            }
            fn set(&self, _: &str, _: &str) -> Result<(), KeyringError> {
                unreachable!()
            }
            fn delete(&self, _: &str) -> Result<bool, KeyringError> {
                unreachable!()
            }
        }
        assert!(check_store(&MemoryStore::default()).is_ok());
        let err = check_store(&Broken).unwrap_err().to_string();
        assert!(err.contains("no Secret Service"), "{err}");
    }

    /// 起動できないコマンドは、エラーの文にして続ける（PR #583のレビュー）
    #[test]
    fn test_run_quietly_reports_failures() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-program");
        let err = run_quietly(&missing, &args(&["mcp", "add"])).unwrap_err();
        assert!(err.contains("could not run"), "{err}");
    }

    /// 入れ直した資格情報で、前の登録を置き換える
    #[test]
    fn test_enter_credentials_replaces_stored_ones() {
        let store = MemoryStore::default();
        let mut io = Script::new(&["editor", "wrong"]);
        setup(&mut io, &store)
            .enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        let mut io = Script::new(&["editor", "right"]);
        setup(&mut io, &store)
            .enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "right"
        );
    }

    #[test]
    fn test_confirm() {
        let mut io = Script::new(&["", "maybe", "N"]);
        assert!(confirm(&mut io, "Go?", true).unwrap());
        assert!(!confirm(&mut io, "Go?", true).unwrap());
        assert!(io.shown.iter().any(|s| s == "Answer y or n."));
    }

    /// 新しい資格情報を聞いて、資格情報ストアに入れる
    #[test]
    fn test_wordpress_credentials_stores_new_ones() {
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "example.com",          // URLでない
            "http://example.com",   // httpsでない
            "https://example.com/", // 末尾の/は除く
            "",                     // 名前は既定（example.com）
            "editor",
            "abcd efgh ijkl",
        ]);
        let (url, entry) = setup(&mut io, &store)
            .wordpress_credentials(&[], &[])
            .unwrap();
        assert_eq!(url, "https://example.com");
        assert_eq!(entry, "example.com");
        let stored = load_wordpress_credentials(&store, "example.com").unwrap();
        assert_eq!(stored.site_url, "https://example.com");
        assert_eq!(stored.username, "editor");
        assert_eq!(*stored.application_password, "abcd efgh ijkl");
        // パスワードは表示しない
        assert!(!io.shown.iter().any(|s| s.contains("abcd efgh ijkl")));
    }

    /// 同じサイトの資格情報が入っていれば、使うかを聞く
    #[test]
    fn test_wordpress_credentials_reuses_stored_ones() {
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "example.com",
            &WordPressKeyringCredentials {
                site_url: "https://example.com".to_string(),
                username: "editor".to_string(),
                application_password: Zeroizing::new("old password".to_string()),
            },
        )
        .unwrap();
        let mut io = Script::new(&["https://example.com", "", "y"]);
        let (_, entry) = setup(&mut io, &store)
            .wordpress_credentials(&[], &[])
            .unwrap();
        assert_eq!(entry, "example.com");
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "old password"
        );
        assert!(!io.shown.iter().any(|s| s.contains("old password")));
    }

    /// 見えない入力の取り消し（`read_hidden`の`Interrupted`）は、`?`で
    /// 伝わっても取り消しと分かる。ほかのエラーは違う（PR #733のレビュー）
    #[test]
    fn test_is_cancelled() {
        fn ask() -> Result<(), Box<dyn std::error::Error>> {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "input cancelled",
            ))?
        }
        assert!(is_cancelled(ask().unwrap_err().as_ref()));
        let other: Box<dyn std::error::Error> = "cannot store".into();
        assert!(!is_cancelled(other.as_ref()));
        let eof: Box<dyn std::error::Error> =
            io::Error::new(io::ErrorKind::UnexpectedEof, "end of input").into();
        assert!(!is_cancelled(eof.as_ref()));
    }

    /// Ctrl+Cを受けるタスクは、`Setup`と同じ記録を見て、入れ直した資格情報を
    /// 前の中身に戻す（#715）。確認が通って確定したものは戻さない
    #[test]
    fn test_interrupt_restores_the_shared_entries() {
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "example.com",
            &WordPressKeyringCredentials {
                site_url: "https://example.com".to_string(),
                username: "editor".to_string(),
                application_password: Zeroizing::new("old password".to_string()),
            },
        )
        .unwrap();
        let shared = ReplacedEntries::default();
        let mut io = Script::new(&["editor", "new password"]);
        let mut s = setup(&mut io, &store);
        s.replaced_entries = shared.clone();
        s.enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        // Ctrl+Cを受けたタスクが、共有した記録から戻す
        let mut shown = Vec::new();
        restore_entries(&store, shared.take(), |line| shown.push(line.to_string()));
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "old password"
        );
        assert!(shown[0].contains("Restored the previous credentials named 'example.com'"));
        assert!(s.replaced_entries.is_empty());
        // 確定した後は、戻すものが無い
        let mut io = Script::new(&["editor", "newer password"]);
        let mut s = setup(&mut io, &store);
        s.replaced_entries = shared.clone();
        s.enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        s.replaced_entries.clear();
        assert!(shared.take().is_empty());
    }

    /// 既にある資格情報を入れ直し、確認が通らずに終わったら、前の中身に
    /// 戻す（#710）
    #[test]
    fn test_replaced_credentials_are_restored() {
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "example.com",
            &WordPressKeyringCredentials {
                site_url: "https://example.com".to_string(),
                username: "editor".to_string(),
                application_password: Zeroizing::new("old password".to_string()),
            },
        )
        .unwrap();
        let mut io = Script::new(&["https://example.com", "", "n", "editor", "wrong"]);
        let mut s = setup(&mut io, &store);
        s.wordpress_credentials(&[], &[]).unwrap();
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "wrong"
        );
        s.restore_replaced_entries();
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "old password"
        );
        assert!(s.replaced_entries.is_empty());

        // サインインに失敗して入れ直す経路（使うと答えた後）でも、最初の
        // 中身だけを覚えて戻す（PR #712のレビュー）
        let mut io = Script::new(&["editor", "second", "editor", "third"]);
        let mut s = setup(&mut io, &store);
        s.enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        s.enter_credentials("https://example.com", "example.com", false)
            .unwrap();
        assert_eq!(s.replaced_entries.len(), 1);
        s.restore_replaced_entries();
        assert_eq!(
            *load_wordpress_credentials(&store, "example.com")
                .unwrap()
                .application_password,
            "old password"
        );
    }

    /// データベースにつながらなかったときは、入れ直したデータベースの項目
    /// だけを戻し、WordPressの項目は残す（PR #773の3回目のレビュー）
    #[test]
    fn test_restore_only_the_database_entries() {
        let store = MemoryStore::default();
        store.set("site", "new wp").unwrap();
        store.set("db", "new db").unwrap();
        let mut io = Script::new(&[]);
        let mut s = setup(&mut io, &store);
        s.replaced_entries.lock().push((
            "site".to_string(),
            Zeroizing::new("old wp".to_string()),
            CredentialKind::WordPress,
        ));
        s.replaced_entries.lock().push((
            "db".to_string(),
            Zeroizing::new("old db".to_string()),
            CredentialKind::Database,
        ));
        s.restore_replaced_entries_of(|kind| kind == CredentialKind::Database);
        assert_eq!(
            store.get("db").unwrap().as_deref().map(|s| s.as_str()),
            Some("old db")
        );
        assert_eq!(
            store.get("site").unwrap().as_deref().map(|s| s.as_str()),
            Some("new wp")
        );
        let left = s.replaced_entries.take();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].0, "site");
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("Restored the previous credentials named 'db'")));
    }

    /// 前の中身を読めなければ、戻せないので上書きしない（PR #712のレビュー）
    #[test]
    fn test_credentials_are_not_replaced_when_the_previous_ones_cannot_be_read() {
        let store = BrokenStore;
        let mut io = Script::new(&["editor", "new"]);
        let mut s = setup(&mut io, &store);
        assert!(s
            .enter_credentials("https://example.com", "example.com", false)
            .is_err());
        assert!(s.replaced_entries.is_empty());
    }

    /// 別のサイトの資格情報は、断れば変えない
    #[test]
    fn test_wordpress_credentials_keeps_another_sites_entry() {
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "blog",
            &WordPressKeyringCredentials {
                site_url: "https://other.example".to_string(),
                username: "someone".to_string(),
                application_password: Zeroizing::new("pw".to_string()),
            },
        )
        .unwrap();
        let mut io = Script::new(&["https://example.com", "blog", "n"]);
        assert!(setup(&mut io, &store)
            .wordpress_credentials(&[], &[])
            .is_err());
        assert_eq!(
            load_wordpress_credentials(&store, "blog").unwrap().site_url,
            "https://other.example"
        );
    }

    // ---- #590: [database] ----

    const WORDPRESS_ONLY_CONFIG: &str = "[server]\n\n[transport]\ntype = \"stdio\"\n\n[handlers.wordpress]\nurl = \"https://example.com\"\nenabled = true\nkeyring = \"example.com\"\n";

    fn config_in_temp(content: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    fn database_setup<'a>(
        io: &'a mut dyn Prompt,
        store: &'a MemoryStore,
        path: &Path,
    ) -> Setup<'a> {
        Setup {
            config_path: path.to_path_buf(),
            ..setup(io, store)
        }
    }

    #[test]
    fn test_database_step_adds_the_section_and_stores_the_password() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",              // データベースも使う
            "",               // postgresql
            "db.example.com", // ホスト
            "",               // 5432
            "app",            // データベース名
            "reader",         // ユーザー名
            "s3cret",         // パスワード
            "",               // 項目の名前: app@db.example.com
            "",               // ssl_mode: verify-full（ループバックではない）
            "",               // CAのファイル無し
            "",               // 書き込みは許さない
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        // 前の設定は、そのまま残る
        assert!(content.starts_with(WORDPRESS_ONLY_CONFIG), "{content}");
        assert!(!content.contains("s3cret"), "{content}");
        let config: crate::config::McpConfig = toml::from_str(&content).unwrap();
        let db = config.database.unwrap();
        assert_eq!(db.engine, "postgresql");
        assert_eq!(db.host.as_deref(), Some("db.example.com"));
        assert_eq!(db.port, Some(5432));
        assert_eq!(db.keyring.as_deref(), Some("app@db.example.com"));
        assert_eq!(db.ssl_mode.as_deref(), Some("verify-full"));
        assert!(db.password.is_none());
        assert_eq!(db.allow_write, None);

        // 書いた設定から、資格情報ストアのパスワードが読める
        let mut resolved = db.clone();
        crate::config::McpConfig::resolve_database_credentials_with(&mut resolved, &store).unwrap();
        assert_eq!(resolved.password.as_deref(), Some("s3cret"));

        // 控えが残る
        let backups = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.bak-")
            })
            .count();
        assert_eq!(backups, 1);
    }

    /// 残りの質問の途中で止まったら、パスワードを入れない。既にある項目も
    /// 前の中身のまま（#774）
    #[test]
    fn test_database_password_is_stored_after_the_last_question() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let answers = [
            "y",              // データベースも使う
            "",               // postgresql
            "db.example.com", // ホスト
            "",               // 5432
            "app",            // データベース名
            "reader",         // ユーザー名
            "s3cret",         // パスワード
            "",               // 項目の名前: app@db.example.com
            "",               // ssl_mode: verify-full
                              // CAのファイルの質問で、入力が終わる
        ];
        let mut io = Script::new(&answers);
        assert!(database_setup(&mut io, &store, &path)
            .database_step()
            .is_err());
        assert_eq!(database_entry(&store, "app@db.example.com").unwrap(), None);
        assert!(!io
            .shown
            .iter()
            .any(|s| s.starts_with("Stored the password")));

        // 既にある項目を置き換えると答えても、止まったら前の中身のまま
        store_database_credentials(
            &store,
            "app@db.example.com",
            &DatabaseKeyringCredentials {
                host: "db.example.com".to_string(),
                port: 5432,
                username: "reader".to_string(),
                password: Zeroizing::new("old".to_string()),
            },
        )
        .unwrap();
        let mut answers = answers.to_vec();
        answers.insert(8, "y"); // 置き換える
        let mut io = Script::new(&answers);
        assert!(database_setup(&mut io, &store, &path)
            .database_step()
            .is_err());
        let stored = crate::security::keyring_store::load_database_credentials(
            &store,
            "app@db.example.com",
            "db.example.com",
            5432,
            "reader",
        )
        .unwrap();
        assert_eq!(*stored.password, "old");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            WORDPRESS_ONLY_CONFIG
        );
    }

    #[test]
    fn test_database_step_on_loopback_mysql_with_writing() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y", "mysql", "", "", "shop", "app", "", // パスワード無し
            "", // ssl_mode: prefer（ループバック）
            "y", "y", // 書き込みを許す（2回確かめる）
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        let config: crate::config::McpConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let db = config.database.unwrap();
        assert_eq!(db.engine, "mysql");
        assert_eq!(db.host.as_deref(), Some("localhost"));
        assert_eq!(db.port, Some(3306));
        assert_eq!(db.keyring, None);
        assert_eq!(db.ssl_mode.as_deref(), Some("prefer"));
        assert_eq!(db.allow_write, Some(true));
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("change and delete data in 'shop'")));
    }

    /// MySQLの`verify-ca`では、CAのファイルを必須として聞き直す。空のまま
    /// 進むと、パスワードを入れた後で最後の確認に断られるため（#692）
    #[test]
    fn test_database_step_requires_a_ca_for_mysql_verify_ca() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",
            "mysql",
            "db.example.com",
            "",
            "shop",
            "app",
            "s3cret",
            "",          // 項目の名前
            "verify-ca", // MySQLでは使える
            "",          // 空は断る
            "/etc/ssl/db-ca.pem",
            "",
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        let config: crate::config::McpConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let db = config.database.unwrap();
        assert_eq!(db.ssl_mode.as_deref(), Some("verify-ca"));
        assert_eq!(db.ssl_root_cert.as_deref(), Some("/etc/ssl/db-ca.pem"));
        assert!(io
            .shown
            .iter()
            .any(|s| s == "verify-ca needs the CA certificate file. Enter its path."));
    }

    /// 資格情報ストアに既にある、ほかの種類の項目（別の設定ファイルの
    /// WordPressのサイト等）の名前は使わない（#692）
    #[test]
    fn test_database_step_does_not_overwrite_other_credentials() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        store
            .set("app@db.example.com", "{\"kind\":\"wordpress\"}")
            .unwrap();
        let mut io = Script::new(&[
            "y",
            "",
            "db.example.com",
            "",
            "app",
            "reader",
            "s3cret",
            "",       // app@db.example.com（ほかの種類なので断る）
            "app-db", // 別の名前
            "",
            "",
            "",
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        assert_eq!(
            store.get("app@db.example.com").unwrap().unwrap().as_str(),
            "{\"kind\":\"wordpress\"}"
        );
        let config: crate::config::McpConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(config.database.unwrap().keyring.as_deref(), Some("app-db"));
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("'app@db.example.com' already holds other credentials")));
    }

    /// 既にあるデータベースの資格情報は、置き換えるかを聞く（既定は置き換え
    /// ない）（#692）
    #[test]
    fn test_database_step_asks_before_replacing_database_credentials() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        store_database_credentials(
            &store,
            "app@db.example.com",
            &DatabaseKeyringCredentials {
                host: "old.example.com".to_string(),
                port: 5432,
                username: "old".to_string(),
                password: Zeroizing::new("old-password".to_string()),
            },
        )
        .unwrap();
        let mut io = Script::new(&[
            "y",
            "",
            "db.example.com",
            "",
            "app",
            "reader",
            "s3cret",
            "",  // app@db.example.com
            "",  // 置き換えない
            "",  // もう1度、同じ名前
            "y", // 今度は置き換える
            "",
            "",
            "",
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("'app@db.example.com' already holds the database credentials for old@old.example.com:5432. Replace them? [y/N]"),
            "{shown}"
        );
        let config: crate::config::McpConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let mut resolved = config.database.unwrap();
        crate::config::McpConfig::resolve_database_credentials_with(&mut resolved, &store).unwrap();
        assert_eq!(resolved.password.as_deref(), Some("s3cret"));
    }

    #[test]
    fn test_database_step_keeps_an_existing_section_and_can_be_declined() {
        let with_db = format!(
            "{WORDPRESS_ONLY_CONFIG}\n[database]\nengine = \"postgresql\"\ndatabase = \"x\"\nusername = \"y\"\n"
        );
        let (_dir, path) = config_in_temp(&with_db);
        let store = MemoryStore::default();
        let mut io = Script::new(&[]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), with_db);
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("already has [database]")));

        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let mut io = Script::new(&["n"]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            WORDPRESS_ONLY_CONFIG
        );
    }

    #[test]
    fn test_database_step_asks_again_for_invalid_answers() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",
            "oracle",
            "postgresql",
            "10.0.0.5",
            "99999",
            "5433",
            "",
            "app",
            "",
            "reader",
            "",
            "verify-ca", // PostgreSQLでは使えない
            "",          // verify-full
            "C:/certs/ca.pem",
            "",
        ]);
        database_setup(&mut io, &store, &path)
            .database_step()
            .unwrap();
        let config: crate::config::McpConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let db = config.database.unwrap();
        assert_eq!(db.port, Some(5433));
        assert_eq!(db.database, "app");
        assert_eq!(db.ssl_mode.as_deref(), Some("verify-full"));
        assert_eq!(db.ssl_root_cert.as_deref(), Some("C:/certs/ca.pem"));
        assert!(io
            .shown
            .iter()
            .any(|s| s == "Enter postgresql, mysql or mariadb."));
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("verify-ca would accept")));
    }

    // ---- #657: WordPressのサイトを足す ----

    /// 1つのサイトの形に足すと、今のサイトを名前付きで`sites`の下に移し、
    /// 既定のサイトにする。ほかの設定・コメントは残る
    #[test]
    fn test_add_site_toml_moves_the_single_site() {
        let text = format!(
            "{}\n[handlers.wordpress.rate_limit]\nrequests_per_second = 5\nburst_size = 10\nenabled = true\n\n[database]\nengine = \"postgresql\"\ndatabase = \"app\"\nusername = \"reader\"\n",
            config_toml(Some(("https://example.com", "example.com")))
        );
        let (new_text, default_site) = add_site_toml(
            &text,
            Some("example"),
            "shop",
            "https://shop.example.com",
            "shop.example.com",
        )
        .unwrap();
        assert_eq!(default_site, "example");
        // コメントは残る
        assert!(
            new_text.contains("# mcp-rs config file, written by"),
            "{new_text}"
        );
        assert!(
            new_text.contains("mcp-rs wordpress-keyring show example.com"),
            "{new_text}"
        );
        let config: crate::config::McpConfig = toml::from_str(&new_text).unwrap();
        assert!(config.database.is_some());
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.url, "");
        assert_eq!(wordpress.keyring, None);
        assert_eq!(wordpress.default_site.as_deref(), Some("example"));
        let sites = wordpress.site_list().unwrap();
        let names: Vec<&str> = sites.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["example", "shop"]);
        assert_eq!(sites[0].1.url, "https://example.com");
        assert_eq!(sites[0].1.keyring.as_deref(), Some("example.com"));
        assert_eq!(sites[1].1.url, "https://shop.example.com");
        assert_eq!(sites[1].1.keyring.as_deref(), Some("shop.example.com"));
        // 全サイト共通の設定は、[handlers.wordpress]に残り、各サイトが使う
        assert_eq!(
            sites[1].1.rate_limit.as_ref().unwrap().requests_per_second,
            5
        );
    }

    /// 今のサイトの`debug_log`も、そのサイトの表に移す（#839）
    #[test]
    fn test_add_site_toml_moves_the_debug_log() {
        let text = config_toml(Some(("https://example.com", "example.com")));
        let text = text.replacen(
            "url = \"https://example.com\"",
            "url = \"https://example.com\"\ndebug_log = \"C:/wp/debug.log\"",
            1,
        );
        assert!(text.contains("debug_log"), "{text}");
        let (new_text, _) = add_site_toml(
            &text,
            Some("example"),
            "shop",
            "https://shop.example.com",
            "shop.example.com",
        )
        .unwrap();
        let config: crate::config::McpConfig = toml::from_str(&new_text).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.debug_log, None);
        let sites = wordpress.site_list().unwrap();
        assert_eq!(sites[0].1.debug_log.as_deref(), Some("C:/wp/debug.log"));
        assert_eq!(sites[1].1.debug_log, None);
    }

    /// 既に`sites`の形なら、サイトを足すだけ。`default_site`は変えない
    #[test]
    fn test_add_site_toml_to_the_sites_form() {
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("configs/examples/multi-site.toml"),
        )
        .unwrap();
        let (new_text, default_site) =
            add_site_toml(&text, None, "news", "https://news.example.com", "news").unwrap();
        assert_eq!(default_site, "blog");
        let config: crate::config::McpConfig = toml::from_str(&new_text).unwrap();
        let sites = config.handlers.wordpress.unwrap().site_list().unwrap();
        let names: Vec<&str> = sites.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["blog", "news", "shop"]);
        assert!(new_text.contains("# enabled = false"), "{new_text}");

        // サイトが1つの`sites`の形では、そのサイトを既定にする
        let one = "[transport]\n[server]\n[handlers.wordpress]\nenabled = true\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n";
        let (new_text, default_site) =
            add_site_toml(one, None, "shop", "https://shop.example.com", "shop").unwrap();
        assert_eq!(default_site, "blog");
        assert!(new_text.contains("default_site = \"blog\""), "{new_text}");
    }

    /// 表で書いていない`[handlers.wordpress]`には足さない
    #[test]
    fn test_add_site_toml_refuses_an_inline_table() {
        let text = "[transport]\n[server]\n[handlers]\nwordpress = { enabled = true, url = \"https://example.com\", keyring = \"example.com\" }\n";
        assert!(add_site_toml(
            text,
            Some("example"),
            "shop",
            "https://shop.example.com",
            "shop"
        )
        .is_err());
    }

    #[test]
    fn test_suggested_site_name() {
        assert_eq!(suggested_site_name("https://blog.example.com", &[]), "blog");
        assert_eq!(
            suggested_site_name("https://www.example.com", &[]),
            "example"
        );
        assert_eq!(
            suggested_site_name("https://example.com/shop", &["example".to_string()]),
            "example-2"
        );
        assert_eq!(
            suggested_site_name("https://192.168.1.5:8443", &[]),
            "192-168-1-5"
        );
        assert_eq!(
            suggested_site_name("https://My_Blog.example.com", &[]),
            "my_blog"
        );
        let long = suggested_site_name(&format!("https://{}.example.com", "a".repeat(60)), &[]);
        assert!(
            crate::config::check_wordpress_site_name(&long).is_ok(),
            "{long}"
        );
        assert_eq!(
            unique_name("a", &["a".to_string(), "a-2".to_string()]),
            "a-3"
        );
    }

    /// 2つ目のサイトを足す。同じURL・ほかのサイトの資格情報の名前は断る
    #[test]
    fn test_wordpress_sites_step_adds_a_second_site() {
        let (_dir, path) =
            config_in_temp(&config_toml(Some(("https://example.com", "example.com"))));
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",                        // サイトを足す
            "",                         // 今のサイトの名前: example
            "https://example.com/",     // 既にある
            "https://shop.example.com", // 足すサイト
            "example.com",              // 今のサイトの資格情報の名前
            "",                         // shop.example.com
            "editor",
            "shop password",
            "Shop!",   // 使えない名前
            "example", // 今のサイトの名前
            "",        // shop
            "n",       // もう足さない
        ]);
        let mut setup = database_setup(&mut io, &store, &path);
        let added = setup.wordpress_sites_step().unwrap();
        assert_eq!(
            added,
            [(
                "https://shop.example.com".to_string(),
                "shop.example.com".to_string()
            )]
        );
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.default_site.as_deref(), Some("example"));
        let sites = wordpress.site_list().unwrap();
        assert_eq!(sites[1].0, "shop");
        let stored = load_wordpress_credentials(&store, "shop.example.com").unwrap();
        assert_eq!(stored.site_url, "https://shop.example.com");
        assert_eq!(stored.username, "editor");
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("https://example.com is already in the config file"),
            "{shown}"
        );
        assert!(
            shown.contains("'example.com' holds the credentials of https://example.com"),
            "{shown}"
        );
        assert!(
            shown.contains("'example' is already a site name"),
            "{shown}"
        );
        assert!(shown.contains("is not valid"), "{shown}");
        assert!(!shown.contains("shop password"));
        // 控えが残る
        assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("config.toml.bak-")));
        assert_eq!(
            sign_in_item(&path, " shop.example.com "),
            "WordPress sign-in (shop)"
        );
    }

    /// データベースだけの設定ファイルには、最初のサイトを足せる（#645）。
    /// 断れば変えない
    #[test]
    fn test_wordpress_sites_step_adds_the_first_site() {
        let database_only = format!(
            "{}\n[database]\nengine = \"postgresql\"\ndatabase = \"app\"\nusername = \"reader\"\n",
            config_toml(None)
        );
        let (_dir, path) = config_in_temp(&database_only);
        let store = MemoryStore::default();
        let mut io = Script::new(&["n"]);
        assert!(database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .unwrap()
            .is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), database_only);
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("Also let the AI use a WordPress site?")));

        let mut io = Script::new(&["y", "https://example.com", "", "editor", "pw", "n"]);
        let added = database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .unwrap();
        assert_eq!(added.len(), 1);
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        assert!(config.database.is_some());
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.url, "https://example.com");
        assert_eq!(wordpress.keyring.as_deref(), Some("example.com"));
        assert!(wordpress.sites.is_empty());
        assert_eq!(sign_in_item(&path, "example.com"), "WordPress sign-in");
        // 次は「もう1つ足すか」を聞いた
        assert!(io
            .shown
            .iter()
            .any(|s| s
                .contains("Add another WordPress site to this mcp-rs (now: https://example.com)")));
    }

    /// 足したサイトを使う、別の設定ファイルの登録（「2つ目のサイト用」）は、
    /// 重複として既定で消す。ほかの別の設定ファイルの登録は、今までどおり
    /// 既定で残す（#657）
    #[test]
    fn test_registration_for_an_added_site_is_removed_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com/\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let news = dir.path().join("news.toml");
        std::fs::write(
            &news,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://news.example.com\"\nkeyring = \"news\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", ""]);
        let mut setup = setup(&mut io, &store);
        write_new_sites(&mut setup, dir.path(), &["https://shop.example.com"]);
        let others = [
            OtherServer {
                name: "mcp-rs-shop".to_string(),
                config: Some(shop.display().to_string()),
                env_config: None,
            },
            OtherServer {
                name: "mcp-rs-news".to_string(),
                config: Some(news.display().to_string()),
                env_config: None,
            },
        ];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert_eq!(remove, ["mcp-rs-shop"]);
        assert!(io.shown.iter().any(|s| s.contains(
            "for https://shop.example.com, which the new config file now has as a site"
        )));
    }

    /// 足したサイトのほかにも使うもの（データベース・ほかのサイト）がある
    /// 設定ファイルの登録や、相対パスの登録は、既定では消さない（PR #671の
    /// レビュー）
    #[test]
    fn test_registration_with_more_than_the_added_site_is_kept_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n\n[database]\nengine = \"postgresql\"\ndatabase = \"x\"\nusername = \"y\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", ""]);
        let mut setup = setup(&mut io, &store);
        write_new_sites(&mut setup, dir.path(), &["https://shop.example.com"]);
        let others = [
            OtherServer {
                name: "mcp-rs-shop".to_string(),
                config: Some(shop.display().to_string()),
                env_config: None,
            },
            // 相対パス（`init`のフォルダで見つからなければ、そもそも一致しない）
            OtherServer {
                name: "mcp-rs-relative".to_string(),
                config: Some("shop.toml".to_string()),
                env_config: None,
            },
        ];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
        // 消すと失われる設定を示す（#684）
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("which would be lost: [database]")));
    }

    /// 消すと失われるものには、新しい設定ファイルに足していないサイトも
    /// 挙げる（PR #688のレビュー）
    #[test]
    fn test_lost_settings_include_sites_not_added() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("sites.toml");
        std::fs::write(
            &other,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"shop\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n\n[handlers.wordpress.sites.news]\nurl = \"https://news.example.com\"\nkeyring = \"news\"\n\n[database]\nengine = \"postgresql\"\ndatabase = \"x\"\nusername = \"y\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        write_new_sites(&mut setup, dir.path(), &["https://shop.example.com"]);
        let others = [OtherServer {
            name: "mcp-rs-sites".to_string(),
            config: Some(other.display().to_string()),
            env_config: None,
        }];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
        let shown = io.shown.join("\n");
        assert!(shown.contains("which would be lost: "), "{shown}");
        assert!(shown.contains("news.example.com"), "{shown}");
        assert!(shown.contains("[database]"), "{shown}");
    }

    /// 無効な`[handlers.wordpress]`しか無い設定ファイルには、その節に書いて
    /// 最初のサイトを足す（PR #671のレビュー）
    #[test]
    fn test_add_first_site_toml_to_a_disabled_section() {
        let text = "[transport]\n[server]\n\n[handlers.wordpress]\nenabled = false\ntimeout_seconds = 20\n";
        let new_text = add_first_site_toml(text, "https://example.com", "example.com").unwrap();
        let config: crate::config::McpConfig = toml::from_str(&new_text).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.enabled, Some(true));
        assert_eq!(wordpress.url, "https://example.com");
        assert_eq!(wordpress.keyring.as_deref(), Some("example.com"));
        assert_eq!(wordpress.timeout_seconds, Some(20));
        // 節が無ければ書き足す
        let new_text =
            add_first_site_toml(&config_toml(None), "https://example.com", "example.com").unwrap();
        assert!(new_text.contains("mcp-rs wordpress-keyring show example.com"));
        // 別のサイトに替えるときは、前のサイトの`debug_log`を残さない。
        // 同じサイトなら残す（PR #925のレビュー）
        let text = "[transport]\n[server]\n\n[handlers.wordpress]\nenabled = false\nurl = \"http://localhost:8888/\"\ndebug_log = \"C:/wp/debug.log\"\n";
        for (url, kept) in [
            ("https://example.com", false),
            ("http://localhost:8888", true),
        ] {
            let new_text = add_first_site_toml(text, url, "example.com").unwrap();
            assert_eq!(new_text.contains("debug_log"), kept, "{url}: {new_text}");
        }
    }

    /// `default_site`が無ければ、足す前に使っていた（有効な最初の）サイトを
    /// 既定にする（PR #671のレビュー）
    #[test]
    fn test_add_site_toml_keeps_the_site_in_use_as_default() {
        let text = "[transport]\n[server]\n[handlers.wordpress]\nenabled = true\n\n[handlers.wordpress.sites.archive]\nurl = \"https://archive.example.com\"\nkeyring = \"archive\"\nenabled = false\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n";
        let (new_text, default_site) =
            add_site_toml(text, None, "shop", "https://shop.example.com", "shop").unwrap();
        assert_eq!(default_site, "blog");
        let config: crate::config::McpConfig = toml::from_str(&new_text).unwrap();
        let sites = config.handlers.wordpress.unwrap().site_list().unwrap();
        assert_eq!(sites[0].0, "blog");
    }

    /// 設定のURLの`${VAR}`は展開して、資格情報の名前は前後の空白を除いて
    /// 比べる（PR #671のレビュー）
    #[test]
    fn test_configured_sites_expand_urls_and_trim_entries() {
        const VAR: &str = "MCP_RS_TEST_INIT_SITE_URL_671";
        std::env::set_var(VAR, "https://blog.example.com/");
        let table: toml::Table = format!(
            "[handlers.wordpress]\nenabled = true\nurl = \"${{{VAR}}}\"\nkeyring = \" blog \"\n"
        )
        .parse()
        .unwrap();
        let sites = configured_sites(&table);
        std::env::remove_var(VAR);
        assert_eq!(sites[0].url, "https://blog.example.com");
        assert_eq!(sites[0].keyring.as_deref(), Some("blog"));
    }

    /// サイトを設定ファイルに書けなければ、この実行で作った資格情報の
    /// 項目を消す（PR #671のレビュー）
    #[test]
    fn test_new_credentials_are_deleted_when_the_site_is_not_added() {
        // インラインの表は書き換えない
        let text = "[transport]\n[server]\n[handlers]\nwordpress = { enabled = true, url = \"https://example.com\", keyring = \"example.com\" }\n";
        let (_dir, path) = config_in_temp(text);
        let store = MemoryStore::default();
        let mut io = Script::new(&["y", "", "https://shop.example.com", "", "editor", "pw", ""]);
        let added = database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .unwrap();
        assert!(added.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(matches!(
            load_wordpress_credentials(&store, "shop.example.com"),
            Err(KeyringError::NotFound(_))
        ));
        assert!(io.shown.iter().any(|s| s.contains("were deleted again")));
        assert!(!io.shown.iter().any(|s| s.starts_with("Added the site")));
    }

    /// 足せなかったサイトのために入れ直した、既にあった項目は、前の中身に
    /// 戻す（PR #712のレビュー。ほかのサイトの確認が通っても確定しない）
    #[test]
    fn test_replaced_credentials_are_restored_when_the_site_is_not_added() {
        let text = "[transport]\n[server]\n[handlers]\nwordpress = { enabled = true, url = \"https://example.com\", keyring = \"example.com\" }\n";
        let (_dir, path) = config_in_temp(text);
        let store = MemoryStore::default();
        store_wordpress_credentials(
            &store,
            "shop.example.com",
            &WordPressKeyringCredentials {
                site_url: "https://shop.example.com".to_string(),
                username: "editor".to_string(),
                application_password: Zeroizing::new("old password".to_string()),
            },
        )
        .unwrap();
        let mut io = Script::new(&[
            "y",
            "",
            "https://shop.example.com",
            "",
            "n",
            "editor",
            "new password",
            "",
        ]);
        let mut setup = database_setup(&mut io, &store, &path);
        let added = setup.wordpress_sites_step().unwrap();
        assert!(added.is_empty());
        assert!(setup.replaced_entries.is_empty());
        assert_eq!(
            *load_wordpress_credentials(&store, "shop.example.com")
                .unwrap()
                .application_password,
            "old password"
        );
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("were put back as they were")));
    }

    // ---- PR #671の2回目のレビュー ----

    /// 資格情報ストアが使えない（読めない）ストア
    struct BrokenStore;

    impl SecretStore for BrokenStore {
        fn get(&self, _: &str) -> Result<Option<Zeroizing<String>>, KeyringError> {
            Err(KeyringError::Unavailable("no store".to_string()))
        }
        fn set(&self, _: &str, _: &str) -> Result<(), KeyringError> {
            Err(KeyringError::Unavailable("no store".to_string()))
        }
        fn delete(&self, _: &str) -> Result<bool, KeyringError> {
            Err(KeyringError::Unavailable("no store".to_string()))
        }
    }

    /// パスワードの無いデータベースだけなら、資格情報ストアが使えなくても
    /// 設定できる。パスワードを入れるときは、ストアのエラーで止まる
    #[test]
    fn test_database_without_a_password_needs_no_store() {
        let store = BrokenStore;
        let mut io = Script::new(&["", "", "", "app", "reader", "", "", ""]);
        let mut setup = Setup {
            io: &mut io,
            store: &store,
            config_path: PathBuf::from("unused.toml"),
            explicit_config: false,
            kept_config: None,
            previous: Vec::new(),
            superseded: Vec::new(),
            suggested_url: None,
            new_entries: Vec::new(),
            secret_backups: Vec::new(),
            replaced_entries: ReplacedEntries::default(),
            unwritten_entries: UnwrittenEntries::default(),
        };
        let (content, _) = setup.new_config(Uses::Database, None).unwrap();
        assert!(content.contains("[database]"), "{content}");

        let mut io = Script::new(&["", "", "", "app", "reader", "pw", "", "", ""]);
        let error = ask_database(&mut io, &store, None, &[]).unwrap_err();
        assert!(error.to_string().contains("credential store"), "{error}");
    }

    /// WordPressのサイトを足すとき、データベースのパスワードの名前は使わない
    #[test]
    fn test_adding_wordpress_keeps_the_database_entry() {
        let text = format!(
            "{}\n[database]\nengine = \"postgresql\"\ndatabase = \"app\"\nusername = \"reader\"\nkeyring = \" shop \"\n",
            config_toml(None)
        );
        let (_dir, path) = config_in_temp(&text);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",
            "https://shop.example.com",
            "shop", // データベースのパスワードの名前
            "",     // shop.example.com
            "editor",
            "pw",
            "n",
        ]);
        let added = database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .unwrap();
        assert_eq!(added[0].1, "shop.example.com");
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("'shop' holds the database password")));
    }

    /// サイトの名前を聞く途中で止まったら、新しく作った資格情報を消す
    #[test]
    fn test_new_credentials_are_deleted_when_asking_the_name_stops() {
        let (_dir, path) =
            config_in_temp(&config_toml(Some(("https://example.com", "example.com"))));
        let store = MemoryStore::default();
        // 名前を聞くところで、入力が終わる
        let mut io = Script::new(&["y", "", "https://shop.example.com", "", "editor", "pw"]);
        assert!(database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .is_err());
        assert!(matches!(
            load_wordpress_credentials(&store, "shop.example.com"),
            Err(KeyringError::NotFound(_))
        ));
    }

    /// 無効な`[handlers.wordpress]`に`url`が残っていても、最初のサイトとして
    /// 足す（`enabled = true`にする）。別のサイトとしては足さない（#774）
    #[test]
    fn test_disabled_wordpress_with_a_url_gets_the_first_site() {
        let text = "[server]\n\n[transport]\ntype = \"stdio\"\n\n[handlers.wordpress]\nenabled = false\nurl = \"https://old.example.com\"\nusername = \"old\"\npassword = \"old-pass\"\ntimeout_seconds = 45\n\n[database]\nengine = \"postgresql\"\ndatabase = \"app\"\nusername = \"reader\"\n";
        let (_dir, path) = config_in_temp(text);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",
            "https://shop.example.com",
            "", // shop.example.com
            "editor",
            "pw",
            "n",
        ]);
        let added = database_setup(&mut io, &store, &path)
            .wordpress_sites_step()
            .unwrap();
        assert_eq!(
            added,
            [(
                "https://shop.example.com".to_string(),
                "shop.example.com".to_string()
            )]
        );
        let config = crate::config::McpConfig::read_file(&path.display().to_string()).unwrap();
        let wordpress = config.handlers.wordpress.unwrap();
        assert_eq!(wordpress.enabled, Some(true));
        assert_eq!(wordpress.url, "https://shop.example.com");
        // 前の資格情報は消え（`keyring`と一緒に使えない）、ほかの設定は残る
        // （PR #778のレビュー）
        assert!(wordpress.username.is_empty());
        assert!(wordpress.password.is_empty());
        assert_eq!(wordpress.timeout_seconds, Some(45));
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("old-pass"), "{content}");
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("[handlers.wordpress] is not enabled"),
            "{shown}"
        );
        assert!(
            shown.contains("Also let the AI use a WordPress site?"),
            "{shown}"
        );
        assert!(!shown.contains("Could not add the site"), "{shown}");
    }

    /// まだ設定ファイルに書いていない新しい項目は、Ctrl+Cの処理で消える。
    /// 書けた項目は外れ、消えない（#774）
    #[test]
    fn test_unwritten_entries_are_deleted() {
        let (_dir, path) = config_in_temp(&config_toml(None));
        let store = MemoryStore::default();
        let mut io = Script::new(&["https://shop.example.com", "", "editor", "pw"]);
        let mut setup = database_setup(&mut io, &store, &path);
        let unwritten = setup.unwritten_entries.clone();
        // 書く前の項目
        setup
            .wordpress_credentials(&[], &[])
            .map(|(_, entry)| assert_eq!(entry, "shop.example.com"))
            .unwrap();
        assert_eq!(
            *unwritten.lock(),
            [("shop.example.com".to_string(), CredentialKind::WordPress)]
        );
        let mut said = Vec::new();
        delete_unwritten_entries(&store, std::mem::take(&mut *unwritten.lock()), |line| {
            said.push(line.to_string())
        });
        assert!(matches!(
            load_wordpress_credentials(&store, "shop.example.com"),
            Err(KeyringError::NotFound(_))
        ));
        assert!(said[0].contains("Deleted the credentials named 'shop.example.com'"));

        // 設定ファイルに書けた項目は、消すものから外れる
        let mut io = Script::new(&["y", "https://shop.example.com", "", "editor", "pw", "n"]);
        let mut setup = database_setup(&mut io, &store, &path);
        let unwritten = setup.unwritten_entries.clone();
        setup.wordpress_sites_step().unwrap();
        assert!(unwritten.lock().is_empty());
        assert!(load_wordpress_credentials(&store, "shop.example.com").is_ok());
    }

    /// 書いた後の読み戻しに失敗しても、新しい項目は消すものに残る
    /// （PR #778のレビュー）
    #[test]
    fn test_new_entry_stays_unwritten_when_the_read_back_fails() {
        let store = crate::security::keyring_store::ReadBackFailingStore::default();
        let mut io = Script::new(&["https://shop.example.com", "", "editor", "pw"]);
        let mut setup = setup(&mut io, &store);
        assert!(setup.wordpress_credentials(&[], &[]).is_err());
        let unwritten = std::mem::take(&mut *setup.unwritten_entries.lock());
        assert_eq!(
            unwritten,
            [("shop.example.com".to_string(), CredentialKind::WordPress)]
        );
        assert!(store.inner.get("shop.example.com").unwrap().is_some());
        delete_unwritten_entries(&store, unwritten, |_| {});
        assert!(store.inner.get("shop.example.com").unwrap().is_none());
    }

    /// 入れている間に別のところで同じ名前の項目が作られたら、前の中身に
    /// 戻すものとして扱い、新しい項目として消さない（PR #778のレビュー）
    #[test]
    fn test_entry_created_meanwhile_is_restored_not_deleted() {
        struct Racing<'a> {
            script: Script,
            store: &'a MemoryStore,
            fail: bool,
        }
        impl Prompt for Racing<'_> {
            fn ask(&mut self, question: &str) -> io::Result<String> {
                self.script.ask(question)
            }
            fn ask_hidden(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
                self.store.set("shop.example.com", "other").unwrap();
                if self.fail {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
                }
                self.script.ask_hidden(question)
            }
            fn say(&mut self, text: &str) {
                self.script.say(text);
            }
        }
        // 入力の読み取りに失敗しても、別のところで作られた項目を消すものに
        // 加えない（PR #778のレビュー）
        let store = MemoryStore::default();
        let mut io = Racing {
            script: Script::new(&["https://shop.example.com", "", "editor"]),
            store: &store,
            fail: true,
        };
        let mut setup = Setup {
            io: &mut io,
            store: &store,
            config_path: PathBuf::from("unused.toml"),
            explicit_config: false,
            kept_config: None,
            previous: Vec::new(),
            superseded: Vec::new(),
            suggested_url: None,
            new_entries: Vec::new(),
            secret_backups: Vec::new(),
            replaced_entries: ReplacedEntries::default(),
            unwritten_entries: UnwrittenEntries::default(),
        };
        assert!(setup.wordpress_credentials(&[], &[]).is_err());
        assert!(setup.unwritten_entries.lock().is_empty());
        assert!(setup.new_entries.is_empty());
        assert!(store.get("shop.example.com").unwrap().is_some());

        let store = MemoryStore::default();
        let mut io = Racing {
            script: Script::new(&["https://shop.example.com", "", "editor", "pw"]),
            store: &store,
            fail: false,
        };
        let mut setup = Setup {
            io: &mut io,
            store: &store,
            config_path: PathBuf::from("unused.toml"),
            explicit_config: false,
            kept_config: None,
            previous: Vec::new(),
            superseded: Vec::new(),
            suggested_url: None,
            new_entries: Vec::new(),
            secret_backups: Vec::new(),
            replaced_entries: ReplacedEntries::default(),
            unwritten_entries: UnwrittenEntries::default(),
        };
        setup.wordpress_credentials(&[], &[]).unwrap();
        assert!(setup.unwritten_entries.lock().is_empty());
        assert!(setup.new_entries.is_empty());
        // 失敗で終わったら、前の中身に戻る（消さない）
        setup.restore_replaced_entries();
        assert_eq!(
            store
                .get("shop.example.com")
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some("other")
        );
    }

    /// 相対パスの`MCP_RS_CONFIG`は、比べずに断る。クライアントは、それぞれの
    /// 作業フォルダで読むため（#774）
    #[test]
    fn test_env_config_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let ours = dir.path().join("config.toml").display().to_string();
        assert_eq!(env_config_conflict(None, &ours), None);
        assert_eq!(env_config_conflict(Some(&ours), &ours), None);
        let error = env_config_conflict(Some("config.toml"), &ours).unwrap();
        assert!(error.contains("relative path config.toml"), "{error}");
        assert!(error.contains("absolute path"), "{error}");
        let other = dir.path().join("other.toml").display().to_string();
        let error = env_config_conflict(Some(&other), &ours).unwrap();
        assert!(
            error.contains("would start mcp-rs with that file"),
            "{error}"
        );
    }

    /// 別の設定ファイルのURLが`${VAR}`なら、一致とはみなさず、既定で残す
    #[test]
    fn test_registration_with_a_url_variable_is_kept_by_default() {
        const VAR: &str = "MCP_RS_TEST_INIT_OTHER_URL_671";
        std::env::set_var(VAR, "https://shop.example.com");
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.toml");
        std::fs::write(
            &other,
            format!(
                "[handlers.wordpress]\nenabled = true\nurl = \"${{{VAR}}}\"\nkeyring = \"x\"\n"
            ),
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        write_new_sites(&mut setup, dir.path(), &["https://shop.example.com"]);
        let remove = setup
            .choose_duplicates_to_remove(
                "Claude Desktop",
                &[OtherServer {
                    name: "mcp-rs-other".to_string(),
                    config: Some(other.display().to_string()),
                    env_config: None,
                }],
                &launch(),
            )
            .unwrap();
        std::env::remove_var(VAR);
        assert!(remove.is_empty());
    }

    /// 各サイトの平文のパスワードも、控えを消すかを聞く対象にする
    #[test]
    fn test_has_plaintext_secret_in_sites() {
        let secret = |text: &str| has_plaintext_secret(&text.parse::<toml::Table>().unwrap());
        assert!(secret(
            "[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\npassword = \"pw\"\n"
        ));
        assert!(!secret(
            "[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\npassword = \"${PW}\"\n"
        ));
        assert!(!secret(
            "[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n"
        ));
    }

    /// 登録の`env`の`MCP_RS_CONFIG`は、`--config`より優先して照合する。
    /// それで別の設定ファイルを読む登録は、既定では消さない（PR #671の
    /// 3回目のレビュー）
    #[test]
    fn test_registration_with_mcp_rs_config_in_env_is_kept_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let database = dir.path().join("database.toml");
        let config = serde_json::json!({ "mcpServers": { "mcp-rs-db": {
            "command": "mcp-rs",
            "args": ["--config", shop.display().to_string()],
            "env": { "MCP_RS_CONFIG": database.display().to_string() }
        }}});
        let others = other_mcp_rs_servers(&config);
        assert_eq!(
            others[0].effective_config(),
            Some(database.display().to_string().as_str())
        );
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        write_new_sites(&mut setup, dir.path(), &["https://shop.example.com"]);
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
    }

    /// Claude Desktopの設定の控えも、本人だけが読める（PR #671の3回目のレビュー）
    #[cfg(unix)]
    #[test]
    fn test_claude_desktop_backup_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(&path, "{\"mcpServers\":{}}").unwrap();
        let backup = add_to_claude_desktop(&path, &launch(), false, &[])
            .unwrap()
            .unwrap();
        let mode = std::fs::metadata(&backup).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// Claude Desktopの設定ファイルそのものも、足すとき・外すときに本人
    /// だけが読めるように書く。ほかのサーバーの`env`のトークン等が入って
    /// いることがある（#692）
    #[cfg(unix)]
    #[test]
    fn test_claude_desktop_config_is_written_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        std::fs::write(
            &path,
            "{\"mcpServers\":{\"other\":{\"command\":\"x\",\"env\":{\"TOKEN\":\"t\"}}}}",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        add_to_claude_desktop(&path, &launch(), false, &[]).unwrap();
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        remove_from_claude_desktop(&path, &[SERVER_NAME.to_string()]).unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    /// Windowsでは、本人・SYSTEM・Administratorsだけが使えるACLで書く（#692）
    #[cfg(windows)]
    #[test]
    fn test_claude_desktop_config_is_written_private_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("claude_desktop_config.json");
        std::fs::write(&path, "{\"mcpServers\":{}}").unwrap();
        add_to_claude_desktop(&path, &launch(), false, &[]).unwrap();
        crate::private_file::assert_private_on_windows(&path);
        std::fs::write(&path, "{\"mcpServers\":{\"mcp-rs\":{}}}").unwrap();
        remove_from_claude_desktop(&path, &[SERVER_NAME.to_string()]).unwrap();
        crate::private_file::assert_private_on_windows(&path);
    }

    /// 同じ秒に控えを作っても、前の控えを上書きしない
    #[test]
    fn test_make_backup_keeps_earlier_backups() {
        let (_dir, path) = config_in_temp("first\n");
        let first = make_backup(&path, true).unwrap();
        std::fs::write(&path, "second\n").unwrap();
        let second = make_backup(&path, true).unwrap();
        let third = make_backup(&path, true).unwrap();
        assert_ne!(first, second);
        assert_ne!(second, third);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "first\n");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "second\n");
    }

    #[test]
    fn test_database_toml_escapes_values() {
        let answers = DatabaseAnswers {
            engine: "postgresql".to_string(),
            host: "db.example.com".to_string(),
            port: 5432,
            database: "a\"b".to_string(),
            username: "reader".to_string(),
            keyring: Some("a\"b@db".to_string()),
            ssl_mode: "verify-full".to_string(),
            ssl_root_cert: None,
            allow_write: false,
        };
        let text = database_toml(&answers).unwrap();
        assert!(text.starts_with("# Database (added by mcp-rs init)"));
        let parsed: toml::Table = text.parse().unwrap();
        assert_eq!(parsed["database"]["database"].as_str(), Some("a\"b"));
        assert!(parsed["database"].get("allow_write").is_none());
        assert!(parsed["database"].get("password").is_none());
    }

    #[test]
    fn test_is_loopback_host() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "::1",
            "[::1]",
            "/var/run/postgresql",
        ] {
            assert!(is_loopback_host(host), "{host}");
        }
        for host in ["db.example.com", "10.0.0.5", "localhost.example.com"] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }

    /// Homebrewの版ごとのフォルダではなく、版によらないパスを登録する（#578）
    #[test]
    fn test_stable_exe_path_for_homebrew() {
        let cellar = Path::new("/opt/homebrew/Cellar/mcp-rs/0.29.0/bin/mcp-rs");
        assert_eq!(
            stable_exe_path(cellar, |_| true),
            PathBuf::from("/opt/homebrew/opt/mcp-rs/bin/mcp-rs")
        );
        let linux = Path::new("/home/linuxbrew/.linuxbrew/Cellar/mcp-rs/0.29.0/bin/mcp-rs");
        assert_eq!(
            stable_exe_path(linux, |_| true),
            PathBuf::from("/home/linuxbrew/.linuxbrew/opt/mcp-rs/bin/mcp-rs")
        );
        // 版によらないパスが無ければ、そのまま
        assert_eq!(stable_exe_path(cellar, |_| false), cellar);
        // Homebrewでなければ、そのまま
        for other in [
            "C:/Users/me/.mcp-rs/bin/mcp-rs.exe",
            "/usr/local/bin/mcp-rs",
            "/opt/homebrew/Cellar/mcp-rs",
        ] {
            assert_eq!(
                stable_exe_path(Path::new(other), |_| true),
                Path::new(other)
            );
        }
    }

    /// wingetのリンクではなく、リンクの先を登録する（#634）
    #[cfg(windows)]
    #[test]
    fn test_winget_exe_path() {
        let link = Path::new(r"C:\Users\me\AppData\Local\Microsoft\WinGet\Links\mcp-rs.exe");
        let package = Path::new(
            r"C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\NTakatsu.McpRs_Microsoft.Winget.Source_8wekyb3d8bbwe\mcp-rs.exe",
        );
        let to_package = |path: &Path| (path == link).then(|| package.to_path_buf());
        assert_eq!(winget_exe_path(link, to_package), package);
        // リンクでなければ、そのまま
        assert_eq!(winget_exe_path(package, to_package), package);
        assert_eq!(winget_exe_path(link, |_| None), link);
        // wingetでなければ、リンクをたどらない
        let other = Path::new(r"C:\tools\mcp-rs.exe");
        assert_eq!(
            winget_exe_path(other, |_| Some(package.to_path_buf())),
            other
        );
    }

    // ---- #684 ----

    /// 足したサイトだけの設定ファイルでも、サイトごとの設定・`[server]`等が
    /// あれば、既定では消さず、失われる設定を見せる（#684）
    #[test]
    fn test_registration_with_extra_settings_is_kept_by_default() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[server]
check_updates = false

[handlers.wordpress]
enabled = true
url = \"https://shop.example.com\"
keyring = \"shop\"
post_types = [\"product\"]
",
        )
        .unwrap();
        let blog = dir.path().join("blog.toml");
        std::fs::write(
            &blog,
            "[handlers.wordpress]
enabled = true
default_site = \"blog\"

[handlers.wordpress.sites.blog]
url = \"https://blog.example.com\"
keyring = \"blog\"
upload_allowed_dirs = [\"/data\"]
",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", ""]);
        let mut setup = setup(&mut io, &store);
        // 足した2つのサイト（名前と`site`を省いた呼び出しのサイトは、
        // 前の設定ファイルと同じ）
        let new_path = dir.path().join("new.toml");
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n",
        )
        .unwrap();
        setup.config_path = new_path;
        let others = [
            OtherServer {
                name: "mcp-rs-shop".to_string(),
                config: Some(shop.display().to_string()),
                env_config: None,
            },
            OtherServer {
                name: "mcp-rs-blog".to_string(),
                config: Some(blog.display().to_string()),
                env_config: None,
            },
        ];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
        let shown = io.shown.join(
            "
",
        );
        assert!(
            shown.contains("which would be lost: [server] check_updates, [handlers.wordpress] post_types. Remove it? [y/N]"),
            "{shown}"
        );
        assert!(
            shown.contains("which would be lost: [handlers.wordpress.sites.blog] upload_allowed_dirs. Remove it? [y/N]"),
            "{shown}"
        );
    }

    /// 知らない新しい版の設定ファイルは、写す選択肢を出さない（PR #968の
    /// レビュー）
    #[test]
    fn test_previous_config_for_a_newer_version_is_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("newer.toml");
        std::fs::write(
            &path,
            "config_version = 99\n[server]\nlog_level = \"info\"\n[database]\npassword = \"hunter2\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["n", ""]);
        let mut setup = setup(&mut io, &store);
        let choice = setup
            .choose_previous(&path.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::NotReplacing));
        // 置き換えるときは、平文の秘密が残ることを伝える
        let choice = setup
            .choose_previous(&path.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::LeaveOut(true)));
        let shown = io.shown.join("\n");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(shown.contains("for a newer mcp-rs"), "{shown}");
        assert!(!shown.contains("Copy these settings"), "{shown}");
    }

    /// 版2に残っている`transport_type`を写しても、`type`だけになる（PR #968の
    /// レビュー）
    #[test]
    fn test_carry_over_toml_with_a_leftover_transport_type() {
        let old: toml::Table =
            "config_version = 2\n[transport]\ntransport_type = \"http\"\n[server]\nlog_level = \"info\"\n"
                .parse()
                .unwrap();
        let table: toml::Table = carry_over_toml(&old, None).unwrap().parse().unwrap();
        let transport = table["transport"].as_table().unwrap();
        assert_eq!(transport["type"].as_str(), Some("stdio"));
        assert!(!transport.contains_key("transport_type"));
    }

    /// 前の設定ファイルがTOMLでない・読めないときも、置き換える設定かを
    /// 聞く。読めなくても`init`を止めない（#705）
    #[test]
    fn test_unreadable_previous_config_asks_whether_it_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "[handlers.wordpress\n").unwrap();
        let not_utf8 = dir.path().join("binary.toml");
        std::fs::write(&not_utf8, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["n", "", ""]);
        let mut setup = setup(&mut io, &store);
        // 「いいえ」なら残す
        let choice = setup
            .choose_previous(&broken.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::NotReplacing));
        assert_eq!(setup.kept_config, Some(broken.display().to_string()));
        // 既定（はい）なら、何も写さずに置き換える
        let choice = setup
            .choose_previous(&broken.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::LeaveOut(false)));
        // UTF-8でないファイルも、止まらずに聞く
        let choice = setup
            .choose_previous(&not_utf8.display().to_string(), &[])
            .unwrap();
        assert!(matches!(choice, PreviousChoice::LeaveOut(false)));
        assert_eq!(
            io.shown
                .iter()
                .filter(|s| s.contains("Is it the setup that the new config file replaces?"))
                .count(),
            3
        );
        assert!(io.shown.iter().any(|s| s.contains("it is not valid TOML")));
    }

    /// `--config`で書く場所を決めたら、複数のサイトの前の設定ファイルに
    /// 黙って切り替えず、聞く。既定は、渡した場所（#684）
    #[test]
    fn test_explicit_config_is_not_replaced_by_a_sites_config() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("sites.toml");
        std::fs::write(
            &old_path,
            "[handlers.wordpress]
enabled = true
default_site = \"blog\"

             [handlers.wordpress.sites.blog]
url = \"https://blog.example.com\"
keyring = \"blog\"
",
        )
        .unwrap();
        let old = old_path.display().to_string();
        let store = MemoryStore::default();
        let mut io = Script::new(&["", "3", "2"]);
        let mut setup = setup(&mut io, &store);
        setup.explicit_config = true;
        setup.config_path = dir.path().join("new.toml");
        let choice = setup.choose_previous(&old, &[]).unwrap();
        assert!(matches!(choice, PreviousChoice::NotReplacing));
        // 前の設定ファイルを使うと選べば、そのまま使う
        let choice = setup.choose_previous(&old, &[]).unwrap();
        assert!(matches!(choice, PreviousChoice::UseAsIs));
        assert!(io.shown.iter().any(|s| s == "Answer 1 or 2."));
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("the config file you gave with --config")));
    }

    /// `--config`のファイルを設定すると選んだ後、同じ名前の登録を置き換える
    /// ときは、新しい設定ファイルに無いサイトと設定を挙げ、既定では置き換え
    /// ない（PR #688のレビュー）
    #[test]
    fn test_replacing_a_sites_registration_shows_what_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("sites.toml");
        std::fs::write(
            &old_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"shop\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n\n[handlers.wordpress.sites.news]\nurl = \"https://news.example.com\"\nkeyring = \"news\"\n",
        )
        .unwrap();
        let old = old_path.display().to_string();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        // 選ぶ前は、今までどおり既定で置き換える
        let (question, default) = setup.replace_question("Claude Code", None);
        assert!(default);
        assert!(question.ends_with("Replace it?"), "{question}");
        setup.explicit_config = true;
        let new_path = dir.path().join("new.toml");
        setup.config_path = new_path.clone();
        let choice = setup.choose_previous(&old, &[]).unwrap();
        assert!(matches!(choice, PreviousChoice::NotReplacing));
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let (question, default) = setup.replace_question("Claude Code", None);
        assert!(!default);
        assert!(
            question.contains("which would be lost: the site https://news.example.com"),
            "{question}"
        );
        assert!(!question.contains("shop.example.com"), "{question}");

        // 新しい設定ファイルの最初のサイト（1つのサイトの形）も、
        // 失われるものに挙げない
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com/\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let (question, default) = setup.replace_question("Claude Code", None);
        assert!(!default);
        assert!(question.contains("https://news.example.com"), "{question}");
        assert!(!question.contains("shop.example.com"), "{question}");

        // 置き換える登録が、別の設定ファイルを読むときは、そのファイルで比べる
        let other_path = dir.path().join("other.toml");
        std::fs::write(
            &other_path,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n",
        )
        .unwrap();
        let other = other_path.display().to_string();
        let existing = OtherServer {
            name: SERVER_NAME.to_string(),
            config: Some(other.clone()),
            env_config: None,
        };
        let (question, default) = setup.replace_question("Claude Code", Some(&existing));
        assert!(!default);
        assert!(question.contains(&format!("It uses {other}")), "{question}");
        assert!(
            question.contains("the site https://blog.example.com"),
            "{question}"
        );
        assert!(!question.contains("news.example.com"), "{question}");
        // `MCP_RS_CONFIG`が`--config`より優先される。新しい設定ファイルを
        // 読む登録なら、何も失われないので、既定で置き換える
        let existing = OtherServer {
            name: SERVER_NAME.to_string(),
            config: Some(other),
            env_config: Some(new_path.display().to_string()),
        };
        let (question, default) = setup.replace_question("Claude Code", Some(&existing));
        assert!(default, "{question}");
        // 新しい設定ファイルの最初のサイトだけを持つ設定ファイルなら、
        // 失われるものは無い
        std::fs::write(
            &other_path,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let existing = OtherServer {
            name: SERVER_NAME.to_string(),
            config: Some(other_path.display().to_string()),
            env_config: None,
        };
        let (question, default) = setup.replace_question("Claude Code", Some(&existing));
        assert!(default, "{question}");

        // 確かめられない設定ファイル（無い・相対パス）なら、既定では置き換えない
        for config in [
            dir.path().join("missing.toml").display().to_string(),
            "sites.toml".to_string(),
        ] {
            let existing = OtherServer {
                name: SERVER_NAME.to_string(),
                config: Some(config.clone()),
                env_config: None,
            };
            let (question, default) = setup.replace_question("Claude Code", Some(&existing));
            assert!(!default, "{question}");
            assert!(
                question.contains(&format!("It uses {config}, which mcp-rs init cannot check")),
                "{question}"
            );
        }
    }

    /// 新しい設定ファイルの最初のサイトを使う、別の名前の登録は、同じサイトの
    /// 重複として消すかを聞く（PR #688のレビュー）
    #[test]
    fn test_registration_for_the_first_site_is_a_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let new_path = dir.path().join("new.toml");
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com/\"\nkeyring = \"shop-new\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = new_path;
        let others = [OtherServer {
            name: "mcp-rs-shop".to_string(),
            config: Some(shop.display().to_string()),
            env_config: None,
        }];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert_eq!(remove, ["mcp-rs-shop"]);
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("Remove it, so that only one mcp-rs uses the site? [Y/n]"),
            "{shown}"
        );
    }

    /// 新しい設定ファイルで`enabled = false`のサイトは、移したとはみなさず、
    /// それを使う別の名前の登録を既定では消さない（PR #688のレビュー）
    #[test]
    fn test_registration_for_a_disabled_site_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let shop = dir.path().join("shop.toml");
        std::fs::write(
            &shop,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let new_path = dir.path().join("new.toml");
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\nenabled = false\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = new_path;
        assert_eq!(
            setup.new_config_site_urls(),
            [comparable_site_url("https://blog.example.com")]
        );
        let others = [OtherServer {
            name: "mcp-rs-shop".to_string(),
            config: Some(shop.display().to_string()),
            env_config: None,
        }];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
    }

    /// 設定で使うサイトのURL（PR #688のレビュー）
    #[test]
    fn test_enabled_site_urls() {
        let parse = |text: &str| text.parse::<toml::Table>().unwrap();
        // 全体が使われなければ、無し
        assert!(enabled_site_urls(&parse(
            "[handlers.wordpress]\nurl = \"https://blog.example.com\"\n"
        ))
        .is_empty());
        assert_eq!(
            enabled_site_urls(&parse(
                "[handlers.wordpress]\nenabled = true\nurl = \"https://blog.example.com/\"\n"
            )),
            [comparable_site_url("https://blog.example.com")]
        );
        // `${VAR}`のURLは含めない
        assert!(enabled_site_urls(&parse(
            "[handlers.wordpress]\nenabled = true\nurl = \"${WORDPRESS_URL}\"\n"
        ))
        .is_empty());
    }

    /// 残すと選んでいなくても、同じ名前の登録が別の設定ファイル（意図して
    /// 並べたもの等）を読むなら、失われるものを示し、既定では置き換えない。
    /// 置き換えると選んだ前の設定ファイル・確かめられない設定ファイルなら、
    /// 今までどおり既定で置き換える（PR #688のレビュー）
    #[test]
    fn test_replacing_a_registration_for_another_config_without_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("sites.toml");
        std::fs::write(
            &old_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"shop\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n\n[handlers.wordpress.sites.news]\nurl = \"https://news.example.com\"\nkeyring = \"news\"\n",
        )
        .unwrap();
        let new_path = dir.path().join("new.toml");
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let old = old_path.display().to_string();
        let store = MemoryStore::default();
        let mut io = Script::new(&[]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = new_path.clone();
        let reading = |config: String| OtherServer {
            name: SERVER_NAME.to_string(),
            config: Some(config),
            env_config: None,
        };
        let (question, default) =
            setup.replace_question("Claude Code", Some(&reading(old.clone())));
        assert!(!default, "{question}");
        assert!(
            question.contains("which would be lost: the site https://news.example.com"),
            "{question}"
        );
        // 新しい設定ファイルを読む登録・確かめられない設定ファイルは、既定で置き換える
        let (_, default) = setup.replace_question(
            "Claude Code",
            Some(&reading(new_path.display().to_string())),
        );
        assert!(default);
        let (_, default) = setup.replace_question(
            "Claude Code",
            Some(&reading(
                dir.path().join("missing.toml").display().to_string(),
            )),
        );
        assert!(default);
        // 置き換えると選んだ前の設定ファイルなら、既定で置き換える
        setup.superseded.push(old.clone());
        let (question, default) = setup.replace_question("Claude Code", Some(&reading(old)));
        assert!(default, "{question}");
    }

    /// 置き換えると変わる、サイトの名前と`site`を省いた呼び出しのサイト
    /// （PR #688のレビュー）
    #[test]
    fn test_changed_site_names() {
        let parse = |text: &str| text.parse::<toml::Table>().unwrap();
        let old = parse(
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"shop\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\n",
        );
        let default_changed =
            "tool calls without `site` going to https://shop.example.com (default_site)"
                .to_string();
        // 同じ名前・同じ既定なら、変わらない
        assert!(changed_site_names(&old, &enabled_sites(&old), true).is_empty());
        // 名前が変わり、既定も別のサイトになる
        let renamed = parse(
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\n\n[handlers.wordpress.sites.store]\nurl = \"https://shop.example.com/\"\n",
        );
        for same_server in [true, false] {
            assert_eq!(
                changed_site_names(&old, &enabled_sites(&renamed), same_server),
                [
                    "the site name 'shop' for https://shop.example.com".to_string(),
                    default_changed.clone(),
                ]
            );
        }
        // 1つのサイトの形には、引数`site`が無いので、名前の変更には当たらない。
        // 無いサイト（blog）は、ほかで挙げる
        let single =
            parse("[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\n");
        assert!(changed_site_names(&old, &enabled_sites(&single), true).is_empty());
        // 前の設定が1つのサイトの形なら、名前の変更は無い。同じ名前の登録を
        // 置き換えるときは、`site`を省いた呼び出しの送り先が変わることを挙げる。
        // 別の名前の登録を消す（#657でまとめる）ときは挙げない
        assert_eq!(
            changed_site_names(&single, &enabled_sites(&renamed), true),
            std::slice::from_ref(&default_changed)
        );
        assert!(changed_site_names(&single, &enabled_sites(&renamed), false).is_empty());
        // `default_site`を省いた、名前付きのサイトが1つだけの設定は、そのサイトが
        // 既定（起動と同じ）
        let only_shop = parse(
            "[handlers.wordpress]\nenabled = true\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\n",
        );
        assert_eq!(
            enabled_sites(&only_shop).default.as_deref(),
            Some("https://shop.example.com")
        );
        let kept_name = parse(
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\n",
        );
        assert_eq!(
            changed_site_names(&only_shop, &enabled_sites(&kept_name), false),
            [default_changed]
        );
        assert!(changed_site_names(&only_shop, &enabled_sites(&only_shop), false).is_empty());
    }

    /// サイトの名前が変わる別の名前の登録は、既定では消さない（PR #688の
    /// レビュー）
    #[test]
    fn test_registration_with_a_renamed_site_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let old_path = dir.path().join("sites.toml");
        std::fs::write(
            &old_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"shop\"\n\n[handlers.wordpress.sites.shop]\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
        )
        .unwrap();
        let new_path = dir.path().join("new.toml");
        std::fs::write(
            &new_path,
            "[handlers.wordpress]\nenabled = true\ndefault_site = \"blog\"\n\n[handlers.wordpress.sites.blog]\nurl = \"https://blog.example.com\"\nkeyring = \"blog\"\n\n[handlers.wordpress.sites.store]\nurl = \"https://shop.example.com\"\nkeyring = \"store\"\n",
        )
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&[""]);
        let mut setup = setup(&mut io, &store);
        setup.config_path = new_path;
        let others = [OtherServer {
            name: "mcp-rs-sites".to_string(),
            config: Some(old_path.display().to_string()),
            env_config: None,
        }];
        let remove = setup
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert!(remove.is_empty(), "{remove:?}");
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("which would be lost: the site name 'shop' for https://shop.example.com, tool calls without `site` going to https://shop.example.com (default_site). Remove it? [y/N]"),
            "{shown}"
        );
    }

    /// 設定にある`mcp-rs`の登録が読む設定ファイル（PR #688のレビュー）
    #[test]
    fn test_same_name_server() {
        let config = serde_json::json!({
            "mcpServers": {
                "mcp-rs": {"command": "mcp-rs", "args": ["--config", "a.toml"]},
                "mcp-rs-2": {"command": "mcp-rs", "args": ["--config", "b.toml"]}
            }
        });
        let server = same_name_server(&config).unwrap();
        assert_eq!(server.name, SERVER_NAME);
        assert_eq!(server.effective_config(), Some("a.toml"));
        assert!(same_name_server(&serde_json::json!({"mcpServers": {}})).is_none());
    }

    /// 前の設定を写しても、WordPressだけと選んだら`[database]`は写さない（#684）
    #[test]
    fn test_wordpress_only_leaves_out_the_copied_database() {
        let old: toml::Table = format!(
            "{PREVIOUS_CONFIG}
[database]
engine = \"mysql\"
database = \"x\"
username = \"y\"
allow_write = true
"
        )
        .parse()
        .unwrap();
        let store = MemoryStore::default();
        let mut io = Script::new(&["https://example.com", "", "editor", "wp password"]);
        let (content, wordpress) = setup(&mut io, &store)
            .new_config(Uses::WordPress, Some(&old))
            .unwrap();
        assert!(wordpress.is_some());
        let config: crate::config::McpConfig = toml::from_str(&content).unwrap();
        assert!(config.database.is_none(), "{content}");
        assert!(!content.contains("allow_write"), "{content}");
        // ほかの設定は写す
        assert_eq!(config.plugins.len(), 1);
        assert!(io
            .shown
            .iter()
            .any(|s| s.contains("leaves out [database] of the previous one")));

        // 両方なら、写す
        let mut io = Script::new(&["https://example.com", "", ""]);
        let (content, _) = setup(&mut io, &store)
            .new_config(Uses::Both, Some(&old))
            .unwrap();
        let config: crate::config::McpConfig = toml::from_str(&content).unwrap();
        assert!(config.database.is_some(), "{content}");
    }

    /// 決めた質問の前に、別のところでの変更（資格情報ストア・設定ファイル）を
    /// 1回だけ起こす（#779）
    struct Hooked<'a> {
        script: Script,
        on: &'static str,
        hook: Option<Box<dyn FnOnce() + 'a>>,
    }

    impl<'a> Hooked<'a> {
        fn new(answers: &[&str], on: &'static str, hook: impl FnOnce() + 'a) -> Self {
            Self {
                script: Script::new(answers),
                on,
                hook: Some(Box::new(hook)),
            }
        }
    }

    impl Prompt for Hooked<'_> {
        fn ask(&mut self, question: &str) -> io::Result<String> {
            if question.contains(self.on) {
                if let Some(hook) = self.hook.take() {
                    hook();
                }
            }
            self.script.ask(question)
        }
        fn ask_hidden(&mut self, question: &str) -> io::Result<Zeroizing<String>> {
            self.ask(question).map(Zeroizing::new)
        }
        fn say(&mut self, text: &str) {
            self.script.say(text);
        }
    }

    /// `database_step`の答え（新しい項目`app@db.example.com`）
    const DATABASE_ANSWERS: [&str; 11] = [
        "y",              // データベースも使う
        "",               // postgresql
        "db.example.com", // ホスト
        "",               // 5432
        "app",            // データベース名
        "reader",         // ユーザー名
        "s3cret",         // パスワード
        "",               // 項目の名前: app@db.example.com
        "",               // ssl_mode: verify-full
        "",               // CAのファイル無し
        "",               // 書き込みは許さない
    ];

    fn database_credentials(password: &str) -> DatabaseKeyringCredentials {
        DatabaseKeyringCredentials {
            host: "db.example.com".to_string(),
            port: 5432,
            username: "reader".to_string(),
            password: Zeroizing::new(password.to_string()),
        }
    }

    fn database_password(store: &MemoryStore) -> String {
        crate::security::keyring_store::load_database_credentials(
            store,
            "app@db.example.com",
            "db.example.com",
            5432,
            "reader",
        )
        .unwrap()
        .password
        .to_string()
    }

    /// 質問の間に`[database]`が足されたら、書き足さずに止める（重複した
    /// `[database]`で壊さない）。新しく入れたパスワードは消すものに残り、
    /// 終わるときに消える（#779）
    #[test]
    fn test_database_step_stops_when_the_config_file_changed() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let changed = format!(
            "{WORDPRESS_ONLY_CONFIG}\n[database]\nengine = \"postgresql\"\ndatabase = \"other\"\nusername = \"u\"\n"
        );
        let store = MemoryStore::default();
        let mut io = Hooked::new(&DATABASE_ANSWERS, "TLS", || {
            std::fs::write(&path, &changed).unwrap()
        });
        let mut s = database_setup(&mut io, &store, &path);
        let unwritten = s.unwritten_entries.clone();
        let err = s.database_step().unwrap_err().to_string();
        assert!(
            err.contains("the config file was changed while mcp-rs init was asking"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
        assert_eq!(
            *unwritten.lock(),
            [("app@db.example.com".to_string(), CredentialKind::Database)]
        );
        let mut said = Vec::new();
        delete_unwritten_entries(&store, std::mem::take(&mut *unwritten.lock()), |line| {
            said.push(line.to_string())
        });
        assert_eq!(database_entry(&store, "app@db.example.com").unwrap(), None);
        assert!(said[0].contains("Deleted the credentials named 'app@db.example.com'"));
    }

    /// 設定ファイルを置き換えると答えた後、質問の間にほかで編集・作成・
    /// 削除されたら、書かずに止める（#785）
    #[test]
    fn test_new_config_is_not_written_over_changes_made_while_asking() {
        let error = |result: io::Result<Option<PathBuf>>| result.unwrap_err().to_string();
        let (dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let before = read_config_state(&path).unwrap();

        // 変わっていなければ書き、前のファイルを控えに残す
        let backup = write_config_file_if_unchanged(
            &path,
            "[server]
",
            &before,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[server]
"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            WORDPRESS_ONLY_CONFIG
        );

        // 質問の間に編集された
        let before = read_config_state(&path).unwrap();
        std::fs::write(
            &path,
            "[server]
log_level = \"warn\"
",
        )
        .unwrap();
        let err = error(write_config_file_if_unchanged(&path, "new", &before));
        assert!(
            err.contains("changed while mcp-rs init was asking"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[server]
log_level = \"warn\"
"
        );

        // 質問の間に消された
        let before = read_config_state(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        error(write_config_file_if_unchanged(&path, "new", &before));
        assert!(!path.exists());

        // 無かったファイルが、質問の間に作られた
        let created = dir.path().join("created.toml");
        let before = read_config_state(&created).unwrap();
        assert_eq!(before, None);
        std::fs::write(&created, "mine").unwrap();
        error(write_config_file_if_unchanged(&created, "new", &before));
        assert_eq!(std::fs::read_to_string(&created).unwrap(), "mine");

        // 無いままなら、新しく書く（控えは無い）
        let fresh = dir.path().join("fresh.toml");
        let before = read_config_state(&fresh).unwrap();
        assert_eq!(
            write_config_file_if_unchanged(&fresh, "new", &before).unwrap(),
            None
        );
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "new");
    }

    /// 書けた新しい項目は、消すものから外れる（#779）
    #[test]
    fn test_database_step_keeps_the_written_entry() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&DATABASE_ANSWERS);
        let mut s = database_setup(&mut io, &store, &path);
        let unwritten = s.unwritten_entries.clone();
        s.database_step().unwrap();
        assert!(unwritten.lock().is_empty());
        assert!(s.replaced_entries.is_empty());
        assert_eq!(database_password(&store), "s3cret");
    }

    /// 置き換えたデータベースの項目は、設定ファイルに書けずに終わったら、
    /// 前の中身に戻す（#779）
    #[test]
    fn test_replaced_database_entry_is_restored() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        store_database_credentials(&store, "app@db.example.com", &database_credentials("old"))
            .unwrap();
        let mut answers = DATABASE_ANSWERS.to_vec();
        answers.insert(8, "y"); // 置き換える
        let mut io = Hooked::new(&answers, "TLS", || {
            std::fs::write(&path, format!("{WORDPRESS_ONLY_CONFIG}# changed\n")).unwrap()
        });
        let mut s = database_setup(&mut io, &store, &path);
        assert!(s.database_step().is_err());
        assert_eq!(database_password(&store), "s3cret");
        assert!(s.unwritten_entries.lock().is_empty());
        s.restore_replaced_entries();
        drop(s);
        assert_eq!(database_password(&store), "old");
        assert!(io
            .script
            .shown
            .iter()
            .any(|line| line
                .contains("Restored the previous credentials named 'app@db.example.com'")));
    }

    /// データベースの項目を戻せない・消せないときは、`database-keyring`で
    /// 直すように知らせる（#779）
    #[test]
    fn test_database_entries_point_to_database_keyring() {
        let mut said = Vec::new();
        delete_unwritten_entries(
            &BrokenStore,
            vec![("app-db".to_string(), CredentialKind::Database)],
            |line| said.push(line.to_string()),
        );
        restore_entries(
            &BrokenStore,
            vec![(
                "app-db".to_string(),
                Zeroizing::new("old".to_string()),
                CredentialKind::Database,
            )],
            |line| said.push(line.to_string()),
        );
        assert!(
            said[0].contains("mcp-rs database-keyring delete app-db"),
            "{said:?}"
        );
        assert!(
            said[1].contains("mcp-rs database-keyring set app-db"),
            "{said:?}"
        );
    }

    /// 新しい名前として選んだ項目が、保存の前に別のところで作られていたら、
    /// 上書きせずに止める（#779）
    #[test]
    fn test_database_entry_created_meanwhile_is_not_overwritten() {
        let (_dir, path) = config_in_temp(WORDPRESS_ONLY_CONFIG);
        let store = MemoryStore::default();
        let mut io = Hooked::new(&DATABASE_ANSWERS, "TLS", || {
            store_database_credentials(
                &store,
                "app@db.example.com",
                &database_credentials("theirs"),
            )
            .unwrap()
        });
        let mut s = database_setup(&mut io, &store, &path);
        let err = s.database_step().unwrap_err().to_string();
        assert!(
            err.contains("was created in the OS credential store"),
            "{err}"
        );
        assert!(s.unwritten_entries.lock().is_empty());
        assert!(s.replaced_entries.is_empty());
        drop(s);
        assert_eq!(database_password(&store), "theirs");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            WORDPRESS_ONLY_CONFIG
        );
    }

    /// 資格情報を消せなければ、消すものの一覧に残す（#779）
    #[test]
    fn test_new_entry_stays_listed_when_it_cannot_be_deleted() {
        let store = BrokenStore;
        let mut io = Script::new(&[]);
        let mut s = setup(&mut io, &store);
        s.new_entries.push("shop".to_string());
        s.unwritten_entries.push("shop", CredentialKind::WordPress);
        assert!(s.forget_new_entry("shop").is_err());
        assert_eq!(s.new_entries, ["shop"]);
        assert!(s.unwritten_entries.contains("shop"));
    }

    /// 重複する登録を消すかは、質問ごとに読み直した設定ファイルで決める
    /// （#779。質問の間に手で消したサイトは、足したサイトとみなさない）
    #[test]
    fn test_duplicates_use_the_config_file_read_for_each_question() {
        let dir = tempfile::tempdir().unwrap();
        let mut others = Vec::new();
        for name in ["a", "b"] {
            let path = dir.path().join(format!("{name}.toml"));
            std::fs::write(
                &path,
                "[handlers.wordpress]\nenabled = true\nurl = \"https://shop.example.com\"\nkeyring = \"shop\"\n",
            )
            .unwrap();
            others.push(OtherServer {
                name: format!("mcp-rs-{name}"),
                config: Some(path.display().to_string()),
                env_config: None,
            });
        }
        let store = MemoryStore::default();
        let mut script = Script::new(&[]);
        let mut s = setup(&mut script, &store);
        write_new_sites(&mut s, dir.path(), &["https://shop.example.com"]);
        let new_path = s.config_path.clone();
        drop(s);
        // 最初の質問の前（その登録の判定に使う設定を読んだ後）に、サイトを消す
        let mut io = Hooked::new(&["", ""], "mcp-rs-a", || {
            std::fs::write(&new_path, "[handlers.wordpress]\nenabled = true\n").unwrap()
        });
        let mut s = setup(&mut io, &store);
        s.config_path = new_path.clone();
        let remove = s
            .choose_duplicates_to_remove("Claude Desktop", &others, &launch())
            .unwrap();
        assert_eq!(remove, ["mcp-rs-a"]);
    }
}
