//! `mcp-rs plugin`: 設定ファイルの`[[plugins]]`を一覧・有効・無効・削除する、
//! MCPの公式のレジストリ（MCP Registry）からプラグインを探す（#616）
//!
//! - `list`: `[[plugins]]`の名前・有効か・動かし方（子プロセス・コンテナ・
//!   Kubernetes）・イメージまたはコマンド
//! - `enable <名前>`・`disable <名前>`: `enabled`を書き換える
//! - `remove <名前>`: その`[[plugins]]`（`[plugins.container]`等も）を消す
//! - `search <語>...`: レジストリから探す。設定ファイルには触れない
//! - `add <サーバーの名前>`: レジストリのサーバーを`[[plugins]]`に書き足す
//!   （`crate::plugin_add`）
//! - `ui`: 一覧・有効・無効・削除を、手元のブラウザの画面でする
//!   （`crate::plugin_ui`）
//! - `keyring ...`: プラグインの環境変数を資格情報ストアに入れる
//!   （`crate::plugin_keyring`）
//!
//! 書き換えは`mcp-rs init`と同じく、前のファイルを控えに残し、一時
//! ファイルを経て置き換える。コメント等は残す（`toml_edit`）。プラグインは
//! mcp-rsの起動のときに読むので、変えた後は再起動が要る。

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;

use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::plugin_trust::PluginTrust;

/// サブコマンドの名前
pub const SUBCOMMAND: &str = "plugin";

/// MCPの公式のレジストリ
pub const DEFAULT_REGISTRY: &str = "https://registry.modelcontextprotocol.io";

/// `search`の既定の件数
const DEFAULT_LIMIT: u32 = 10;
/// `search`の件数の上限（レジストリの上限と同じ）
const MAX_LIMIT: u32 = 100;
/// レジストリを待つ時間
const TIMEOUT: Duration = Duration::from_secs(15);
/// レジストリの応答の本文の上限
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// `search`で表示する説明の長さの上限（文字）
const MAX_DESCRIPTION_CHARS: usize = 200;

const HELP: &str = "Usage: mcp-rs plugin list [--config <path>]
       mcp-rs plugin enable <name> [--config <path>]
       mcp-rs plugin disable <name> [--config <path>]
       mcp-rs plugin remove <name> [--config <path>]
       mcp-rs plugin search <words>... [--limit <n>] [--registry <url>]
       mcp-rs plugin add <server name> [--name <name>] [--config <path>] [--registry <url>]
       mcp-rs plugin ui [--config <path>] [--no-open] [--registry <url>]
       mcp-rs plugin keyring set|show|delete <name> (see mcp-rs plugin keyring --help)

Manages the plugins ([[plugins]]) in the config file, and searches the MCP
Registry for MCP servers to use as plugins.

  list     Shows each plugin: its name, whether it is enabled, its trust level
           (official, community or unverified; unverified unless the signed
           trust list says otherwise), how it runs (process, container or
           kubernetes) and its image or command
  enable   Sets enabled = true in the plugin's [[plugins]]
  disable  Sets enabled = false in the plugin's [[plugins]]
  remove   Removes the plugin's [[plugins]] (with [plugins.container] and the
           other tables under it)
  search   Searches the MCP Registry, and shows how each server can be run.
           It does not change the config file
  add      Adds a server from the MCP Registry (its name as search shows it)
           as [[plugins]]. A server with a Docker image runs in a container,
           with the image pinned by its digest (found with docker buildx
           imagetools inspect) and network access only to the hosts you
           enter. An npm or PyPI server runs as a process, without
           isolation, only after you confirm it. Asks for the server's
           settings; secret values go to the OS credential store (keyring),
           not to the config file
  ui       Opens a page in your browser (on 127.0.0.1 only) that lists the
           plugins, enables, disables or removes them, and searches the MCP
           Registry and adds servers (asking the same questions as add),
           until you press Ctrl+C. The address it prints works once
  keyring  Keeps the plugin's environment variables (API keys, tokens) in
           the OS credential store, for keyring = \"<name>\" in [[plugins]]

add, enable, disable and remove keep a backup copy of the config file, and
keep comments. A running mcp-rs applies the change within a few seconds (with
[server] reload_plugins = false, restart mcp-rs or the AI client that starts
it).

Anyone can publish to the MCP Registry, and mcp-rs does not check what is
there. A plugin runs someone else's program: prefer running it in a container
([plugins.container]).

Options:
  --config <path>   Config file to read and change. Without it, the file in
                    MCP_RS_CONFIG, or ~/.config/mcp-rs/config.toml
  --limit <n>       Number of servers to show (search only; 1 to 100, default 10)
  --no-open         Print the page's address without opening the browser (ui
                    only)
  --name <name>     Plugin name (add only; default: the last part of the
                    server name, such as github-mcp-server)
  --registry <url>  Registry to use (search, add and ui; default
                    https://registry.modelcontextprotocol.io)
  -h, --help        Print this help and exit";

/// 引数が求めること
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    List,
    Change(Change, String),
    Search {
        query: String,
        limit: u32,
        registry: String,
    },
    Add {
        server: String,
        name: Option<String>,
        registry: String,
    },
    Ui {
        open: bool,
        registry: String,
    },
}

/// `[[plugins]]`に加える変更
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Enable,
    Disable,
    Remove,
}

