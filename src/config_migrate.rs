//! 設定ファイルの版と、`mcp-rs config migrate`（#658）
//!
//! 設定ファイルの最初の`config_version`が、その形の版。無ければ版1とみなす。
//! 古い版もそのまま読める。起動のときに書き換えることはせず、古い書き方が
//! 残っていれば、`mcp-rs check`・`mcp_rs_status`・ログで知らせる。知らない
//! 新しい版は、意味が変わっているかもしれないので、読まずに止める。
//!
//! 版を上げるときは、[`STEPS`]に1つ足す。各段は、同じ変更を2通りに行う:
//! 値の表（[`toml::Table`]）への変更と、コメントを残したまま書き換える文字の
//! 変更。書く前に、2つの結果が同じになることを確かめる。名前の変更と削除
//! だけの段（`leftovers`）は、新しい版に残った古い書き方にも当てはめる。
//!
//! 版2で変わったこと（動作は変わらない）:
//! - 使っていなかった`[server]`の`bind_addr`・`stdio`、`[transport.stdio]`、
//!   v0.18.1以前の`[plugins]`（テーブル）を無くす
//! - `[transport]`の`transport_type`を`type`にそろえる

use std::ops::Range;
use std::path::{Path, PathBuf};

use toml_edit::{Document, DocumentMut, Item, Key};

/// サブコマンドの名前
pub const SUBCOMMAND: &str = "config";

/// 設定ファイルの版を書くキー
pub const VERSION_KEY: &str = "config_version";

/// このmcp-rsが書く版。これより新しい版は読まない
pub const CURRENT_VERSION: i64 = 2;

const HELP: &str = "Usage: mcp-rs config migrate [--config <path>] [--dry-run]

Updates the config file to the current form (config_version = 2). Settings
that have no effect are removed, and settings with an old name are renamed.
What mcp-rs does with the file does not change. The previous file is kept as
<file>.bak-<time>. Comments are kept, except inside the settings that are removed.
Config files in an older form still work, and mcp-rs never changes them on its
own.

Options:
  --config <path>  Config file to update. Without it, MCP_RS_CONFIG or
                   ~/.config/mcp-rs/config.toml
  --dry-run        Show what would change, without writing anything
  -h, --help       Print this help and exit";

/// 1か所の変更。設定の値は持たない（パスワード等を表示しないため）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    /// 設定の場所（例: `[server] bind_addr`）
    item: &'static str,
    /// 新しい名前。`None`は、使っていないので消す
    renamed_to: Option<&'static str>,
}

impl Change {
    fn describe(&self) -> String {
        match self.renamed_to {
            Some(name) => format!("rename {} to {name}", self.item),
            None => format!("remove {} (it has no effect)", self.item),
        }
    }
}

/// 1つ上の版への移行
struct Step {
    /// この版から、次の版（`from + 1`）にする
    from: i64,
    /// 名前の変更と削除だけの段。新しい版のファイルに古い書き方が残って
    /// いても（手で書き足した等）、当てはめてよい。値の意味を変える段は`false`
    leftovers: bool,
    table: fn(&mut toml::Table) -> Result<Vec<Change>, String>,
    text: fn(&str) -> Result<String, String>,
}

/// `version`の設定ファイルに当てはめる段
fn steps_for(version: i64) -> impl Iterator<Item = &'static Step> {
    STEPS
        .iter()
        .filter(move |step| step.leftovers || step.from >= version)
}

/// 移行の段。古い順に当てはめる
static STEPS: [Step; 1] = [Step {
    from: 1,
    leftovers: true,
    table: version_1_table,
    text: version_1_text,
}];

/// 版1の`[server]`にあった、使っていないキー
const UNUSED_SERVER_KEYS: [(&str, &str); 2] = [
    ("bind_addr", "[server] bind_addr"),
    ("stdio", "[server] stdio"),
];

