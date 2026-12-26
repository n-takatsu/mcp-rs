//! `mcp-rs plugin keyring`: プラグインの環境変数（APIキー等）を、OSの
//! 資格情報ストアに入れる・見る・消す（#616）
//!
//! `[[plugins]]`の`keyring`が指す項目に、そのプラグインの環境変数を
//! まとめて入れる。設定ファイルに値を書かずに済み、Claude Desktop等が
//! 環境変数を渡さなくても使える。
//!
//! - `set <プラグイン名>`: 環境変数の名前と値を聞いて入れる。設定ファイルの
//!   `[[plugins]]`に`keyring`が無ければ、プラグイン名で書き足す
//! - `show <項目の名前>`: 何を動かすプラグインの項目かと、環境変数の名前
//!   （値は出さない）
//! - `delete <項目の名前>`: 項目を消す。プラグインの項目でなければ消さない
//!
//! 項目は、入れたときのプラグインのイメージ（タグ・ダイジェストを除く）
//! またはコマンドと引数に結び付く（`PluginConfig::keyring_binding`）。
//! 別のものを動かす設定には渡さないので、他人が書いた設定ファイルが、
//! 値を別のプログラムに渡すことはできない。値は引数で受け取らず、画面にも
//! 出さない。

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::Path;

use zeroize::Zeroizing;

use crate::config::PluginConfig;
use crate::init::{
    check_store, check_unchanged, confirm, lock_config, make_backup, write_atomically, Prompt,
    Terminal,
};
use crate::plugin_command::{find_plugin, parse_document, printable, read_config};
use crate::plugin_trust::{PluginTrust, UNVERIFIED_NOTICE};
use crate::security::keyring_store::{
    describe_plugin_binding, load_plugin_credentials, plugin_entry, store_plugin_credentials,
    OsKeyring, PluginEntry, PluginKeyringCredentials, SecretStore,
};

/// サブコマンドの名前（`mcp-rs plugin keyring`）
pub const SUBCOMMAND: &str = "plugin keyring";

const HELP: &str = "Usage: mcp-rs plugin keyring set <plugin name> [--config <path>]
       mcp-rs plugin keyring show <entry name>
       mcp-rs plugin keyring delete <entry name>

Keeps the environment variables of a plugin (API keys, tokens) in the OS
credential store (Windows Credential Manager, macOS Keychain, Secret Service
on Linux), for `keyring = \"<entry name>\"` in its [[plugins]].

  set     Asks for the names and values of the environment variables and
          stores them. The entry is named by keyring in the plugin's
          [[plugins]]; without keyring, it is named after the plugin, and
          keyring = \"<plugin name>\" is added to [[plugins]] (a backup copy
          is kept, and comments are kept)
  show    Shows what the entry is for and the names of its variables (not
          the values)
  delete  Deletes the entry

The entry is tied to what the plugin runs: its image without the tag and
digest (with [plugins.container] or [plugins.kubernetes]), or its command
and arguments. A plugin that runs something else does not get the values, so
a config file someone else wrote cannot hand them to another program. After
changing the image name, the command or the arguments, run set again.
Values are never taken as arguments and are not shown while typing.

Options:
  --config <path>  Config file to read and change (set only). Without it,
                   the file in MCP_RS_CONFIG, or ~/.config/mcp-rs/config.toml
  -h, --help       Print this help and exit";

/// 引数が求めること
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Set {
        plugin: String,
        config: Option<String>,
    },
    Show(String),
    Delete(String),
}