impl Change {
    fn command(self) -> &'static str {
        match self {
            Change::Enable => "enable",
            Change::Disable => "disable",
            Change::Remove => "remove",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    action: Action,
    config: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let usage = format!("See `mcp-rs {SUBCOMMAND} --help`.");
    let mut rest = args.iter();
    let action = match rest.next().map(String::as_str) {
        None => {
            return Err(format!(
                "{SUBCOMMAND} needs list, enable, disable, remove, search, add, ui or keyring. {usage}"
            ))
        }
        Some("-h" | "--help") => {
            return Ok(Args {
                action: Action::Help,
                config: None,
            })
        }
        Some(action @ ("list" | "enable" | "disable" | "remove" | "search" | "add" | "ui")) => {
            action
        }
        Some(other) => {
            return Err(format!(
                "unknown action '{other}' (use list, enable, disable, remove, search, add, ui or keyring). {usage}"
            ))
        }
    };
    let search = action == "search";
    let add = action == "add";
    let mut config = None;
    let mut name = None;
    let mut registry = None;
    let mut open = true;
    let mut limit = None;
    let mut words = Vec::new();
    while let Some(arg) = rest.next() {
        // `--`より後ろは、`-`で始まっても名前・語（`-demo`という名前の
        // プラグインのため。PR #832のレビュー）
        if arg == "--" {
            words.extend(rest.by_ref().map(|word| word.trim().to_string()));
            break;
        }
        let (option, inline) = match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| match inline.clone().or_else(|| rest.next().cloned()) {
            Some(value) => Ok(value),
            None => Err(format!("{name} needs a value. {usage}")),
        };
        match option {
            "-h" | "--help" => {
                return Ok(Args {
                    action: Action::Help,
                    config: None,
                })
            }
            "--config" if !search => config = Some(value("--config")?),
            "--registry" if search || add || action == "ui" => {
                registry = Some(value("--registry")?)
            }
            "--name" if add => name = Some(value("--name")?.trim().to_string()),
            "--no-open" if action == "ui" && inline.is_none() => open = false,
            "--limit" if search => {
                let text = value("--limit")?;
                limit = Some(
                    text.trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (1..=MAX_LIMIT).contains(n))
                        .ok_or_else(|| {
                            format!("--limit must be a number from 1 to {MAX_LIMIT}. {usage}")
                        })?,
                );
            }
            _ if option.starts_with('-') => {
                return Err(format!(
                    "{SUBCOMMAND} {action} does not take {option}. {usage}"
                ))
            }
            _ => words.push(arg.trim().to_string()),
        }
    }
    words.retain(|word| !word.is_empty());
    let action = match action {
        "ui" => {
            if !words.is_empty() {
                return Err(format!("{SUBCOMMAND} ui takes no name. {usage}"));
            }
            Action::Ui {
                open,
                registry: registry.unwrap_or_else(|| DEFAULT_REGISTRY.to_string()),
            }
        }
        "list" => {
            if !words.is_empty() {
                return Err(format!("{SUBCOMMAND} list takes no name. {usage}"));
            }
            Action::List
        }
        "search" => {
            if words.is_empty() {
                return Err(format!(
                    "{SUBCOMMAND} search needs words to search for. {usage}"
                ));
            }
            Action::Search {
                query: words.join(" "),
                limit: limit.unwrap_or(DEFAULT_LIMIT),
                registry: registry.unwrap_or_else(|| DEFAULT_REGISTRY.to_string()),
            }
        }
        "add" => match words.as_slice() {
            [server] => Action::Add {
                server: server.clone(),
                name: name.filter(|name| !name.is_empty()),
                registry: registry.unwrap_or_else(|| DEFAULT_REGISTRY.to_string()),
            },
            [] => {
                return Err(format!(
                    "{SUBCOMMAND} add needs the name of a server in the registry (see {SUBCOMMAND} search). {usage}"
                ))
            }
            _ => return Err(format!("{SUBCOMMAND} add takes one server name. {usage}")),
        },
        _ => {
            let change = match action {
                "enable" => Change::Enable,
                "disable" => Change::Disable,
                _ => Change::Remove,
            };
            match words.as_slice() {
                [name] => Action::Change(change, name.clone()),
                [] => {
                    return Err(format!(
                        "{SUBCOMMAND} {action} needs a plugin name. {usage}"
                    ))
                }
                _ => {
                    return Err(format!(
                        "{SUBCOMMAND} {action} takes one plugin name. {usage}"
                    ))
                }
            }
        }
    };
    Ok(Args { action, config })
}