/// 設定ファイルの版。読めない版（数でない・新しすぎる）はエラー
fn version_of(value: Option<&toml::Value>) -> Result<i64, String> {
    let version = match value {
        None => return Ok(1),
        Some(toml::Value::Integer(version)) if *version >= 1 => *version,
        Some(_) => {
            return Err(format!(
                "{VERSION_KEY} in the config file must be a whole number, 1 or more (this mcp-rs writes {CURRENT_VERSION})"
            ))
        }
    };
    if version > CURRENT_VERSION {
        return Err(format!(
            "the config file is for a newer mcp-rs ({VERSION_KEY} = {version}, but mcp-rs {} reads up to {CURRENT_VERSION}). Update mcp-rs, or use a config file for this version",
            env!("CARGO_PKG_VERSION")
        ));
    }
    Ok(version)
}

/// 今の版の形にし、版を書く。変えたものを返す
pub(crate) fn upgrade_table(table: &mut toml::Table) -> Result<Vec<Change>, String> {
    let version = version_of(table.get(VERSION_KEY))?;
    let mut changes = Vec::new();
    for step in steps_for(version) {
        changes.extend((step.table)(table)?);
    }
    table.insert(
        VERSION_KEY.to_string(),
        toml::Value::Integer(CURRENT_VERSION),
    );
    Ok(changes)
}

/// 設定ファイルを読む前に、版を確かめる。古い書き方が残っていれば、その
/// 知らせを返す。版を確かめられなければ、エラーにする
pub(crate) fn check_content(content: &str, path: &str) -> Result<Option<String>, String> {
    // 版だけを読む。ほかの値がTOMLの表として読めなくても（64ビットに収まらない
    // 整数等。mcp-rsが使わないキーなら、設定は読める）、版は確かめる
    #[derive(serde::Deserialize)]
    struct Version {
        config_version: Option<toml::Value>,
    }
    let body = content.trim_start_matches('\u{feff}');
    let version: Version = toml::from_str(body).map_err(|e| {
        crate::config::with_config_hint(crate::config::describe_toml_error(&e, body), body)
    })?;
    version_of(version.config_version.as_ref())?;
    let Ok(mut table) = body.parse::<toml::Table>() else {
        return Ok(None);
    };
    // `type`と`transport_type`の両方がある等は、読むときのエラーで出す
    let changes = upgrade_table(&mut table).unwrap_or_default();
    if changes.is_empty() {
        return Ok(None);
    }
    let items: Vec<&str> = changes.iter().map(|change| change.item).collect();
    Ok(Some(format!(
        "the config file still works, but has settings in an old form: {}. To update it, run: mcp-rs {SUBCOMMAND} migrate --config \"{path}\"",
        items.join(", ")
    )))
}

/// 移行した結果
#[derive(Debug)]
struct Migration {
    from: i64,
    changes: Vec<Change>,
    content: String,
}

/// `content`を今の版にする。既に今の版で、古い書き方も無ければ`None`
fn migrate(content: &str) -> Result<Option<Migration>, String> {
    // BOMは、残したまま書き換える
    let (bom, body) = match content.strip_prefix('\u{feff}') {
        Some(body) => ("\u{feff}", body),
        None => ("", content),
    };
    // 誤りの行は出さない（パスワードのこともある）
    crate::plugin_command::parse_document(body)
        .map_err(|e| crate::config::with_config_hint(e, body))?;
    let mut expected: toml::Table = body
        .parse()
        .map_err(|e| crate::config::describe_toml_error(&e, body))?;
    let from = version_of(expected.get(VERSION_KEY))?;
    let changes = upgrade_table(&mut expected)?;
    if from == CURRENT_VERSION && changes.is_empty() {
        return Ok(None);
    }
    let mut text = body.to_string();
    for step in steps_for(from) {
        text = (step.text)(&text)?;
    }
    let text = write_version(&text)?;
    // 書き換えた文字が、決めた変更だけになっているか
    if text.parse::<toml::Table>().ok().as_ref() != Some(&expected) {
        let edits: Vec<String> = changes.iter().map(Change::describe).collect();
        return Err(format!(
            "this config file is written in a way that mcp-rs cannot update safely, so nothing was changed. Edit it by hand: {}; then write {VERSION_KEY} = {CURRENT_VERSION} at the top",
            edits.join("; ")
        ));
    }
    Ok(Some(Migration {
        from,
        changes,
        content: format!("{bom}{text}"),
    }))
}