fn parse(args: &[String]) -> Result<Action, String> {
    let usage = "See `mcp-rs plugin keyring --help`.";
    let mut rest = args.iter();
    let action = match rest.next().map(String::as_str) {
        None => return Err(format!("{SUBCOMMAND} needs set, show or delete. {usage}")),
        Some("-h" | "--help") => return Ok(Action::Help),
        Some(action @ ("set" | "show" | "delete")) => action,
        // 誤って値を渡したとき、もう一度表示しないように、入力は示さない
        // （PR #865のレビュー）
        Some(_) => return Err(format!("unknown action (use set, show or delete). {usage}")),
    };
    let set = action == "set";
    let mut name = None;
    let mut config = None;
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Action::Help),
            "--config" if set => match rest.next() {
                Some(path) => config = Some(path.clone()),
                None => return Err(format!("--config needs a path. {usage}")),
            },
            _ if set && arg.starts_with("--config=") => {
                config = Some(arg["--config=".len()..].to_string());
            }
            "--" if name.is_none() => {
                if let Some(next) = rest.next() {
                    name = Some(next.trim().to_string());
                }
            }
            _ if name.is_none() && !arg.starts_with('-') => name = Some(arg.trim().to_string()),
            // 引数は表示しない。誤って値を渡したとき、もう一度表示して
            // しまうため（database-keyringと同じ）
            _ => {
                return Err(format!(
                    "{SUBCOMMAND} {action} takes {} name{} only. Values are read from the terminal, never from arguments. {usage}",
                    if set { "a plugin" } else { "an entry" },
                    if set { " and --config <path>" } else { "" }
                ))
            }
        }
    }
    let name = match name {
        Some(name) if !name.is_empty() => name,
        _ => {
            return Err(format!(
                "{SUBCOMMAND} {action} needs {} name. {usage}",
                if set { "a plugin" } else { "an entry" }
            ))
        }
    };
    Ok(match action {
        "set" => Action::Set {
            plugin: name,
            config,
        },
        "show" => Action::Show(name),
        _ => Action::Delete(name),
    })
}

/// サブコマンドを実行する。`args`は、`keyring`より後ろの引数
pub fn run(args: &[String]) -> Result<(), String> {
    match parse(args)? {
        Action::Help => println!("{HELP}"),
        Action::Set { plugin, config } => {
            if !std::io::stdin().is_terminal() {
                return Err(format!(
                    "{SUBCOMMAND} set asks questions, so run it in a terminal. Without one, use env = {{ NAME = \"${{VAR}}\" }} in [[plugins]] instead"
                ));
            }
            let path = crate::plugin_command::config_path(config)?;
            set(&mut Terminal, &OsKeyring, &plugin, &path).map_err(|e| e.to_string())?;
        }
        Action::Show(name) => println!("{}", show(&OsKeyring, &name)?),
        Action::Delete(name) => eprintln!("{}", delete(&OsKeyring, &name)?),
    }
    Ok(())
}

/// `show`の表示
fn show(store: &dyn SecretStore, name: &str) -> Result<String, String> {
    match plugin_entry(store, name)? {
        Some(PluginEntry::Plugin { runs, names }) => Ok(format!(
            "for: {}\nvariables: {} (values stored, not shown)",
            printable(&describe_plugin_binding(&runs)),
            printable(&names.join(", "))
        )),
        Some(PluginEntry::Other) => Err(not_plugin(name)),
        None => Err(format!(
            "no plugin environment variables named '{}'",
            printable(name)
        )),
    }
}

/// `delete`。消したら、その知らせ
fn delete(store: &dyn SecretStore, name: &str) -> Result<String, String> {
    match plugin_entry(store, name)? {
        Some(PluginEntry::Plugin { .. }) => {
            store.delete(name.trim()).map_err(|e| e.to_string())?;
            Ok(format!(
                "Deleted the plugin environment variables named '{}'. Remove keyring = \"{}\" from [[plugins]] too.",
                printable(name.trim()),
                printable(name.trim())
            ))
        }
        // WordPress・データベースの資格情報は、このコマンドでは消さない
        Some(PluginEntry::Other) => Err(not_plugin(name)),
        None => Err(format!(
            "no plugin environment variables named '{}' to delete",
            printable(name)
        )),
    }
}

fn not_plugin(name: &str) -> String {
    format!(
        "the entry named '{}' is not the environment variables of a plugin (for WordPress or database credentials, use mcp-rs wordpress-keyring or mcp-rs database-keyring)",
        printable(name)
    )
}