/// サブコマンドを実行する。`args`は、サブコマンドの名前より後ろの引数
pub async fn run(args: &[String]) -> Result<(), String> {
    // `keyring`は、プラグインの環境変数を資格情報ストアに入れる（#616）
    if args.first().map(String::as_str) == Some("keyring") {
        return crate::plugin_keyring::run(&args[1..]);
    }
    let args = parse(args)?;
    match args.action {
        Action::Help => println!("{HELP}"),
        Action::List => {
            let path = config_path(args.config)?;
            let content = read_config(&path)?;
            print!("{}", list_text(&path, &content)?);
        }
        Action::Change(change, name) => {
            let path = config_path(args.config)?;
            let content = read_config(&path)?;
            println!("{}", apply_change(&path, &content, change, &name)?);
        }
        Action::Search {
            query,
            limit,
            registry,
        } => {
            let answer = search(&registry, &query, limit).await?;
            print!("{}", search_text(&answer, &query));
        }
        Action::Ui { open, registry } => {
            let path = config_path(args.config)?;
            crate::plugin_ui::run(path, open, registry).await?;
        }
        Action::Add {
            server,
            name,
            registry,
        } => {
            if !std::io::stdin().is_terminal() {
                return Err(format!(
                    "{SUBCOMMAND} add asks questions, so run it in a terminal"
                ));
            }
            let path = config_path(args.config)?;
            // 設定ファイルが無い等は、レジストリに問い合わせる前に知らせる
            read_config(&path)?;
            let found = fetch_server(&registry, &server).await?;
            let plugin = match name {
                Some(name) => name,
                None => crate::plugin_add::default_plugin_name(&server),
            };
            crate::plugin_add::add(
                &mut crate::init::Terminal,
                &crate::security::keyring_store::OsKeyring,
                &crate::plugin_add::RealHost,
                &found,
                &plugin,
                &path,
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// 使う設定ファイル。`--config`、無ければ`MCP_RS_CONFIG`、無ければ既定の場所
pub(crate) fn config_path(config: Option<String>) -> Result<PathBuf, String> {
    let path = config
        .or_else(|| {
            crate::config::config_path_from_env(
                std::env::var(crate::config::CONFIG_ENV_VAR).ok().as_deref(),
            )
        })
        .map(|path| crate::config::expand_config_path(&path))
        .or_else(crate::config::user_config_path)
        .ok_or("cannot find your home folder: pass the config file with --config <path>")?;
    std::path::absolute(&path).map_err(|e| format!("cannot use {path}: {e}"))
}

pub(crate) fn read_config(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!(
            "there is no config file at {} (create one with mcp-rs init, or pass another with --config <path>)",
            path.display()
        ),
        _ => format!("cannot read {}: {e}", path.display()),
    })
}

pub(crate) fn parse_document(content: &str) -> Result<DocumentMut, String> {
    content
        .parse::<DocumentMut>()
        .map_err(|e| describe_toml_error(&e, content))
}

/// TOMLの誤り。誤りの行（パスワード等が入りうる）は出さず、行と列と、
/// 値を伏せた理由だけにする（`config::describe_toml_error`と同じ。PR #832のレビュー）
fn describe_toml_error(error: &toml_edit::TomlError, content: &str) -> String {
    let reason = crate::config::redact_config_error(error.message().trim());
    match error.span() {
        Some(span) => {
            let before = &content[..span.start.min(content.len())];
            let line = before.matches('\n').count() + 1;
            let column = before
                .rsplit('\n')
                .next()
                .map_or(0, |text| text.chars().count())
                + 1;
            format!("the config file is not valid TOML (line {line}, column {column}): {reason}")
        }
        None => format!("the config file is not valid TOML: {reason}"),
    }
}

/// `[[plugins]]`の1つ（一覧に使う分）
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct PluginSummary {
    name: String,
    /// `name`が書いてあるか。無ければ`name`は`(no name)`と出すだけで、
    /// 画面からは操作させない（PR #847のレビュー）
    named: bool,
    enabled: bool,
    /// 信頼度（#844。`official`・`community`・`unverified`）
    trust: &'static str,
    runs_in: &'static str,
    what: String,
}

/// `[[plugins]]`の要素。`plugins = [{ ... }]`（インラインのテーブル）も扱う。
/// テーブルでない要素は`None`（数を数えるため、飛ばさない）
pub(crate) fn plugin_entries(
    document: &DocumentMut,
) -> Result<Vec<Option<&dyn TableLike>>, String> {
    match document.get("plugins") {
        None => Ok(Vec::new()),
        Some(Item::ArrayOfTables(tables)) => Ok(tables
            .iter()
            .map(|table| Some(table as &dyn TableLike))
            .collect()),
        Some(Item::Value(Value::Array(array))) => Ok(array
            .iter()
            .map(|value| value.as_inline_table().map(|t| t as &dyn TableLike))
            .collect()),
        Some(Item::Table(_)) => Err(
            "the config file has [plugins] (a table, from v0.18.1 and earlier), which mcp-rs ignores. Remove it with mcp-rs config migrate --config <path of this config file>, then write each plugin as [[plugins]]"
                .to_string(),
        ),
        Some(_) => Err("plugins in the config file is not a list of [[plugins]]".to_string()),
    }
}

fn string_of<'a>(table: &'a dyn TableLike, key: &str) -> Option<&'a str> {
    table.get(key).and_then(Item::as_str)
}

/// `[[plugins]]`の1つの信頼度（#844）。起動のときと同じく読み、相対パスを
/// 設定ファイルのフォルダ`base`からのパスにして決める。読めないものは未検証
fn trust_of(table: &dyn TableLike, base: Option<&Path>) -> PluginTrust {
    match plugin_config_of(table) {
        Some(mut config) => {
            config.resolve_paths(base);
            PluginTrust::of_config(&config)
        }
        None => PluginTrust::Unverified,
    }
}

/// `[[plugins]]`の1つを、起動のときと同じ`PluginConfig`として読む。
/// `[plugins.container]`等の子のテーブルも含める（`Table`の`to_string`は
/// 子のテーブルを書かないので、文書にしてから書く。PR #939のレビュー）
fn plugin_config_of(table: &dyn TableLike) -> Option<crate::config::PluginConfig> {
    let mut owned = toml_edit::Table::new();
    for (key, item) in table.iter() {
        owned.insert(key, item.clone());
    }
    let document = DocumentMut::from(owned);
    toml::from_str(&document.to_string()).ok()
}

fn summarize(table: &dyn TableLike, base: Option<&Path>) -> PluginSummary {
    let named = string_of(table, "name").is_some();
    let name = string_of(table, "name").unwrap_or("(no name)").to_string();
    let enabled = table.get("enabled").and_then(Item::as_bool).unwrap_or(true);
    let nested = |key: &str| table.get(key).and_then(Item::as_table_like);
    let with_network = |runtime: &dyn TableLike| {
        let image = string_of(runtime, "image").unwrap_or("(no image)");
        let network = string_of(runtime, "network").unwrap_or("none");
        format!("{image} (network: {network})")
    };
    let trust = trust_of(table, base).label();
    let (runs_in, what) = if let Some(container) = nested("container") {
        ("container", with_network(container))
    } else if let Some(kubernetes) = nested("kubernetes") {
        ("kubernetes", with_network(kubernetes))
    } else {
        // 引数は出さず、数だけ示す。トークン等を引数に書いていると、端末や
        // その記録に移るため（PR #832のレビュー）
        let command = string_of(table, "command").unwrap_or("(no command)");
        let count = table
            .get("args")
            .and_then(Item::as_array)
            .map_or(0, |args| args.len());
        let what = match count {
            0 => command.to_string(),
            1 => format!("{command} (+1 argument)"),
            n => format!("{command} (+{n} arguments)"),
        };
        ("process", what)
    };
    PluginSummary {
        name,
        named,
        enabled,
        trust,
        runs_in,
        what,
    }
}

/// 設定ファイルの中身の、`[[plugins]]`ごとの要約（`list`と`ui`で使う）。
/// `path`は設定ファイルのパス（相対パスの`command`を、そのフォルダからにする）
pub(crate) fn plugin_summaries(content: &str, path: &Path) -> Result<Vec<PluginSummary>, String> {
    let document = parse_document(content)?;
    let base = path.parent();
    Ok(plugin_entries(&document)?
        .into_iter()
        .flatten()
        .map(|table| summarize(table, base))
        .collect())
}