/// 版1から版2へ（値の表）
fn version_1_table(table: &mut toml::Table) -> Result<Vec<Change>, String> {
    let mut changes = Vec::new();
    let removed = |item| Change {
        item,
        renamed_to: None,
    };
    if let Some(server) = table.get_mut("server").and_then(toml::Value::as_table_mut) {
        for (key, item) in UNUSED_SERVER_KEYS {
            if server.remove(key).is_some() {
                changes.push(removed(item));
            }
        }
    }
    if let Some(transport) = table
        .get_mut("transport")
        .and_then(toml::Value::as_table_mut)
    {
        if transport.remove("stdio").is_some() {
            changes.push(removed("[transport.stdio]"));
        }
        if transport.contains_key("transport_type") {
            if transport.contains_key("type") {
                return Err(BOTH_TRANSPORT_TYPES.to_string());
            }
            if let Some(value) = transport.remove("transport_type") {
                transport.insert("type".to_string(), value);
                changes.push(Change {
                    item: "[transport] transport_type",
                    renamed_to: Some("type"),
                });
            }
        }
    }
    if table.get("plugins").is_some_and(toml::Value::is_table) {
        table.remove("plugins");
        changes.push(removed("[plugins] (from v0.18.1 and earlier)"));
    }
    Ok(changes)
}

/// `type`と`transport_type`の両方があるときのエラー
pub(crate) const BOTH_TRANSPORT_TYPES: &str =
    "[transport] has both type and transport_type, which mean the same. Keep only type";

/// 版1から版2へ（文字）。変えない行は、コメント・空白もそのまま残す
fn version_1_text(content: &str) -> Result<String, String> {
    let document = parse(content)?;
    let root = document.as_table();
    let mut renames = Vec::new();
    let mut lines = Vec::new();
    if let Some(Item::Table(server)) = root.get("server") {
        for (key, _) in UNUSED_SERVER_KEYS {
            if let Some((key, item)) = server.get_key_value(key) {
                item_lines(content, key, item, &mut lines);
            }
        }
    }
    if let Some(transport) = root.get("transport").and_then(Item::as_table_like) {
        renames.extend(
            transport
                .get_key_value("transport_type")
                .and_then(|(key, _)| key.span()),
        );
    }
    if let Some(Item::Table(transport)) = root.get("transport") {
        if let Some((key, item)) = transport.get_key_value("stdio") {
            item_lines(content, key, item, &mut lines);
        }
    }
    if let Some((key, item)) = root.get_key_value("plugins") {
        if item.is_table_like() {
            item_lines(content, key, item, &mut lines);
        }
    }

    let mut edits: Vec<(Range<usize>, &str)> = join_lines(content, lines)
        .into_iter()
        .map(|range| (range, ""))
        .collect();
    edits.extend(renames.into_iter().map(|range| (range, "type")));
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut text = content.to_string();
    for (range, replacement) in edits {
        text.replace_range(range, replacement);
    }

    // `server = { bind_addr = "…" }`のような1行の表からは、キーだけを消す
    let mut document: DocumentMut = text.parse().map_err(|_| cannot_read())?;
    let mut inline_changed = false;
    for (table, keys) in [
        ("server", UNUSED_SERVER_KEYS.map(|(key, _)| key).as_slice()),
        ("transport", ["stdio"].as_slice()),
    ] {
        if let Some(inline) = document.get_mut(table).and_then(Item::as_inline_table_mut) {
            for key in keys {
                inline_changed |= inline.remove(key).is_some();
            }
        }
    }
    if !inline_changed {
        return Ok(text);
    }
    // `toml_edit`は、改行をLFにそろえて書く
    let written = document.to_string();
    Ok(if text.contains("\r\n") {
        written.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        written
    })
}

/// 位置（`span`）の付いた文書
fn parse(content: &str) -> Result<Document<&str>, String> {
    Document::parse(content).map_err(|_| cannot_read())
}

fn cannot_read() -> String {
    "the config file could not be read again while updating it, so nothing was changed".to_string()
}