/// 環境変数の名前として使えるか（英字・数字・`_`。数字で始まらない）
pub(crate) fn valid_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 環境変数`variable`を、このプラグインの動かし方で渡せるか。起動の
/// ときと同じく、`env`に足した形で確かめる（値は使わない）
fn runtime_allows(config: &PluginConfig, variable: &str) -> Result<(), String> {
    // `wordpress_sites`があれば、mcp-rsが渡す変数。起動が断るので、ここでも
    // 断る（PR #865のレビュー）
    if !config.wordpress_sites.is_empty()
        && crate::plugin_proxy::same_env_name(
            variable,
            crate::plugin_proxy::WORDPRESS_SITES_ENV_VAR,
        )
    {
        return Err(format!(
            "{variable} is set by mcp-rs for a plugin with wordpress_sites"
        ));
    }
    // `api_sites`（#841）も同じ
    if !config.api_sites.is_empty()
        && crate::plugin_proxy::same_env_name(variable, crate::plugin_proxy::API_SITES_ENV_VAR)
    {
        return Err(format!(
            "{variable} is set by mcp-rs for a plugin with api_sites"
        ));
    }
    if config.container.is_none() && config.kubernetes.is_none() {
        // 起動も断る（`plugin_env_with`。PR #944のレビュー）
        if crate::plugin_trust::is_loader_env_var(variable) {
            return Err(format!(
                "{variable} makes the program load other code. Write it in env of [[plugins]] instead (the plugin is then unverified)"
            ));
        }
        return Ok(());
    }
    let mut with_variable = config.clone();
    with_variable
        .env
        .insert(variable.to_string(), String::new());
    crate::plugin_proxy::launcher_program(&with_variable).map(|_| ())
}

/// 設定ファイルの、`plugin`という名前の`[[plugins]]`。パスはまだ解決しない
/// （`keyring`を決めてから、起動のときと同じく`resolve_paths`する）
pub(crate) fn read_plugin(content: &str, plugin: &str) -> Result<PluginConfig, String> {
    let document = parse_document(content)?;
    let index = find_plugin(&document, plugin)?;
    let table: toml::Table = content
        .trim_start_matches('\u{feff}')
        .parse()
        .map_err(|_| "the config file is not valid TOML".to_string())?;
    let value = table
        .get("plugins")
        .and_then(toml::Value::as_array)
        .and_then(|plugins| plugins.get(index))
        .cloned()
        .ok_or("the plugin was not found")?;
    let config: PluginConfig = value.try_into().map_err(|e: toml::de::Error| {
        format!(
            "cannot read the plugin '{}': {}",
            printable(plugin),
            crate::config::redact_config_error(e.message())
        )
    })?;
    Ok(config)
}