/// `list`の表示
fn list_text(path: &Path, content: &str) -> Result<String, String> {
    let plugins = plugin_summaries(content, path)?;
    if plugins.is_empty() {
        return Ok(format!(
            "There are no plugins in {}. To add one, see `mcp-rs {SUBCOMMAND} search` and the docs (Plugins).\n",
            printable(&path.display().to_string())
        ));
    }
    let rows: Vec<[String; 5]> = plugins
        .iter()
        .map(|plugin| {
            [
                printable(&plugin.name),
                if plugin.enabled {
                    "enabled"
                } else {
                    "disabled"
                }
                .to_string(),
                plugin.trust.to_string(),
                plugin.runs_in.to_string(),
                printable(&plugin.what),
            ]
        })
        .collect();
    let header = ["NAME", "STATE", "TRUST", "RUNS IN", "IMAGE OR COMMAND"].map(str::to_string);
    let mut widths = [0usize; 4];
    for row in std::iter::once(&header).chain(&rows) {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = format!("Plugins in {}:\n\n", printable(&path.display().to_string()));
    for row in std::iter::once(&header).chain(&rows) {
        let mut line = String::new();
        for (width, cell) in widths.iter().zip(row) {
            line.push_str(&format!("{cell:<width$}  "));
        }
        line.push_str(&row[4]);
        text.push_str(line.trim_end());
        text.push('\n');
    }
    // 信頼度の意味（#844）
    if plugins
        .iter()
        .any(|plugin| plugin.trust == PluginTrust::Unverified.label())
    {
        text.push_str(
            "\nunverified: mcp-rs has not checked who made the plugin or what it does. Prefer running it in a container.\n",
        );
    }
    Ok(text)
}

/// `name`の`[[plugins]]`の位置
pub(crate) fn find_plugin(document: &DocumentMut, name: &str) -> Result<usize, String> {
    let entries = plugin_entries(document)?;
    let names: Vec<&str> = entries
        .iter()
        .flatten()
        .filter_map(|table| string_of(*table, "name"))
        .collect();
    let found: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, table)| table.is_some_and(|table| string_of(table, "name") == Some(name)))
        .map(|(index, _)| index)
        .collect();
    match found.as_slice() {
        [index] => Ok(*index),
        [] if names.is_empty() => Err(format!(
            "there is no plugin '{}': the config file has no plugins",
            printable(name)
        )),
        [] => Err(format!(
            "there is no plugin '{}' (the plugins are: {})",
            printable(name),
            printable(&names.join(", "))
        )),
        _ => Err(format!(
            "the config file has more than one plugin named '{}'. Fix it by hand (mcp-rs does not start with it)",
            printable(name)
        )),
    }
}

/// `enabled`を`value`にする。前からその値なら`false`。値の前後のコメントは残す
fn set_enabled(table: &mut dyn TableLike, value: bool) -> bool {
    let current = table.get("enabled").and_then(Item::as_bool).unwrap_or(true);
    if current == value {
        return false;
    }
    match table.get_mut("enabled").and_then(Item::as_value_mut) {
        Some(existing) => {
            let decor = existing.decor().clone();
            *existing = Value::from(value);
            *existing.decor_mut() = decor;
        }
        None => {
            table.insert("enabled", toml_edit::value(value));
        }
    }
    true
}

/// `content`に`change`を加えた中身。変える必要がなければ`None`
fn edit(content: &str, change: Change, name: &str) -> Result<Option<String>, String> {
    let mut document = parse_document(content)?;
    let index = find_plugin(&document, name)?;
    let plugins = document
        .get_mut("plugins")
        .ok_or("the config file has no plugins")?;
    let changed = match (change, plugins) {
        (Change::Remove, Item::ArrayOfTables(tables)) => {
            tables.remove(index);
            true
        }
        (Change::Remove, Item::Value(Value::Array(array))) => {
            array.remove(index);
            true
        }
        (_, Item::ArrayOfTables(tables)) => {
            let table = tables.get_mut(index).ok_or("the plugin was not found")?;
            set_enabled(table, change == Change::Enable)
        }
        (_, Item::Value(Value::Array(array))) => {
            let table = array
                .get_mut(index)
                .and_then(Value::as_inline_table_mut)
                .ok_or("the plugin was not found")?;
            set_enabled(table, change == Change::Enable)
        }
        _ => return Err("plugins in the config file is not a list of [[plugins]]".to_string()),
    };
    if !changed {
        return Ok(None);
    }
    if document
        .get("plugins")
        .is_some_and(|plugins| match plugins {
            Item::ArrayOfTables(tables) => tables.is_empty(),
            Item::Value(Value::Array(array)) => array.is_empty(),
            _ => false,
        })
    {
        document.remove("plugins");
    }
    Ok(Some(document.to_string()))
}

/// 変更を設定ファイルに書き、何をしたかを返す
pub(crate) fn apply_change(
    path: &Path,
    content: &str,
    change: Change,
    name: &str,
) -> Result<String, String> {
    let shown = printable(name);
    let Some(updated) = edit(content, change, name)? else {
        let state = if change == Change::Enable {
            "enabled"
        } else {
            "disabled"
        };
        return Ok(format!(
            "The plugin '{shown}' is already {state}. Nothing was changed."
        ));
    };
    let command = format!("{SUBCOMMAND} {}", change.command());
    // 読んだ後に、ほかで設定ファイルが変わっていれば、古い中身から作った
    // ものを書かない（変わった分が失われる）。確かめてから書き終わるまで
    // ロックし、同時に動いたほかのmcp-rsのコマンドが、その間に書かない
    // ようにする（PR #832のレビュー）
    let lock = crate::init::lock_config(path).map_err(|e| e.to_string())?;
    crate::init::check_unchanged(path, content, &command).map_err(|e| e.to_string())?;
    let backup = crate::init::make_backup(path, true)
        .map_err(|e| format!("cannot keep a backup copy of {}: {e}", path.display()))?;
    crate::init::write_atomically(path, &updated, true)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    drop(lock);
    let done = match change {
        Change::Enable => "Enabled",
        Change::Disable => "Disabled",
        Change::Remove => "Removed",
    };
    Ok(format!(
        "{done} the plugin '{shown}' {} {} (kept the previous file as {}). A running mcp-rs applies this within a few seconds (with [server] reload_plugins = false, restart mcp-rs or the AI client that starts it).",
        if change == Change::Remove { "from" } else { "in" },
        path.display(),
        backup.display()
    ))
}