/// `key`と、その値（表なら、見出しと中のものすべて）がある行を`lines`に足す。
/// その行だけにあるコメントは残す
fn item_lines(content: &str, key: &Key, item: &Item, lines: &mut Vec<Range<usize>>) {
    match item {
        Item::None => {}
        Item::Value(value) => {
            if let (Some(key), Some(value)) = (key.span(), value.span()) {
                lines.push(whole_lines(content, key.start..value.end));
            }
        }
        Item::Table(table) => table_lines(content, table, lines),
        Item::ArrayOfTables(tables) => {
            for table in tables {
                table_lines(content, table, lines);
            }
        }
    }
}

fn table_lines(content: &str, table: &toml_edit::Table, lines: &mut Vec<Range<usize>>) {
    // 見出しの行。見出しの無い表（`[a.b]`だけがあるときの`a`・`a.b = 1`の
    // `a`）には無い
    if !table.is_implicit() && !table.is_dotted() {
        if let Some(span) = table.span() {
            lines.push(whole_lines(content, span.start..span.start));
        }
    }
    for (name, item) in table.iter() {
        if let Some(key) = table.key(name) {
            item_lines(content, key, item, lines);
        }
    }
}

/// `range`を含む行（改行を含む）
fn whole_lines(content: &str, range: Range<usize>) -> Range<usize> {
    let start = content[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = content[range.end..]
        .find('\n')
        .map_or(content.len(), |at| range.end + at + 1);
    start..end
}

/// 続く行をまとめる。消した跡の前後に空行が並ぶときは、後ろの1行も消す
fn join_lines(content: &str, mut lines: Vec<Range<usize>>) -> Vec<Range<usize>> {
    lines.sort_by_key(|range| range.start);
    let mut joined: Vec<Range<usize>> = Vec::new();
    for range in lines {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => joined.push(range),
        }
    }
    for range in &mut joined {
        let blank_before = content[..range.start]
            .lines()
            .next_back()
            .is_none_or(|line| line.trim().is_empty());
        if blank_before && range.end < content.len() {
            let next = whole_lines(content, range.end..range.end);
            if content[next.clone()].trim().is_empty() {
                range.end = next.end;
            }
        }
    }
    joined
}

/// 版を書く。既にあれば値だけを変え、無ければ、最初のコメントの後に足す
fn write_version(content: &str) -> Result<String, String> {
    let document = parse(content)?;
    let mut text = content.to_string();
    if let Some(span) = document
        .as_table()
        .get(VERSION_KEY)
        .and_then(Item::as_value)
        .and_then(toml_edit::Value::span)
    {
        text.replace_range(span, &CURRENT_VERSION.to_string());
        return Ok(text);
    }
    // ファイルの説明（最初のコメントの塊。次が空行のもの）の後。直後に設定が
    // 続くコメントは、その設定の説明なので、その前に書く
    let mut at = 0;
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        offset += line.len();
        if line.trim_start().starts_with('#') {
            continue;
        }
        if line.trim().is_empty() && offset > line.len() {
            at = offset;
        }
        break;
    }
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    text.insert_str(
        at,
        &format!("{VERSION_KEY} = {CURRENT_VERSION}{newline}{newline}"),
    );
    Ok(text)
}

/// 引数が求めること
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Migrate {
        config: Option<String>,
        dry_run: bool,
    },
}

fn parse_args(args: &[String]) -> Result<Action, String> {
    let usage = format!("See `mcp-rs {SUBCOMMAND} --help`.");
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        return Ok(Action::Help);
    }
    let mut rest = args.iter();
    match rest.next().map(String::as_str) {
        Some("migrate") => {}
        Some(other) => return Err(format!("unknown action '{other}' (use migrate). {usage}")),
        None => return Err(format!("{SUBCOMMAND} needs an action: migrate. {usage}")),
    }
    let mut config = None;
    let mut dry_run = false;
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--config" => match rest.next() {
                Some(path) if !path.is_empty() => config = Some(path.clone()),
                _ => return Err(format!("--config needs a path. {usage}")),
            },
            _ => match arg.strip_prefix("--config=") {
                Some(path) if !path.is_empty() => config = Some(path.to_string()),
                Some(_) => return Err(format!("--config needs a path. {usage}")),
                None => return Err(format!("unknown argument '{arg}'. {usage}")),
            },
        }
    }
    Ok(Action::Migrate { config, dry_run })
}