/// `set`
fn set(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    plugin: &str,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    check_store(store)?;
    let content = read_config(path)?;
    let mut config = read_plugin(&content, plugin)?;
    let configured = config.keyring.clone();
    let name = configured
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(plugin)
        .to_string();
    // 起動のときは`keyring`がある。`working_dir`の既定（設定ファイルの
    // フォルダ）が変わるので、`keyring`を書いた形で結び付けを作る
    config.keyring = Some(name.clone());
    config.resolve_paths(path.parent());
    // 起動できない設定・`keyring`に要る設定が無い設定には、値を入れない
    // （入れても使えない。PR #843のレビュー）
    config.keyring_requirements()?;
    crate::plugin_proxy::launcher_program(&config)?;
    let runs = config.keyring_binding();
    // WordPress・データベースの資格情報を、プラグインの環境変数で上書きしない
    let mut env: BTreeMap<String, Zeroizing<String>> = BTreeMap::new();
    match plugin_entry(store, &name)? {
        Some(PluginEntry::Other) => return Err(not_plugin(&name).into()),
        Some(PluginEntry::Plugin {
            runs: stored,
            names,
        }) => {
            if stored == runs {
                env = load_plugin_credentials(store, &name, &runs)?.env;
                io.say(&format!(
                    "'{}' holds {}. Enter a name again to replace its value.",
                    printable(&name),
                    printable(&names.join(", "))
                ));
            } else {
                io.say(&format!(
                    "'{}' was stored for a plugin that runs {}; this plugin runs {}{}. Enter all the variables again.",
                    printable(&name),
                    printable(&describe_plugin_binding(&stored)),
                    printable(&describe_plugin_binding(&runs)),
                    if describe_plugin_binding(&stored) == describe_plugin_binding(&runs) {
                        " (with other settings)"
                    } else {
                        ""
                    }
                ));
            }
        }
        None => {}
    }
    io.say(&format!(
        "The plugin '{}' runs {}. Its variables are passed only to a plugin that runs the same.",
        printable(plugin),
        printable(&describe_plugin_binding(&runs))
    ));
    // 未検証のプラグインに値を渡すのは、はっきり「はい」と答えたときだけ（#844）
    let trust = PluginTrust::of_config(&config);
    if trust.is_unverified() {
        io.say(&format!(
            "The plugin '{}' is {}: {UNVERIFIED_NOTICE}.",
            printable(plugin),
            trust.label()
        ));
        let question = format!(
            "Give environment variables (API keys, tokens) to the plugin '{}'?",
            printable(plugin)
        );
        if !confirm(io, &question, false)? {
            io.say("Nothing was stored.");
            return Ok(());
        }
    }
    // 入力した変数（保存の直前に、そのときの項目へ足す。#861）
    let mut entered: Vec<(String, Zeroizing<String>)> = Vec::new();
    loop {
        let variable = io.ask("Environment variable name (empty to finish): ")?;
        if variable.is_empty() {
            break;
        }
        if !valid_variable_name(&variable) {
            io.say("Use letters, digits and _ (not starting with a digit).");
            continue;
        }
        let same = |existing: &String| crate::plugin_proxy::same_env_name(existing, &variable);
        if config.env.keys().any(same) {
            io.say(&format!(
                "{variable} is already in env of [[plugins]]. Remove it there to store it here."
            ));
            continue;
        }
        // その動かし方で使えない名前（コンテナでは`DOCKER_HOST`・`PATH`等、
        // Kubernetesでは形式の合わない名前や、`network = "allowlist"`の
        // プロキシの変数）は、値を聞く前に断る。起動と`check`も断るため
        // （PR #843のレビュー）
        if let Err(e) = runtime_allows(&config, &variable) {
            io.say(&format!("{variable} cannot be used: {e}"));
            continue;
        }
        let value = io.ask_hidden(&format!("Value of {variable} (not shown): "))?;
        if value.is_empty() {
            io.say("The value is empty; it was not stored.");
            continue;
        }
        // Windowsでは、大文字・小文字だけが違う名前を置き換える
        env.retain(|existing, _| !same(existing));
        entered.retain(|(existing, _)| !same(existing));
        env.insert(variable.clone(), value.clone());
        entered.push((variable, value));
    }
    if entered.is_empty() {
        io.say("Nothing was stored.");
        return Ok(());
    }
    // 保存の直前に、設定ファイルのロックの中で項目を読み直し、入力した変数だけを
    // 足す（#861。同時に動いた別の`set`が保存した変数を、質問の前に読んだ一覧で
    // 消さない）。同じ動かし方の項目でなくなっていれば、入力した変数だけにする
    let lock = lock_config(path).map_err(|e| e.to_string())?;
    // 質問の間に設定ファイルが変わっていたら（`command`等が変わると、結び付けも
    // 変わる）、保存しない（PR #865のレビュー）
    check_unchanged(path, &content, &format!("{SUBCOMMAND} set")).map_err(|e| e.to_string())?;
    let mut env: BTreeMap<String, Zeroizing<String>> = match plugin_entry(store, &name)? {
        Some(PluginEntry::Other) => return Err(not_plugin(&name).into()),
        Some(PluginEntry::Plugin { runs: stored, .. }) if stored == runs => {
            load_plugin_credentials(store, &name, &runs)?.env
        }
        _ => BTreeMap::new(),
    };
    for (variable, value) in entered {
        env.retain(|existing, _| !crate::plugin_proxy::same_env_name(existing, &variable));
        env.insert(variable, value);
    }
    store_plugin_credentials(store, &name, &PluginKeyringCredentials { runs, env })?;
    drop(lock);
    io.say(&format!(
        "Stored the environment variables of the plugin '{}' as '{}'.",
        printable(plugin),
        printable(&name)
    ));
    if configured.as_deref().map(str::trim) != Some(name.as_str()) {
        let question = format!(
            "Add keyring = \"{}\" to the plugin '{}' in {}?",
            printable(&name),
            printable(plugin),
            path.display()
        );
        // 設定ファイルに書かないと`uninstall`が見つけられないので、消し方も
        // 伝える（PR #843のレビュー）
        let unreferenced = format!(
            "Until the config file names it, `mcp-rs uninstall` does not find the entry: delete it with `mcp-rs {SUBCOMMAND} delete {}` if you do not use it.",
            printable(&name)
        );
        if confirm(io, &question, true)? {
            let backup = add_keyring(path, &content, plugin, &name).map_err(|e| {
                format!(
                    "stored the entry '{}', but {e}. Add keyring = \"{}\" to the plugin's [[plugins]] yourself. {unreferenced}",
                    printable(&name),
                    printable(&name)
                )
            })?;
            io.say(&format!(
                "Added keyring = \"{}\" (kept the previous file as {}).",
                printable(&name),
                backup.display()
            ));
        } else {
            io.say(&format!(
                "Add keyring = \"{}\" to the plugin's [[plugins]] to use them.",
                printable(&name)
            ));
            io.say(&unreferenced);
        }
    }
    io.say("mcp-rs reads the plugins when it starts: restart mcp-rs (or the AI client that starts it) to apply this.");
    Ok(())
}