/// 端末に出せる形にする。制御文字（端末を操作するエスケープ等）は`?`に
/// 換える。レジストリの中身は誰でも書けるため
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// レジストリのURL。HTTPSだけ（手元のアドレスだけHTTPも可。試すため）
fn registry_url(registry: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(registry.trim())
        .map_err(|e| format!("--registry is not a URL: {e}"))?;
    let local = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    // ユーザー名・パスワードの付いたURLは使わない。HTTPでは平文で送られ、
    // レジストリは認証を求めない（PR #845のレビュー）
    if !url.username().is_empty() || url.password().is_some() {
        return Err("--registry must not contain a user name or password".to_string());
    }
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => return Err("--registry must be an https:// URL".to_string()),
    }
    let mut url = url;
    let path = format!("{}/v0/servers", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    Ok(url)
}

/// レジストリに問い合わせ、応答のJSONを返す
pub(crate) async fn search(
    registry: &str,
    query: &str,
    limit: u32,
) -> Result<serde_json::Value, String> {
    let url = registry_url(registry)?;
    get_json(
        url,
        &[
            ("search", query),
            ("limit", &limit.to_string()),
            ("version", "latest"),
        ],
    )
    .await
    .map_err(|e| e.1)
}

/// レジストリの、`name`という名前のサーバー（最新の版）
pub(crate) async fn fetch_server(registry: &str, name: &str) -> Result<serde_json::Value, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
        return Err("the server name is not usable".to_string());
    }
    let mut url = registry_url(registry)?;
    url.path_segments_mut()
        .map_err(|_| "--registry is not a usable URL".to_string())?
        .push(name)
        .push("versions")
        .push("latest");
    let answer = match get_json(url, &[]).await {
        Ok(answer) => answer,
        Err((Some(404), _)) => {
            return Err(format!(
                "the registry has no server named '{}'. Use the name as `mcp-rs {SUBCOMMAND} search` shows it",
                printable(name)
            ))
        }
        Err((_, e)) => return Err(e),
    };
    let server = answer.get("server").cloned().unwrap_or(answer);
    // 名前の違うサーバーを入れない
    if server.get("name").and_then(|n| n.as_str()) != Some(name) {
        return Err(format!(
            "the registry did not answer with the server '{}'",
            printable(name)
        ));
    }
    Ok(server)
}

/// レジストリにGETで問い合わせ、応答のJSONを返す。失敗は、HTTPの状態
/// （あれば）と、知らせる文
async fn get_json(
    url: reqwest::Url,
    query: &[(&str, &str)],
) -> Result<serde_json::Value, (Option<u16>, String)> {
    let host = url.host_str().unwrap_or("the registry").to_string();
    let fail = |e: String| (None, e);
    // リダイレクトには従わない。従うと、https://の確認を経ずにhttp://等へ
    // 移りうる（PR #832のレビュー）
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| fail(e.to_string()))?;
    let mut request = client.get(url);
    if !query.is_empty() {
        request = request.query(query);
    }
    let response = request
        .header(
            reqwest::header::USER_AGENT,
            concat!("mcp-rs/", env!("CARGO_PKG_VERSION")),
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await;
    let mut response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            return Err((
                Some(response.status().as_u16()),
                format!("{host} answered {}", response.status()),
            ))
        }
        Err(e) if e.is_timeout() => {
            return Err(fail(format!(
                "{host} did not answer within {} seconds",
                TIMEOUT.as_secs()
            )))
        }
        Err(_) => return Err(fail(format!("could not reach {host}"))),
    };
    let too_large = || fail(format!("the answer from {host} is too large"));
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY_BYTES as u64)
    {
        return Err(too_large());
    }
    // 全部を読んでから大きさを確かめるのではなく、読みながら上限で止める
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| fail(format!("could not read the answer from {host}")))?
    {
        if body.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| fail(format!("the answer from {host} is not JSON")))
}

/// 長い説明を切る
fn shorten(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let mut short: String = text.chars().take(max).collect();
    short.push('…');
    short
}

/// パッケージ1つの説明
fn package_line(package: &serde_json::Value) -> String {
    let text = |key: &str| package.get(key).and_then(|v| v.as_str()).unwrap_or("");
    let kind = text("registryType");
    let identifier = text("identifier");
    let version = text("version");
    let transport = package
        .get("transport")
        .and_then(|t| t.get("type"))
        .and_then(|t| t.as_str())
        .unwrap_or("stdio");
    let mut line = match kind {
        "oci" => format!("Docker image {identifier}"),
        "" => format!("package {identifier}"),
        other => format!("{other} {identifier}"),
    };
    if !version.is_empty() && !identifier.ends_with(version) {
        line.push_str(&format!(" {version}"));
    }
    let required: Vec<&str> = package
        .get("environmentVariables")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter(|v| v.get("isRequired").and_then(|r| r.as_bool()) == Some(true))
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
        .collect();
    if transport != "stdio" {
        line.push_str(&format!(
            " ({transport}: mcp-rs runs only stdio servers as plugins)"
        ));
    } else if kind == "oci" {
        line.push_str(" (can run in [plugins.container])");
    }
    if !required.is_empty() {
        line.push_str(&format!("; needs {}", required.join(", ")));
    }
    printable(&line)
}

/// `search`の答えの、画面（`plugin ui`）に出す形。文字は端末と同じく、
/// 制御文字を除き、説明は短くする
pub(crate) fn search_items(answer: &serde_json::Value) -> serde_json::Value {
    let servers: Vec<serde_json::Value> = answer
        .get("servers")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .map(|entry| entry.get("server").unwrap_or(entry))
        .map(|server| {
            let field = |key: &str| server.get(key).and_then(|v| v.as_str()).unwrap_or("");
            let packages: Vec<String> = server
                .get("packages")
                .and_then(|p| p.as_array())
                .into_iter()
                .flatten()
                .map(package_line)
                .collect();
            let remote_only = packages.is_empty()
                && server
                    .get("remotes")
                    .and_then(|r| r.as_array())
                    .is_some_and(|r| !r.is_empty());
            serde_json::json!({
                "name": printable(field("name")),
                "version": printable(field("version")),
                "description": printable(&shorten(field("description"), MAX_DESCRIPTION_CHARS)),
                "packages": packages,
                "remote_only": remote_only,
            })
        })
        .collect();
    let more = answer
        .get("metadata")
        .and_then(|m| m.get("nextCursor"))
        .and_then(|c| c.as_str())
        .is_some_and(|c| !c.is_empty());
    serde_json::json!({ "servers": servers, "more": more })
}