/// サブコマンドを実行する。`args`は、サブコマンドの名前より後ろの引数
pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    match parse_args(args)? {
        Action::Help => println!("{HELP}"),
        Action::Migrate { config, dry_run } => {
            let path = crate::plugin_command::config_path(config)?;
            println!("{}", migrate_file(&path, dry_run)?);
        }
    }
    Ok(())
}

/// 設定ファイルを今の版にし、何をしたかを返す。`dry_run`なら書かない
fn migrate_file(path: &Path, dry_run: bool) -> Result<String, Box<dyn std::error::Error>> {
    // 無いファイルのために、ロックのファイルを作らない
    crate::plugin_command::read_config(path)?;
    let lock = if dry_run {
        None
    } else {
        Some(crate::init::lock_config(path)?)
    };
    let content = crate::plugin_command::read_config(path)?;
    let Some(migration) = migrate(&content)? else {
        return Ok(format!(
            "{} is already in the current form ({VERSION_KEY} = {CURRENT_VERSION}). Nothing to change.",
            path.display()
        ));
    };
    let backup: Option<PathBuf> = if dry_run {
        None
    } else {
        let backup = crate::init::make_backup(path, true)?;
        crate::init::write_atomically(path, &migration.content, true)?;
        Some(backup)
    };
    drop(lock);

    let mut lines = vec![format!(
        "{} {}{}:",
        if dry_run { "Would update" } else { "Updated" },
        path.display(),
        if migration.from == CURRENT_VERSION {
            String::new()
        } else {
            format!(" from version {} to {CURRENT_VERSION}", migration.from)
        }
    )];
    lines.extend(
        migration
            .changes
            .iter()
            .map(|change| format!("- {}", change.describe())),
    );
    if migration.from != CURRENT_VERSION {
        lines.push(format!("- write {VERSION_KEY} = {CURRENT_VERSION}"));
    }
    lines.push(match backup {
        Some(backup) => format!("The previous file is kept as {}.", backup.display()),
        None => "Nothing was written (--dry-run).".to_string(),
    });
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = r#"# My mcp-rs config
# (written by hand)

[server]
# where to listen
bind_addr = "127.0.0.1:8080"
stdio = false   # not HTTP
log_level = "info" # keep me

# --- transport ---
[transport]
transport_type = "stdio"   # for Claude

[transport.stdio]
buffer_size = 8192
framing_method = "content-length"

[transport.http]
port = 8080

[plugins]
enabled = true
paths = [
  "a",
  "b",
]

[plugins.registry]
token = "secret-token"

# WordPress
[handlers.wordpress]
url = "https://example.com"
"#;

    const NEW: &str = r#"# My mcp-rs config
# (written by hand)

config_version = 2

[server]
# where to listen
log_level = "info" # keep me

# --- transport ---
[transport]
type = "stdio"   # for Claude

[transport.http]
port = 8080

# WordPress
[handlers.wordpress]
url = "https://example.com"
"#;

    fn migrated(content: &str) -> String {
        migrate(content).unwrap().unwrap().content
    }

    #[test]
    fn test_version_1_to_2_keeps_the_rest_as_written() {
        let migration = migrate(OLD).unwrap().unwrap();
        assert_eq!(migration.content, NEW);
        assert_eq!(migration.from, 1);
        let items: Vec<&str> = migration.changes.iter().map(|c| c.item).collect();
        assert_eq!(
            items,
            [
                "[server] bind_addr",
                "[server] stdio",
                "[transport.stdio]",
                "[transport] transport_type",
                "[plugins] (from v0.18.1 and earlier)",
            ]
        );
        // もう1度は変えない
        assert!(migrate(NEW).unwrap().is_none());
    }

    /// CRLF・BOMのファイル（Windowsのメモ帳等）も、そのまま残す
    #[test]
    fn test_crlf_and_bom_are_kept() {
        let crlf = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
        assert_eq!(migrated(&crlf(OLD)), crlf(NEW));
        // 1行の表からキーを消すときも（PR #968のレビュー）
        let inline = "# a\n\nserver = { bind_addr = \"x\", log_level = \"info\" }\n\n# b\n[transport]\ntype = \"stdio\"\n";
        assert_eq!(migrated(&crlf(inline)), crlf(&migrated(inline)));
        assert!(!migrated(inline).contains('\r'));
    }

    /// 版2に残っている古い書き方も、知らせて直す（PR #968のレビュー）
    #[test]
    fn test_leftovers_in_the_current_version() {
        let old =
            "config_version = 2\n\n[transport]\ntransport_type = \"stdio\"\n\n[plugins]\na = 1\n";
        let notice = check_content(old, "c.toml").unwrap().unwrap();
        assert!(notice.contains("transport_type"), "{notice}");
        let migration = migrate(old).unwrap().unwrap();
        assert_eq!(
            migration.content,
            "config_version = 2\n\n[transport]\ntype = \"stdio\"\n\n"
        );
        assert!(migrate(&migration.content).unwrap().is_none());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, old).unwrap();
        let shown = migrate_file(&path, false).unwrap();
        assert!(shown.contains("to type"), "{shown}");
        assert!(!shown.contains("from version"), "{shown}");
        assert!(!shown.contains("write config_version"), "{shown}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), migration.content);
    }

    /// ほかの値がTOMLの表として読めなくても、版は確かめる（PR #968のレビュー）
    #[test]
    fn test_version_is_checked_even_if_another_value_cannot_be_read() {
        let content = |version: &str| {
            format!("config_version = {version}\nother = 9223372036854775808\n[server]\n")
        };
        for (version, expected) in [
            ("3", "for a newer mcp-rs"),
            ("9223372036854775808", "line 1, column 18"),
        ] {
            let error = check_content(&content(version), "c.toml").unwrap_err();
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(check_content(&content("2"), "c.toml"), Ok(None));
    }

    #[test]
    fn test_other_ways_of_writing() {
        for (old, new) in [
            // 1行の表
            (
                "server = { bind_addr = \"x\", log_level = \"info\" }\ntransport = { transport_type = \"http\", stdio = { a = 1 } }\nplugins = { a = 1 }\n",
                "config_version = 2\n\nserver = { log_level = \"info\" }\ntransport = { type = \"http\" }\n",
            ),
            // `.`でつないだキー・引用符の付いたキー
            (
                "server.log_level = \"info\"\nserver.stdio = true\ntransport.\"transport_type\" = \"stdio\"\nplugins.a.b = 1\n",
                "config_version = 2\n\nserver.log_level = \"info\"\ntransport.type = \"stdio\"\n",
            ),
            // 版1と書いてある・見出しだけのコメント
            (
                "config_version = 1 # form\n[transport]\ntype = \"stdio\"\n",
                "config_version = 2 # form\n[transport]\ntype = \"stdio\"\n",
            ),
            // 最初のコメントが、次の設定の説明
            (
                "# the server\n[server]\n",
                "config_version = 2\n\n# the server\n[server]\n",
            ),
            // 改行で終わらない・空
            ("[server]\nstdio = true", "config_version = 2\n\n[server]\n"),
            ("", "config_version = 2\n\n"),
        ] {
            let text = migrated(old);
            // 1行の表の中の空白は、書き換えると変わることがある
            assert_eq!(
                text.parse::<toml::Table>().unwrap(),
                new.parse::<toml::Table>().unwrap(),
                "{text}"
            );
            if !old.contains('{') {
                assert_eq!(text, new);
            }
        }
    }

    /// 今の`[[plugins]]`と、その下の表には触れない
    #[test]
    fn test_plugin_entries_are_kept() {
        let content = "[transport]\ntype = \"stdio\"\n\n[[plugins]]\nname = \"a\"\ntransport_type = \"x\"\nstdio = 1\n[plugins.env]\nbind_addr = \"y\"\n";
        assert_eq!(
            migrated(content),
            format!("config_version = 2\n\n{content}")
        );
        assert_eq!(check_content(content, "c.toml"), Ok(None));
    }

    #[test]
    fn test_problems_do_not_show_values() {
        let both = "[transport]\ntype = \"stdio\"\ntransport_type = \"http\"\n";
        assert_eq!(migrate(both).unwrap_err(), BOTH_TRANSPORT_TYPES);
        let broken = migrate("[server]\npassword = \"hunter2\" x\n").unwrap_err();
        assert!(!broken.contains("hunter2"), "{broken}");
        // 古い`[plugins]`と`[[plugins]]`の両方は、TOMLとして読めない
        let conflict = migrate("[plugins]\na = 1\n[[plugins]]\nname = \"a\"\n").unwrap_err();
        assert!(conflict.contains("Delete the old [plugins]"), "{conflict}");
        // `server`の表が無くなる書き方は、手で直すよう知らせる
        let unsafe_edit = migrate("server.stdio = true\n").unwrap_err();
        assert!(unsafe_edit.contains("Edit it by hand"), "{unsafe_edit}");
    }

    #[test]
    fn test_versions_that_cannot_be_read() {
        for (content, expected) in [
            ("config_version = 3\n", "for a newer mcp-rs"),
            ("config_version = 0\n", "must be a whole number"),
            ("config_version = \"2\"\n", "must be a whole number"),
        ] {
            for error in [
                check_content(content, "c.toml").unwrap_err(),
                migrate(content).unwrap_err(),
            ] {
                assert!(error.contains(expected), "{error}");
            }
        }
    }

    #[test]
    fn test_notice_only_for_an_old_form() {
        let notice = check_content(OLD, "c.toml").unwrap().unwrap();
        assert!(notice.contains("[server] bind_addr"), "{notice}");
        assert!(notice.contains("migrate --config \"c.toml\""), "{notice}");
        assert!(!notice.contains("secret-token"), "{notice}");
        // 版が書いてないだけなら、知らせない
        assert_eq!(check_content("[server]\n", "c.toml"), Ok(None));
        assert_eq!(check_content(NEW, "c.toml"), Ok(None));
    }

    #[test]
    fn test_migrate_file_keeps_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, OLD).unwrap();

        let shown = migrate_file(&path, true).unwrap();
        assert!(shown.contains("Would update"), "{shown}");
        assert!(!shown.contains("secret-token"), "{shown}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), OLD);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        let shown = migrate_file(&path, false).unwrap();
        assert!(
            shown.contains("rename [transport] transport_type to type"),
            "{shown}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), NEW);
        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.display().to_string().contains(".bak-"))
            .unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), OLD);

        let shown = migrate_file(&path, false).unwrap();
        assert!(shown.contains("already in the current form"), "{shown}");
        assert!(migrate_file(&dir.path().join("none.toml"), false).is_err());
    }

    #[test]
    fn test_parse_args() {
        let parse =
            |args: &[&str]| parse_args(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert_eq!(
            parse(&["migrate"]),
            Ok(Action::Migrate {
                config: None,
                dry_run: false
            })
        );
        for args in [
            ["migrate", "--dry-run", "--config", "a.toml"].as_slice(),
            &["migrate", "--config=a.toml", "--dry-run"],
        ] {
            assert_eq!(
                parse(args),
                Ok(Action::Migrate {
                    config: Some("a.toml".to_string()),
                    dry_run: true
                })
            );
        }
        assert_eq!(parse(&["migrate", "--help"]), Ok(Action::Help));
        for args in [
            [].as_slice(),
            &["update"],
            &["migrate", "x"],
            &["migrate", "--config"],
            &["migrate", "--config="],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    /// 配っている設定の例は、今の版で書く
    #[test]
    fn test_shipped_config_files_are_current() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![root.join("packaging/mcpb/config.toml")];
        for folder in ["development", "examples", "production", "templates"] {
            for entry in std::fs::read_dir(root.join("configs").join(folder)).unwrap() {
                files.push(entry.unwrap().path());
            }
        }
        let mut checked = 0;
        for file in files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "toml"))
        {
            let table: toml::Table = std::fs::read_to_string(file).unwrap().parse().unwrap();
            // MFA・WAFの例は、mcp-rsの設定ファイルではない
            if !table.contains_key("transport") {
                continue;
            }
            assert_eq!(
                table.get(VERSION_KEY).and_then(toml::Value::as_integer),
                Some(CURRENT_VERSION),
                "{}",
                file.display()
            );
            assert!(upgrade_table(&mut table.clone()).unwrap().is_empty());
            checked += 1;
        }
        assert!(checked >= 11, "{checked}");
    }
}