/// `[[plugins]]`に`keyring = "<name>"`を足した設定ファイルの中身
fn with_keyring(content: &str, plugin: &str, name: &str) -> Result<String, String> {
    let mut document = parse_document(content)?;
    let index = find_plugin(&document, plugin)?;
    let table: &mut dyn toml_edit::TableLike = match document.get_mut("plugins") {
        Some(toml_edit::Item::ArrayOfTables(tables)) => {
            tables.get_mut(index).ok_or("the plugin was not found")?
        }
        Some(toml_edit::Item::Value(toml_edit::Value::Array(array))) => array
            .get_mut(index)
            .and_then(toml_edit::Value::as_inline_table_mut)
            .ok_or("the plugin was not found")?,
        _ => return Err("plugins in the config file is not a list of [[plugins]]".to_string()),
    };
    table.insert("keyring", toml_edit::value(name));
    Ok(document.to_string())
}

/// `[[plugins]]`に`keyring`を書き足す。前のファイルの控えのパスを返す
fn add_keyring(
    path: &Path,
    content: &str,
    plugin: &str,
    name: &str,
) -> Result<std::path::PathBuf, String> {
    let updated = with_keyring(content, plugin, name)?;
    let command = format!("{SUBCOMMAND} set");
    // 確かめてから書き終わるまでロックする（PR #832のレビュー）
    let lock = lock_config(path).map_err(|e| e.to_string())?;
    check_unchanged(path, content, &command).map_err(|e| e.to_string())?;
    let backup = make_backup(path, true)
        .map_err(|e| format!("cannot keep a backup copy of {}: {e}", path.display()))?;
    write_atomically(path, &updated, true)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    drop(lock);
    Ok(backup)
}

/// テストの手伝い（`plugin add`のテストでも使う）
#[cfg(test)]
pub(crate) mod tests_support {
    use std::collections::VecDeque;

    use zeroize::Zeroizing;

    use crate::init::Prompt;

    /// 決めた答えを順に返し、表示を覚える
    pub(crate) struct Script {
        answers: VecDeque<String>,
        pub(crate) shown: Vec<String>,
    }

    impl Script {
        pub(crate) fn new(answers: &[&str]) -> Self {
            Self {
                answers: answers.iter().map(|s| s.to_string()).collect(),
                shown: Vec::new(),
            }
        }
    }