/// `search`の表示
fn search_text(answer: &serde_json::Value, query: &str) -> String {
    let servers: Vec<&serde_json::Value> = answer
        .get("servers")
        .and_then(|s| s.as_array())
        .into_iter()
        .flatten()
        .map(|entry| entry.get("server").unwrap_or(entry))
        .collect();
    if servers.is_empty() {
        return format!("No servers were found for '{}'.\n", printable(query));
    }
    let mut text = String::new();
    for server in &servers {
        let field = |key: &str| server.get(key).and_then(|v| v.as_str()).unwrap_or("");
        text.push_str(&printable(field("name")));
        if !field("version").is_empty() {
            text.push_str(&format!("  {}", printable(field("version"))));
        }
        text.push('\n');
        if !field("description").is_empty() {
            text.push_str(&format!(
                "    {}\n",
                printable(&shorten(field("description"), MAX_DESCRIPTION_CHARS))
            ));
        }
        let packages: Vec<&serde_json::Value> = server
            .get("packages")
            .and_then(|p| p.as_array())
            .into_iter()
            .flatten()
            .collect();
        for package in &packages {
            text.push_str(&format!("    {}\n", package_line(package)));
        }
        let remotes: Vec<String> = server
            .get("remotes")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("type").and_then(|t| t.as_str()))
            .map(printable)
            .collect();
        if packages.is_empty() && !remotes.is_empty() {
            text.push_str(&format!(
                "    remote only ({}): mcp-rs runs only stdio servers as plugins\n",
                remotes.join(", ")
            ));
        }
        text.push('\n');
    }
    if answer
        .get("metadata")
        .and_then(|m| m.get("nextCursor"))
        .and_then(|c| c.as_str())
        .is_some_and(|c| !c.is_empty())
    {
        text.push_str("There are more servers: use more words, or --limit.\n");
    }
    text.push_str(
        "Anyone can publish to the registry, and mcp-rs does not check these servers. A plugin runs someone else's program: prefer running it in a container. To use one, run mcp-rs plugin add <server name>, or add [[plugins]] to the config file by hand (see the docs, Plugins).\n",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 設定ファイルの`[[plugins]]`だけを読む（ほかの部分は試さない）
    #[derive(serde::Deserialize)]
    struct PluginsOnly {
        #[serde(default)]
        plugins: Vec<crate::config::PluginConfig>,
    }

    /// 信頼度を決める`PluginConfig`に、子のテーブル（`[plugins.container]`・
    /// `[plugins.env]`）も、インラインのテーブルと同じく入る（PR #939のレビュー）
    #[test]
    fn test_plugin_config_keeps_nested_tables() {
        let tables = "[[plugins]]
name = \"a\"
command = \"/bin/a\"
[plugins.env]
LD_PRELOAD = \"/tmp/x.so\"

[[plugins]]
name = \"b\"
[plugins.container]
image = \"ghcr.io/a/b:1\"
docker_command = \"podman\"
";
        let inline = "plugins = [
  { name = \"a\", command = \"/bin/a\", env = { LD_PRELOAD = \"/tmp/x.so\" } },
  { name = \"b\", container = { image = \"ghcr.io/a/b:1\", docker_command = \"podman\" } },
]
";
        for content in [tables, inline] {
            let document = parse_document(content).unwrap();
            let configs: Vec<_> = plugin_entries(&document)
                .unwrap()
                .into_iter()
                .flatten()
                .map(|table| plugin_config_of(table).unwrap())
                .collect();
            assert_eq!(configs[0].env["LD_PRELOAD"], "/tmp/x.so", "{content}");
            let container = configs[1].container.as_ref().expect(content);
            assert_eq!(container.image, "ghcr.io/a/b:1");
            assert_eq!(container.docker_command.as_deref(), Some("podman"));
        }
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_parse() {
        assert_eq!(parse(&strings(&["list"])).unwrap().action, Action::List);
        assert_eq!(
            parse(&strings(&["ui"])).unwrap().action,
            Action::Ui {
                open: true,
                registry: DEFAULT_REGISTRY.to_string()
            }
        );
        let ui = parse(&strings(&["ui", "--no-open", "--config", "a.toml"])).unwrap();
        assert_eq!(
            ui.action,
            Action::Ui {
                open: false,
                registry: DEFAULT_REGISTRY.to_string()
            }
        );
        assert_eq!(ui.config.as_deref(), Some("a.toml"));
        let args = parse(&strings(&["disable", "search", "--config", "a.toml"])).unwrap();
        assert_eq!(
            args.action,
            Action::Change(Change::Disable, "search".into())
        );
        assert_eq!(args.config.as_deref(), Some("a.toml"));
        assert_eq!(
            parse(&strings(&["remove", "--config=b.toml", "x"]))
                .unwrap()
                .config
                .as_deref(),
            Some("b.toml")
        );
        assert_eq!(
            parse(&strings(&["search", "file", "system", "--limit", "5"]))
                .unwrap()
                .action,
            Action::Search {
                query: "file system".into(),
                limit: 5,
                registry: DEFAULT_REGISTRY.into()
            }
        );
        assert_eq!(
            parse(&strings(&["disable", "--config", "a", "--", "-demo"]))
                .unwrap()
                .action,
            Action::Change(Change::Disable, "-demo".into())
        );
        assert_eq!(
            parse(&strings(&["search", "--", "--x", "y"]))
                .unwrap()
                .action,
            Action::Search {
                query: "--x y".into(),
                limit: DEFAULT_LIMIT,
                registry: DEFAULT_REGISTRY.into()
            }
        );
        assert_eq!(parse(&strings(&["--help"])).unwrap().action, Action::Help);
        assert_eq!(
            parse(&strings(&["list", "-h"])).unwrap().action,
            Action::Help
        );
        for bad in [
            &[][..],
            &["add"][..],
            &["add", "a", "b"][..],
            &["ui", "x"][..],
            &["list", "--no-open"][..],
            &["ui", "--no-open=1"][..],
            &["add", "x", "--limit", "5"][..],
            &["enable"][..],
            &["enable", "a", "b"][..],
            &["list", "x"][..],
            &["search"][..],
            &["search", "x", "--limit", "0"][..],
            &["search", "x", "--limit", "101"][..],
            &["search", "x", "--config", "a"][..],
            &["list", "--registry", "https://x"][..],
            &["list", "--config"][..],
            &["list", "--unknown"][..],
        ] {
            assert!(parse(&strings(bad)).is_err(), "{bad:?}");
        }
    }

    const CONFIG: &str = r#"# my config
[server]
transport = "stdio"

# the search plugin
[[plugins]]
name = "search"   # keep this comment
command = "npx"
args = ["-y", "search-mcp"]

[[plugins]]
name = "web"
enabled = false # off for now

[plugins.container]
image = "ghcr.io/example/web@sha256:abc"
network = "allowlist"

[[plugins]]
name = "cluster"

[plugins.kubernetes]
image = "registry.example.com/cluster:1"
"#;

    #[test]
    fn test_list() {
        let text = list_text(Path::new("config.toml"), CONFIG).unwrap();
        assert!(text.starts_with("Plugins in config.toml:\n\n"), "{text}");
        let lines: Vec<&str> = text.lines().skip(2).collect();
        assert_eq!(
            lines,
            [
                "NAME     STATE     TRUST       RUNS IN     IMAGE OR COMMAND",
                "search   enabled   unverified  process     npx (+2 arguments)",
                "web      disabled  unverified  container   ghcr.io/example/web@sha256:abc (network: allowlist)",
                "cluster  enabled   unverified  kubernetes  registry.example.com/cluster:1 (network: none)",
                "",
                "unverified: mcp-rs has not checked who made the plugin or what it does. Prefer running it in a container.",
            ]
        );
        let empty = list_text(Path::new("config.toml"), "[server]\n").unwrap();
        assert!(empty.starts_with("There are no plugins in config.toml."));
        // v0.18.1以前の[plugins]は、一覧にせず知らせる
        assert!(list_text(Path::new("c"), "[plugins]\nfoo = 1\n").is_err());
        // インラインのテーブルも読む
        let inline = list_text(
            Path::new("c"),
            "plugins = [{ name = \"a\", command = \"x\", enabled = false }]\n",
        )
        .unwrap();
        assert!(
            inline.contains("a     disabled  unverified  process  x"),
            "{inline}"
        );
    }

    #[test]
    fn test_disable_and_enable_keep_comments() {
        let disabled = edit(CONFIG, Change::Disable, "search").unwrap().unwrap();
        assert!(disabled.contains("name = \"search\"   # keep this comment\n"));
        assert!(disabled.contains("# the search plugin\n[[plugins]]"));
        let config: PluginsOnly = toml::from_str(&disabled).unwrap();
        let enabled: Vec<(String, Option<bool>)> = config
            .plugins
            .iter()
            .map(|p| (p.name.clone(), p.enabled))
            .collect();
        assert_eq!(
            enabled,
            [
                ("search".to_string(), Some(false)),
                ("web".to_string(), Some(false)),
                ("cluster".to_string(), None)
            ]
        );
        // 既に無効なら変えない
        assert_eq!(edit(CONFIG, Change::Disable, "web").unwrap(), None);
        assert_eq!(edit(CONFIG, Change::Enable, "search").unwrap(), None);
        // 有効にするとき、値の後ろのコメントは残す
        let enabled = edit(CONFIG, Change::Enable, "web").unwrap().unwrap();
        assert!(
            enabled.contains("enabled = true # off for now\n"),
            "{enabled}"
        );
        // [plugins.container]は、その[[plugins]]に残る
        let config: PluginsOnly = toml::from_str(&enabled).unwrap();
        assert!(config.plugins[1].container.is_some());
        assert_eq!(config.plugins[1].enabled, Some(true));
    }

    #[test]
    fn test_remove() {
        let removed = edit(CONFIG, Change::Remove, "web").unwrap().unwrap();
        let config: PluginsOnly = toml::from_str(&removed).unwrap();
        let names: Vec<&str> = config.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["search", "cluster"]);
        assert!(!removed.contains("ghcr.io/example/web"));
        assert!(removed.contains("registry.example.com/cluster:1"));
        assert!(removed.starts_with("# my config\n"));
        // 最後の1つを消すと、plugins自体が無くなる
        let only = "[server]\n\n[[plugins]]\nname = \"a\"\ncommand = \"x\"\n";
        let removed = edit(only, Change::Remove, "a").unwrap().unwrap();
        assert!(!removed.contains("plugins"), "{removed}");
        let inline = "plugins = [{ name = \"a\" }, { name = \"b\" }]\n";
        let removed = edit(inline, Change::Remove, "a").unwrap().unwrap();
        assert!(
            !removed.contains("\"a\"") && removed.contains("\"b\""),
            "{removed}"
        );
    }

    #[test]
    fn test_unknown_or_duplicate_plugin() {
        let error = edit(CONFIG, Change::Disable, "nope").unwrap_err();
        assert!(
            error.contains("the plugins are: search, web, cluster"),
            "{error}"
        );
        assert!(edit("[server]\n", Change::Remove, "a")
            .unwrap_err()
            .contains("has no plugins"));
        let twice = "[[plugins]]\nname = \"a\"\n[[plugins]]\nname = \"a\"\n";
        assert!(edit(twice, Change::Remove, "a")
            .unwrap_err()
            .contains("more than one"));
        // 誤りの行（秘密が入りうる）は出さない
        let error = edit("[server]\npassword = \"hunter2\"x\n", Change::Remove, "a").unwrap_err();
        assert!(error.contains("line 2, column"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn test_apply_change_keeps_a_backup() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        std::fs::write(&path, CONFIG).unwrap();
        let message = apply_change(&path, CONFIG, Change::Disable, "search").unwrap();
        assert!(
            message.starts_with("Disabled the plugin 'search'"),
            "{message}"
        );
        assert!(message.contains("applies this within a few seconds"));
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            written,
            edit(CONFIG, Change::Disable, "search").unwrap().unwrap()
        );
        let backups: Vec<String> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("config.toml.bak-"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(
            std::fs::read_to_string(folder.path().join(&backups[0])).unwrap(),
            CONFIG
        );
        // 変える必要がなければ、書かず、控えも作らない
        let message = apply_change(&path, &written, Change::Disable, "search").unwrap();
        assert!(message.contains("already disabled"));
        // 設定ファイル・控え・ロック用のファイル（PR #832のレビュー）
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 3);
        assert!(folder.path().join(".config.toml.mcp-rs-lock").exists());
        // 読んだ後に変わっていれば、書かない
        assert!(apply_change(&path, CONFIG, Change::Enable, "web").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    }

    #[test]
    fn test_registry_url() {
        assert_eq!(
            registry_url(DEFAULT_REGISTRY).unwrap().as_str(),
            "https://registry.modelcontextprotocol.io/v0/servers"
        );
        assert_eq!(
            registry_url("https://example.com/sub/?x=1")
                .unwrap()
                .as_str(),
            "https://example.com/sub/v0/servers"
        );
        assert!(registry_url("http://127.0.0.1:8080").is_ok());
        assert!(registry_url("http://localhost:8080").is_ok());
        assert!(registry_url("http://example.com").is_err());
        // ユーザー名・パスワードの付いたURLは使わない（PR #845のレビュー）
        assert!(registry_url("http://user:pass@127.0.0.1:8080").is_err());
        assert!(registry_url("https://user@example.com").is_err());
        assert!(registry_url("file:///etc/passwd").is_err());
        assert!(registry_url("not a url").is_err());
    }

    #[test]
    fn test_search_text() {
        let answer = serde_json::json!({
            "servers": [
                { "server": {
                    "name": "io.github.example/files",
                    "version": "1.2.0",
                    "description": "Reads\nfiles \u{1b}[31mred",
                    "packages": [
                        { "registryType": "npm", "identifier": "@example/files", "version": "1.2.0",
                          "transport": { "type": "stdio" },
                          "environmentVariables": [
                              { "name": "ROOT", "isRequired": true },
                              { "name": "DEBUG" }
                          ] },
                        { "registryType": "oci", "identifier": "docker.io/example/files:1.2.0",
                          "transport": { "type": "stdio" } },
                        { "registryType": "npm", "identifier": "@example/files-http",
                          "transport": { "type": "streamable-http" } }
                    ]
                } },
                { "server": {
                    "name": "com.example/remote",
                    "remotes": [{ "type": "streamable-http", "url": "https://example.com/mcp" }]
                } }
            ],
            "metadata": { "nextCursor": "next", "count": 2 }
        });
        let text = search_text(&answer, "files");
        assert!(text.contains("io.github.example/files  1.2.0\n"), "{text}");
        // 改行はつなげ、制御文字（端末のエスケープ）は出さない
        assert!(text.contains("    Reads files ?[31mred\n"), "{text}");
        assert!(!text.contains('\u{1b}'));
        assert!(
            text.contains("    npm @example/files 1.2.0; needs ROOT\n"),
            "{text}"
        );
        assert!(text.contains(
            "    Docker image docker.io/example/files:1.2.0 (can run in [plugins.container])\n"
        ));
        assert!(text.contains("@example/files-http (streamable-http: mcp-rs runs only stdio"));
        assert!(text.contains(
            "com.example/remote\n    remote only (streamable-http): mcp-rs runs only stdio servers as plugins\n"
        ));
        assert!(text.contains("There are more servers"));
        assert!(text.contains("mcp-rs does not check these servers"));
        assert_eq!(
            search_text(&serde_json::json!({ "servers": [] }), "x\u{7}"),
            "No servers were found for 'x?'.\n"
        );
        assert_eq!(shorten("abcdef", 3), "abc…");
    }

    #[tokio::test]
    async fn test_search_asks_the_registry() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buffer).await.unwrap();
                // ヘッダーの途中で閉じられたら止める（PR #845のレビュー）
                assert!(n > 0, "the connection closed before the headers ended");
                request.extend_from_slice(&buffer[..n]);
            }
            let body = r#"{"servers":[{"server":{"name":"a/b"}}],"metadata":{"count":1}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        let answer = search(&format!("http://{address}"), "file system", 3)
            .await
            .unwrap();
        assert_eq!(answer["servers"][0]["server"]["name"], "a/b");
        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /v0/servers?search=file+system&limit=3&version=latest "),
            "{request}"
        );
        // 答えないサーバー・HTTPのエラーは、エラーにする
        assert!(search("http://127.0.0.1:1", "x", 1).await.is_err());
    }

    #[tokio::test]
    async fn test_search_does_not_follow_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 4096];
            let _ = socket.read(&mut buffer).await.unwrap();
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{address}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            // 2つ目の接続（リダイレクト先）は来ない
            tokio::time::timeout(Duration::from_millis(500), listener.accept())
                .await
                .is_err()
        });
        let error = search(&format!("http://{address}"), "x", 1)
            .await
            .unwrap_err();
        assert!(error.contains("302"), "{error}");
        assert!(server.await.unwrap(), "followed the redirect");
    }

    /// 1回だけ`status`と`body`で答える、手元のレジストリ。受けた要求を返す
    async fn serve_once(
        status: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buffer).await.unwrap();
                // ヘッダーの途中で閉じられたら止める（PR #845のレビュー）
                assert!(n > 0, "the connection closed before the headers ended");
                request.extend_from_slice(&buffer[..n]);
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (address, server)
    }

    /// `add`は、名前でサーバーを1つ引く。名前の違う答えは使わない
    #[tokio::test]
    async fn test_fetch_server() {
        let (address, server) = serve_once(
            "200 OK",
            r#"{"server":{"name":"io.github.a/b","version":"1"}}"#,
        )
        .await;
        let found = fetch_server(&address, "io.github.a/b").await.unwrap();
        assert_eq!(found["version"], "1");
        let request = server.await.unwrap();
        assert!(
            request.starts_with("GET /v0/servers/io.github.a%2Fb/versions/latest "),
            "{request}"
        );
        let (address, _server) = serve_once("404 Not Found", "{}").await;
        let error = fetch_server(&address, "x/y").await.unwrap_err();
        assert!(error.contains("no server named 'x/y'"), "{error}");
        let (address, _server) = serve_once("200 OK", r#"{"server":{"name":"other/z"}}"#).await;
        let error = fetch_server(&address, "x/y").await.unwrap_err();
        assert!(error.contains("did not answer with"), "{error}");
        assert!(fetch_server(&address, "").await.is_err());
    }
}