    impl Prompt for Script {
        fn ask(&mut self, question: &str) -> std::io::Result<String> {
            self.shown.push(question.to_string());
            self.answers.pop_front().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "no more answers")
            })
        }
        fn ask_hidden(&mut self, question: &str) -> std::io::Result<Zeroizing<String>> {
            self.ask(question).map(Zeroizing::new)
        }
        fn say(&mut self, text: &str) {
            self.shown.push(text.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::Script;
    use super::*;
    use crate::security::keyring_store::MemoryStore;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// `set`と同じく、`keyring`を書いた形で作った結び付け
    fn runs_of(path: &Path, plugin: &str) -> String {
        let mut config = read_plugin(&std::fs::read_to_string(path).unwrap(), plugin).unwrap();
        config.keyring = Some(plugin.to_string());
        config.resolve_paths(path.parent());
        config.keyring_binding()
    }

    const CONFIG: &str = r#"# plugins
[[plugins]]
name = "github"   # the GitHub server
env = { GITHUB_HOST = "github.com" }

[plugins.container]
image = "ghcr.io/github/github-mcp-server:1.2@sha256:abc"
network = "bridge"

[[plugins]]
name = "local"
command = "node"
args = ["server.js"]
"#;

    fn write_config(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        std::fs::write(&path, content).unwrap();
        (folder, path)
    }

    #[test]
    fn test_parse() {
        assert_eq!(
            parse(&args(&["set", "github", "--config", "a.toml"])).unwrap(),
            Action::Set {
                plugin: "github".to_string(),
                config: Some("a.toml".to_string())
            }
        );
        assert_eq!(
            parse(&args(&["show", "github"])).unwrap(),
            Action::Show("github".to_string())
        );
        assert_eq!(
            parse(&args(&["delete", "--", "-x"])).unwrap(),
            Action::Delete("-x".to_string())
        );
        assert_eq!(parse(&args(&["--help"])).unwrap(), Action::Help);
        // 値を引数で渡したときは、その値を表示しない
        let err = parse(&args(&["set", "github", "ghp_secret"])).unwrap_err();
        assert!(!err.contains("ghp_secret"), "{err}");
        assert!(parse(&args(&["show", "a", "--config", "b"])).is_err());
        assert!(parse(&args(&["set"])).is_err());
        assert!(parse(&args(&["list"])).is_err());
    }

    #[test]
    fn test_valid_variable_name() {
        assert!(valid_variable_name("GITHUB_TOKEN"));
        assert!(valid_variable_name("_A1"));
        assert!(!valid_variable_name("1A"));
        assert!(!valid_variable_name("A-B"));
        assert!(!valid_variable_name(""));
    }

    /// 入れると、`keyring`を書き足し、起動のときに同じものを動かすプラグイン
    /// だけが読める
    #[test]
    fn test_set_stores_and_adds_keyring() {
        let (folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[
            "y",
            "GITHUB_HOST",
            "1BAD",
            "DOCKER_HOST",
            "GITHUB_TOKEN",
            "ghp_secret",
            "",
            "y",
        ]);
        set(&mut io, &store, "github", &path).unwrap();
        let shown = io.shown.join("\n");
        assert!(!shown.contains("ghp_secret"), "{shown}");
        assert!(shown.contains("already in env"), "{shown}");
        // コンテナで使えない名前は、値を聞く前に断る（PR #843のレビュー）
        assert!(shown.contains("DOCKER_HOST cannot be used"), "{shown}");
        assert!(!shown.contains("Value of DOCKER_HOST"), "{shown}");
        assert!(
            shown.contains("the image ghcr.io/github/github-mcp-server in a container"),
            "{shown}"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("keyring = \"github\""), "{written}");
        assert!(written.contains("# the GitHub server"), "{written}");
        assert_eq!(
            std::fs::read_dir(folder.path())
                .unwrap()
                .filter(|entry| entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.bak-"))
                .count(),
            1
        );
        let stored = load_plugin_credentials(&store, "github", &runs_of(&path, "github")).unwrap();
        assert_eq!(stored.env.len(), 1);
        assert_eq!(*stored.env["GITHUB_TOKEN"], "ghp_secret");
        // 別のイメージには渡さない
        let err = load_plugin_credentials(
            &store,
            "github",
            &runs_of(&path, "github").replace("bridge", "host"),
        )
        .unwrap_err();
        assert!(err.contains("not passed to another program"), "{err}");
        assert!(!err.contains("ghp_secret"));
        assert_eq!(
            show(&store, "github").unwrap(),
            "for: the image ghcr.io/github/github-mcp-server in a container (the image's command with 0 arguments)\nvariables: GITHUB_TOKEN (values stored, not shown)"
        );

        // もう一度入れると、前の値を残して足す。`keyring`はもうあるので聞かない
        let mut io = Script::new(&["y", "OTHER", "value", ""]);
        set(&mut io, &store, "github", &path).unwrap();
        let stored = load_plugin_credentials(&store, "github", &runs_of(&path, "github")).unwrap();
        assert_eq!(
            stored.env.keys().collect::<Vec<_>>(),
            vec!["GITHUB_TOKEN", "OTHER"]
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    }

    /// 質問の間に、別の`set`が同じ項目へ保存した変数を消さない（#861）
    #[test]
    fn test_set_keeps_variables_stored_during_the_questions() {
        /// 値を聞かれたときに、別の`set`が`REGION`を保存する
        struct Concurrent<'a> {
            script: Script,
            store: &'a MemoryStore,
            runs: String,
        }
        impl Prompt for Concurrent<'_> {
            fn ask(&mut self, question: &str) -> std::io::Result<String> {
                self.script.ask(question)
            }
            fn ask_hidden(&mut self, question: &str) -> std::io::Result<Zeroizing<String>> {
                let mut env = BTreeMap::new();
                env.insert("REGION".to_string(), Zeroizing::new("eu".to_string()));
                store_plugin_credentials(
                    self.store,
                    "local",
                    &PluginKeyringCredentials {
                        runs: self.runs.clone(),
                        env,
                    },
                )
                .unwrap();
                self.script.ask_hidden(question)
            }
            fn say(&mut self, text: &str) {
                self.script.say(text)
            }
        }
        let (_folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        let runs = runs_of(&path, "local");
        let mut io = Concurrent {
            script: Script::new(&["y", "MODE", "fast", "", "n"]),
            store: &store,
            runs: runs.clone(),
        };
        set(&mut io, &store, "local", &path).unwrap();
        let stored = load_plugin_credentials(&store, "local", &runs).unwrap();
        assert_eq!(
            stored.env.keys().collect::<Vec<_>>(),
            vec!["MODE", "REGION"]
        );
    }

    /// 子プロセスのプラグインは、コマンドと引数に結び付く。`keyring`を
    /// 書き足すのを断れば、設定ファイルは変えない
    #[test]
    fn test_set_process_plugin_without_writing() {
        let (folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&["y", "API_KEY", "k", "", "n"]);
        set(&mut io, &store, "local", &path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CONFIG);
        // 設定ファイルに書かなければ、消し方を伝える（PR #843のレビュー）
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("mcp-rs plugin keyring delete local"),
            "{shown}"
        );
        // `keyring`を書けば設定ファイルのフォルダで動くので、作業フォルダも
        // 結び付く。引数は表示しない（PR #843のレビュー）
        let runs = runs_of(&path, "local");
        assert!(runs.contains(&serde_json::to_string(&folder.path().to_string_lossy()).unwrap()));
        assert!(load_plugin_credentials(&store, "local", &runs).is_ok());
        let shown = show(&store, "local").unwrap();
        assert!(
            shown.contains("the command node with 1 argument in "),
            "{shown}"
        );
        assert!(!shown.contains("server.js"), "{shown}");
        // 何も入れなければ、何もしない
        let mut io = Script::new(&["y", ""]);
        set(&mut io, &store, "github", &path).unwrap();
        assert!(plugin_entry(&store, "github").unwrap().is_none());
    }

    /// 未検証のプラグインに値を渡すかを、値を聞く前に確かめる。既定は
    /// 「いいえ」で、何も保存せず、設定ファイルも変えない（#844）
    #[test]
    fn test_set_asks_before_giving_values_to_an_unverified_plugin() {
        let (_folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        for answer in ["", "n"] {
            let mut io = Script::new(&[answer]);
            set(&mut io, &store, "github", &path).unwrap();
            let shown = io.shown.join("\n");
            assert!(shown.contains("is unverified"), "{shown}");
            assert!(shown.contains("has not checked who made"), "{shown}");
            assert!(shown.contains("Nothing was stored."), "{shown}");
            assert!(!shown.contains("Environment variable name"), "{shown}");
            assert!(plugin_entry(&store, "github").unwrap().is_none());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), CONFIG);
        }
    }

    /// ほかの種類の項目は、上書きも削除もしない
    #[test]
    fn test_other_entries_are_kept() {
        let (_folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        store.set("github", r#"{"kind":"database"}"#).unwrap();
        let mut io = Script::new(&[]);
        assert!(set(&mut io, &store, "github", &path).is_err());
        assert!(delete(&store, "github").is_err());
        assert!(show(&store, "github").is_err());
        assert!(store.get("github").unwrap().is_some());
        assert!(delete(&store, "missing").is_err());
        // プラグインの項目は消せる
        let mut io = Script::new(&["y", "TOKEN", "t", "", "n"]);
        set(&mut io, &store, "local", &path).unwrap();
        assert!(delete(&store, "local").unwrap().contains("Deleted"));
        assert!(store.get("local").unwrap().is_none());
    }

    #[test]
    fn test_unknown_plugin() {
        let (_folder, path) = write_config(CONFIG);
        let store = MemoryStore::default();
        let mut io = Script::new(&[]);
        let err = set(&mut io, &store, "missing", &path).unwrap_err();
        assert!(err.to_string().contains("there is no plugin"), "{err}");
    }

    #[test]
    fn test_with_keyring_inline_table() {
        let content = "plugins = [{ name = \"a\", command = \"x\" }]\n";
        let updated = with_keyring(content, "a", "a").unwrap();
        assert!(updated.contains("keyring = \"a\""), "{updated}");
    }
}
