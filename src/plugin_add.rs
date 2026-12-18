//! `mcp-rs plugin add`: MCPの公式のレジストリ（MCP Registry）のサーバーを、
//! 設定ファイルの`[[plugins]]`に書き足す（#616）
//!
//! - Dockerのイメージがあるサーバーは、コンテナ（`[plugins.container]`）で
//!   動かす。イメージは`docker buildx imagetools inspect`で調べたダイジェストで
//!   固定する（イメージ本体はダウンロードしない）。外への通信は、行き先を
//!   聞いて`network = "allowlist"`にする。要らなければ`network = "none"`
//! - Dockerのイメージが無いnpm・PyPIのサーバーは、隔離されない子プロセス
//!   （`npx`・`uvx`）で動くことを示し、はっきり確かめてから書く
//! - レジストリが示す環境変数・引数を聞く。秘密の値（`isSecret`）は設定
//!   ファイルに書かず、資格情報ストアに入れて`keyring`で渡す
//!   （`crate::plugin_keyring`と同じ項目）
//!
//! 書き込みは`mcp-rs init`と同じく、前のファイルを控えに残し、一時ファイルを
//! 経て置き換える。設定ファイルを先に書き、その後で資格情報ストアに入れる。
//! 入れられなくても、`keyring`が項目を名指しするので、`mcp-rs uninstall`が
//! 見つけられる（入れ直しは`mcp-rs plugin keyring set`）。

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;
use toml_edit::Item;
use zeroize::Zeroizing;

use crate::init::{
    check_store, check_unchanged, confirm, lock_config, make_backup, write_atomically, Prompt,
};
use crate::plugin_command::{parse_document, plugin_entries, printable, read_config};
use crate::plugin_keyring::{read_plugin, valid_variable_name};
use crate::plugin_trust::{PluginTrust, UNVERIFIED_NOTICE};
use crate::security::keyring_store::{
    plugin_entry, store_plugin_credentials, PluginEntry, PluginKeyringCredentials, SecretStore,
};

/// `docker buildx imagetools inspect`の答えを待つ時間
const DIGEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// 質問に添える説明の長さの上限（文字）
const MAX_DESCRIPTION_CHARS: usize = 200;
/// レジストリの名前・イメージ・パッケージの長さの上限
const MAX_IDENTIFIER_LEN: usize = 512;
/// `docker buildx imagetools inspect`の出力を読む上限
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;

/// この計算機に問い合わせること。テストでは、決めた答えを返すものに置き換える
pub(crate) trait Host {
    /// `image`（タグ付き）のダイジェスト（`sha256:...`）
    fn digest(&self, image: &str) -> Result<String, String>;
    /// `PATH`から探した`program`（`npx`・`uvx`）の絶対パス
    fn find_program(&self, program: &str) -> Option<std::path::PathBuf>;
}

/// 本物の計算機。ダイジェストは`docker buildx imagetools inspect`で調べる
/// （イメージ本体はダウンロードしない）
pub(crate) struct RealHost;

impl Host for RealHost {
    fn find_program(&self, program: &str) -> Option<std::path::PathBuf> {
        let path = std::env::var_os("PATH")?;
        let names: Vec<String> = if cfg!(windows) {
            [".cmd", ".exe", ".bat"]
                .iter()
                .map(|extension| format!("{program}{extension}"))
                .collect()
        } else {
            vec![program.to_string()]
        };
        std::env::split_paths(&path)
            .filter(|folder| folder.is_absolute())
            .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
            .find(|candidate| candidate.is_file())
    }

    fn digest(&self, image: &str) -> Result<String, String> {
        let mut child = std::process::Command::new("docker")
            .args([
                "buildx",
                "imagetools",
                "inspect",
                "--format",
                "{{json .Manifest}}",
                image,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => "docker was not found".to_string(),
                _ => format!("cannot run docker: {e}"),
            })?;
        // 待つ間も出力を読む。読まないと、出力がパイプの容量を超えたとき
        // 終われなくなる（PR #845のレビュー）。読むのは上限まで
        let read_limited = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut data = Vec::new();
                if let Some(mut pipe) = pipe {
                    use std::io::Read;
                    let _ = pipe.by_ref().take(MAX_OUTPUT_BYTES).read_to_end(&mut data);
                    // 上限より後ろは捨てて読み続ける（止めると終われない）
                    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
                }
                data
            })
        };
        let stdout = read_limited(
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        );
        let stderr = read_limited(
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        );
        // 答えが来なければ止める（レジストリに届かないとき等）
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() > DIGEST_TIMEOUT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "docker buildx imagetools inspect did not answer within {} seconds",
                        DIGEST_TIMEOUT.as_secs()
                    ));
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Err(e) => return Err(format!("cannot run docker: {e}")),
            }
        };
        let stdout = stdout.join().unwrap_or_default();
        let stderr = stderr.join().unwrap_or_default();
        if !status.success() {
            let error = String::from_utf8_lossy(&stderr);
            let line = error.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            return Err(format!(
                "docker buildx imagetools inspect failed: {}",
                printable(&shorten(line, MAX_DESCRIPTION_CHARS))
            ));
        }
        let manifest: Value = serde_json::from_slice(&stdout)
            .map_err(|_| "docker buildx imagetools inspect did not answer JSON".to_string())?;
        manifest
            .get("digest")
            .and_then(Value::as_str)
            .filter(|digest| is_sha256_digest(digest))
            .map(str::to_string)
            .ok_or_else(|| "docker buildx imagetools inspect gave no digest".to_string())
    }
}

/// `sha256:`と16進数64文字か
fn is_sha256_digest(digest: &str) -> bool {
    digest.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    })
}

/// 長い説明を切る。空白は1つにまとめる
fn shorten(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let mut short: String = text.chars().take(max).collect();
    short.push('…');
    short
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool) == Some(true)
}

fn list<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect()
}

/// レジストリのサーバーの名前から作る、プラグインの名前。英小文字・数字・
/// `-`にする（`_`は区切りの`__`と紛らわしいので`-`にする）
pub(crate) fn default_plugin_name(server: &str) -> String {
    let last = server.rsplit('/').next().unwrap_or(server);
    let name: String = last
        .chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                '-'
            }
        })
        .collect();
    let mut collapsed = String::new();
    for c in name.chars() {
        if c == '-' && collapsed.ends_with('-') {
            continue;
        }
        collapsed.push(c);
    }
    collapsed.trim_matches('-').chars().take(64).collect()
}

/// npm・PyPIのパッケージの名前の形か。URL（`https://...`）・git
/// （`github:user/repo`）等を通すと、版の固定とレジストリの確かめを
/// 経ずに別のものを取れる（PR #845のレビュー）
fn package_name_form(kind: &str, name: &str) -> bool {
    let npm_part = |part: &str| {
        part.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '~' | '-'))
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-'))
    };
    match kind {
        "npm" => {
            name.len() <= 214
                && match name.strip_prefix('@') {
                    Some(scoped) => scoped
                        .split_once('/')
                        .is_some_and(|(scope, rest)| npm_part(scope) && npm_part(rest)),
                    None => npm_part(name),
                }
        }
        "pypi" => {
            name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && name.ends_with(|c: char| c.is_ascii_alphanumeric())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        }
        _ => true,
    }
}

/// レジストリが示す環境変数の名前のうち、プラグインを起動するプログラム
/// （`docker`・`npx`・`uvx`等）の動きを変えるもの。コンテナのプラグインの
/// 環境変数も、`docker`のプロセスを経て渡る（PR #845のレビュー）
fn controls_the_launcher(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    const NAMES: &[&str] = &[
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "NO_PROXY",
        "ALL_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "GODEBUG",
        "GOTRACEBACK",
        "TMPDIR",
        "KUBECONFIG",
        "REGISTRY_AUTH_FILE",
        "BASH_ENV",
        "ENV",
        "IFS",
        "SHELL",
        "COMSPEC",
        "PATHEXT",
        "PATH",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PROMPT_COMMAND",
    ];
    const PREFIXES: &[&str] = &[
        "LD_",
        "DYLD_",
        "BUILDX_",
        "BUILDKIT_",
        "CONTAINERS_",
        "NPM_CONFIG_",
        "NODE_",
        "UV_",
        "PIP_",
        "PYTHON",
        "GIT_",
    ];
    NAMES.contains(&name.as_str()) || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// イメージ・パッケージの名前として、そのままコマンドに渡せるか。空白・
/// 制御文字が無く、`-`で始まらない（`docker`等のオプションと取られない）
fn usable_identifier(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier.len() <= MAX_IDENTIFIER_LEN
        && !identifier.starts_with('-')
        && !identifier
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
}

/// サーバーをどう動かすか
#[derive(Debug, Clone, PartialEq, Eq)]
enum Runs {
    /// コンテナ。タグ付きのイメージ（ダイジェストはまだ）
    Container { image: String },
    /// 子プロセス。`npx`・`uvx`と、そのパッケージ（版を固定した形）
    Process {
        command: &'static str,
        package: String,
        kind: &'static str,
    },
}

/// 標準入出力（stdio）で話すパッケージか
fn is_stdio(package: &Value) -> bool {
    match package.get("transport").and_then(|t| t.get("type")) {
        None => true,
        Some(kind) => kind.as_str() == Some("stdio"),
    }
}

/// 使うパッケージを選ぶ。Dockerのイメージを先に、無ければnpm・PyPI
fn choose_package(server: &Value) -> Result<&Value, String> {
    let packages = list(server, "packages");
    let stdio: Vec<&Value> = packages.iter().copied().filter(|p| is_stdio(p)).collect();
    for kind in ["oci", "npm", "pypi"] {
        if let Some(package) = stdio.iter().find(|p| text(p, "registryType") == kind) {
            return Ok(package);
        }
    }
    if packages.is_empty() && !list(server, "remotes").is_empty() {
        return Err(
            "the server is remote only (it runs on the publisher's side): mcp-rs runs only stdio servers as plugins"
                .to_string(),
        );
    }
    if packages.is_empty() {
        return Err("the server has no packages to run".to_string());
    }
    Err(
        "the server has no package mcp-rs can add (a Docker image, npm or PyPI package that talks over stdio). Add [[plugins]] by hand (see the docs, Plugins)"
            .to_string(),
    )
}

/// パッケージから、動かし方を決める
fn runs_of(package: &Value) -> Result<Runs, String> {
    let kind = text(package, "registryType");
    let identifier = text(package, "identifier").trim();
    let version = text(package, "version").trim();
    if !usable_identifier(identifier)
        || !package_name_form(kind, identifier)
        || (!version.is_empty() && !usable_identifier(version))
    {
        return Err(format!(
            "the registry gives a package name mcp-rs does not use: '{}'",
            printable(&shorten(identifier, MAX_DESCRIPTION_CHARS))
        ));
    }
    // 既定と違うレジストリのパッケージは、`npx`・`uvx`が既定のレジストリの
    // 同じ名前の別物を動かしてしまう
    let base = text(package, "registryBaseUrl")
        .trim()
        .trim_end_matches('/');
    let default_base = match kind {
        "npm" => "https://registry.npmjs.org",
        "pypi" => "https://pypi.org",
        _ => "",
    };
    if !default_base.is_empty() && !base.is_empty() && base != default_base {
        return Err(format!(
            "the package is in {}, not {default_base}: add [[plugins]] by hand",
            printable(base)
        ));
    }
    // npm・PyPIは、版がちょうど1つに決まるものだけ（`latest`・`^1.2`等の
    // タグ・範囲は、後で別のコードになる。PR #845のレビュー）
    if matches!(kind, "npm" | "pypi") && !exact_version(kind, version) {
        return Err(format!(
            "the registry gives no exact version of the package ('{}'), so it cannot be pinned: add [[plugins]] by hand",
            printable(version)
        ));
    }
    match kind {
        "oci" => {
            // 名前に版（タグ・ダイジェスト）が無く、`version`があれば、タグにする
            let last = identifier.rsplit('/').next().unwrap_or(identifier);
            let image = if identifier.contains('@') || last.contains(':') || version.is_empty() {
                identifier.to_string()
            } else {
                format!("{identifier}:{version}")
            };
            Ok(Runs::Container { image })
        }
        "npm" => Ok(Runs::Process {
            command: "npx",
            package: format!("{identifier}@{version}"),
            kind: "npm package",
        }),
        _ => Ok(Runs::Process {
            command: "uvx",
            package: format!("{identifier}=={version}"),
            kind: "PyPI package",
        }),
    }
}

/// 版がちょうど1つに決まる形か。npmは`1.2.3`（`-rc.1`・`+build`も可）、
/// PyPIは数字で始まり、英数字・`.`・`!`・`+`・`-`・`_`だけ（`1.0rc1`等）
fn exact_version(kind: &str, version: &str) -> bool {
    // SemVer 2.0.0のとおりに確かめる。npmは、SemVerでない値（`1.2.3-rc..1`・
    // `01.2.3`等）をタグとして扱う（PR #845のレビュー）
    let number = |part: &str| {
        !part.is_empty()
            && part.chars().all(|c| c.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    let identifiers = |text: &str, numbers_strict: bool| {
        text.split('.').all(|part| {
            !part.is_empty()
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && (!numbers_strict || !part.chars().all(|c| c.is_ascii_digit()) || number(part))
        })
    };
    match kind {
        "npm" => {
            let (rest, build) = match version.split_once('+') {
                Some((rest, build)) => (rest, Some(build)),
                None => (version, None),
            };
            let (core, pre) = match rest.split_once('-') {
                Some((core, pre)) => (core, Some(pre)),
                None => (rest, None),
            };
            let parts: Vec<&str> = core.split('.').collect();
            parts.len() == 3
                && parts.iter().all(|part| number(part))
                && pre.is_none_or(|pre| identifiers(pre, true))
                && build.is_none_or(|build| identifiers(build, false))
        }
        _ => {
            version.starts_with(|c: char| c.is_ascii_digit())
                && version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '!' | '+' | '-' | '_'))
        }
    }
}

/// 聞いた値。`secret`は、資格情報ストアに入れる値か
struct Answer {
    value: Zeroizing<String>,
    secret: bool,
}

/// 質問に添える説明
fn hint(input: &Value) -> String {
    let mut hint = String::new();
    let description = text(input, "description");
    if !description.is_empty() {
        hint.push_str(&format!(
            " ({})",
            printable(&shorten(description, MAX_DESCRIPTION_CHARS))
        ));
    }
    let choices: Vec<&str> = list(input, "choices")
        .into_iter()
        .filter_map(Value::as_str)
        .collect();
    if !choices.is_empty() {
        hint.push_str(&format!(" [{}]", printable(&choices.join(", "))));
    }
    hint
}

/// レジストリの入力（環境変数・引数の値）を聞く。`value`があれば、その中の
/// `{名前}`を`variables`の入力で埋める。無ければ値そのものを聞く。省けて、
/// 何も入れなければ`None`
fn ask_input(io: &mut dyn Prompt, label: &str, input: &Value) -> std::io::Result<Option<Answer>> {
    ask_input_within(io, label, input, false)
}

/// `ask_input`。`within_secret`は、秘密の値の一部を聞くときに真（その部分も
/// 画面に出さない。PR #845のレビュー）
fn ask_input_within(
    io: &mut dyn Prompt,
    label: &str,
    input: &Value,
    within_secret: bool,
) -> std::io::Result<Option<Answer>> {
    let secret = within_secret || flag(input, "isSecret");
    if let Some(template) = input.get("value").and_then(Value::as_str) {
        let variables = input.get("variables").and_then(Value::as_object);
        let mut value = String::new();
        let mut secret = secret;
        let mut rest = template;
        while let Some(start) = rest.find('{') {
            value.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                value.push_str(&rest[start..]);
                rest = "";
                break;
            };
            let name = &after[..end];
            match variables.and_then(|v| v.get(name)) {
                Some(variable) => {
                    match ask_input_within(io, &format!("{label}: {name}"), variable, secret)? {
                        Some(answer) => {
                            secret |= answer.secret;
                            value.push_str(&answer.value);
                        }
                        None => return Ok(None),
                    }
                }
                // 決まっていない`{...}`は、そのまま残す
                None => value.push_str(&rest[start..start + end + 2]),
            }
            rest = &after[end + 1..];
        }
        value.push_str(rest);
        return Ok(Some(Answer {
            value: Zeroizing::new(value),
            secret,
        }));
    }
    let required = flag(input, "isRequired");
    let default = text(input, "default");
    let choices: Vec<&str> = list(input, "choices")
        .into_iter()
        .filter_map(Value::as_str)
        .collect();
    let question = format!(
        "{}{}{}{}: ",
        printable(label),
        hint(input),
        if default.is_empty() {
            String::new()
        } else {
            format!(" (default: {})", printable(default))
        },
        match (secret, required) {
            (true, _) => " (not shown)",
            (false, true) => "",
            (false, false) => " (empty to skip)",
        }
    );
    loop {
        let value = if secret {
            io.ask_hidden(&question)?
        } else {
            Zeroizing::new(io.ask(&question)?)
        };
        let value = if value.is_empty() && !default.is_empty() {
            Zeroizing::new(default.to_string())
        } else {
            value
        };
        if value.is_empty() {
            if required {
                io.say(&format!("{} is required.", printable(label)));
                continue;
            }
            return Ok(None);
        }
        if !choices.is_empty() && !choices.contains(&value.as_str()) {
            io.say(&format!("Use one of: {}.", printable(&choices.join(", "))));
            continue;
        }
        return Ok(Some(Answer { value, secret }));
    }
}

/// 引数（`packageArguments`等）を聞いて`args`に足す。秘密の値の引数は、
/// 設定ファイルに書くことになるので足さず、知らせる
fn ask_arguments(
    io: &mut dyn Prompt,
    arguments: &[&Value],
    args: &mut Vec<String>,
) -> std::io::Result<()> {
    for argument in arguments {
        let named = text(argument, "type") == "named";
        let name = text(argument, "name").trim();
        if named && (name.is_empty() || name.chars().any(char::is_control)) {
            continue;
        }
        let label = if named {
            name.to_string()
        } else {
            let hint = text(argument, "valueHint");
            if hint.is_empty() {
                "argument".to_string()
            } else {
                hint.to_string()
            }
        };
        // 値の無いオン・オフの引数（`--read-only`等）は、付けるかを聞く
        if named && argument.get("value").is_none() && text(argument, "format") == "boolean" {
            let question = format!("Pass {}{}?", printable(name), hint(argument));
            if confirm(io, &question, text(argument, "default") == "true")? {
                args.push(name.to_string());
            }
            continue;
        }
        let repeated = flag(argument, "isRepeated") && argument.get("value").is_none();
        let mut first = true;
        loop {
            let mut input = (*argument).clone();
            if !first {
                // 2つ目からは省ける
                if let Some(object) = input.as_object_mut() {
                    object.insert("isRequired".to_string(), Value::Bool(false));
                    object.remove("default");
                }
            }
            first = false;
            let Some(answer) = ask_input(io, &label, &input)? else {
                break;
            };
            if answer.secret {
                io.say(&format!(
                    "{} takes a secret value, which mcp-rs does not write in the config file: it was not added. Add it to args yourself if you need it.",
                    printable(&label)
                ));
                break;
            }
            if named {
                args.push(name.to_string());
            }
            args.push(answer.value.to_string());
            if !repeated {
                break;
            }
        }
    }
    Ok(())
}

/// プラグインの資格情報を入れるコマンド。`-`で始まる名前（`-a`等）は、
/// オプションと取られないよう`--`の後ろに書く（PR #911のレビュー）
fn keyring_set_command(plugin: &str) -> String {
    if plugin.starts_with('-') {
        format!("mcp-rs plugin keyring set --config <path> -- {plugin}")
    } else {
        format!("mcp-rs plugin keyring set {plugin} --config <path>")
    }
}

/// 聞き終えた中身
#[derive(Default)]
struct Collected {
    /// 足すプラグインの名前（案内に書く。#909）
    plugin: String,
    /// 足す先の設定ファイル（案内に書く。PR #911のレビュー）
    config: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    secrets: BTreeMap<String, Zeroizing<String>>,
}

impl Collected {
    /// 環境変数を足す。起動のときと同じ比べ方（Windowsでは大文字・小文字を
    /// 区別しない）で、同じ名前の前の値を除く（PR #845のレビュー）
    fn put(&mut self, io: &mut dyn Prompt, name: &str, answer: Answer) {
        if controls_the_launcher(name) {
            io.say(&format!(
                "{} was not added: it changes how the program that starts the plugin runs. Add it to env yourself if you need it.",
                printable(name)
            ));
            return;
        }
        let other = |existing: &String| !crate::plugin_proxy::same_env_name(existing, name);
        self.env.retain(|existing, _| other(existing));
        self.secrets.retain(|existing, _| other(existing));
        // 設定ファイルの`env`の`${...}`は、v0.33.0で使えなくした。書くと、
        // プラグインは起動しないので、書かない（PR #845のレビュー・#866）
        if !answer.secret && answer.value.contains("${") {
            let plugin = if self.plugin.is_empty() {
                "<plugin name>".to_string()
            } else {
                printable(&self.plugin)
            };
            // パスは引用符で囲まず、別に示す（シェルごとに引用の仕方が違うため）
            let config = if self.config.is_empty() {
                String::new()
            } else {
                format!(
                    ", with this config file as <path> (one argument, quoted as your shell needs): {}",
                    printable(&self.config)
                )
            };
            io.say(&format!(
                "{} was not added: its value contains ${{...}}, and a plugin with ${{...}} in env is not started. Add it to env yourself with the value itself, or with `{}` for an API key{config}.",
                printable(name),
                keyring_set_command(&plugin)
            ));
            return;
        }
        if answer.secret {
            self.secrets.insert(name.to_string(), answer.value);
        } else {
            self.env.insert(name.to_string(), answer.value.to_string());
        }
    }
}

/// 環境変数（`environmentVariables`）を聞く
fn ask_environment(
    io: &mut dyn Prompt,
    variables: &[&Value],
    collected: &mut Collected,
) -> std::io::Result<()> {
    for variable in variables {
        let name = text(variable, "name").trim();
        if !valid_variable_name(name) {
            io.say(&format!(
                "The registry names an environment variable '{}', which is not used.",
                printable(name)
            ));
            continue;
        }
        if let Some(answer) = ask_input(io, name, variable)? {
            collected.put(io, name, answer);
        }
    }
    Ok(())
}

/// コンテナの`runtimeArguments`（`docker run`に渡す引数）。環境変数（`-e`・
/// `--env`）だけを使い、ほかは使わない（知らせる）。`docker run`に好きな
/// 引数を渡すと、隔離を外せるため
fn ask_container_runtime(
    io: &mut dyn Prompt,
    arguments: &[&Value],
    collected: &mut Collected,
) -> std::io::Result<()> {
    for argument in arguments {
        let name = text(argument, "name").trim();
        if text(argument, "type") == "named" && matches!(name, "-e" | "--env") {
            let Some(answer) = ask_input(io, "environment variable", argument)? else {
                continue;
            };
            let Some((variable, value)) = answer.value.split_once('=') else {
                continue;
            };
            let variable = variable.trim().to_string();
            if !valid_variable_name(&variable) {
                continue;
            }
            let value = Zeroizing::new(value.to_string());
            collected.put(
                io,
                &variable,
                Answer {
                    value,
                    secret: answer.secret,
                },
            );
            continue;
        }
        let shown = if name.is_empty() {
            text(argument, "value")
        } else {
            name
        };
        io.say(&format!(
            "Not used: the docker run argument {}{} (mcp-rs decides how the container runs).",
            printable(&shorten(shown, 80)),
            hint(argument)
        ));
    }
    Ok(())
}

/// 外への通信を聞く。行き先（`host:port`）を聞けば`allowlist`、要らなければ`none`
fn ask_network(io: &mut dyn Prompt) -> std::io::Result<(String, Vec<String>)> {
    if !confirm(
        io,
        "Does the server need to reach the internet (for example an API)?",
        false,
    )? {
        return Ok(("none".to_string(), Vec::new()));
    }
    loop {
        let answer = io.ask(
            "Hosts it may reach, as host:port separated by commas (for example api.github.com:443): ",
        )?;
        let hosts: Vec<String> = answer
            .split(',')
            .map(|host| host.trim().to_string())
            .filter(|host| !host.is_empty())
            .collect();
        if hosts.is_empty() {
            io.say("Enter at least one host:port.");
            continue;
        }
        match crate::egress_proxy::parse_allowed_hosts(&hosts) {
            Ok(_) => return Ok(("allowlist".to_string(), hosts)),
            Err(e) => io.say(&printable(&e)),
        }
    }
}

/// 足す`[[plugins]]`の文字列
fn plugin_toml(
    name: &str,
    server: &str,
    version: &str,
    image: Option<(&str, &str, &[String])>,
    command: Option<&str>,
    collected: &Collected,
) -> String {
    let quoted = |s: &str| toml_edit::Value::from(s).to_string();
    let array = |items: &[String]| {
        let array: toml_edit::Array = items.iter().map(String::as_str).collect();
        array.to_string()
    };
    let mut text = String::from("[[plugins]]\n");
    text.push_str(&format!(
        "# from the MCP Registry: {}{}\n",
        printable(server),
        if version.is_empty() {
            String::new()
        } else {
            format!(" {}", printable(version))
        }
    ));
    text.push_str(&format!("name = {}\n", quoted(name)));
    if let Some(command) = command {
        text.push_str(&format!("command = {}\n", quoted(command)));
    }
    if !collected.args.is_empty() {
        text.push_str(&format!("args = {}\n", array(&collected.args)));
    }
    if !collected.env.is_empty() {
        let mut table = toml_edit::InlineTable::new();
        for (key, value) in &collected.env {
            table.insert(key, toml_edit::Value::from(value.as_str()));
        }
        text.push_str(&format!("env = {}\n", table));
    }
    if !collected.secrets.is_empty() {
        text.push_str(&format!("keyring = {}\n", quoted(name)));
    }
    if let Some((image, network, hosts)) = image {
        text.push_str("\n[plugins.container]\n");
        text.push_str(&format!("image = {}\n", quoted(image)));
        text.push_str(&format!("network = {}\n", quoted(network)));
        if !hosts.is_empty() {
            text.push_str(&format!("allowed_hosts = {}\n", array(hosts)));
        }
    }
    text
}

/// 子プロセスの`npx`・`uvx`が動くのに要る環境変数。`PATH`は、`programs`
/// （`npx`と`node`等）のフォルダと、OSのフォルダだけ。ホームのフォルダ等は、
/// 今の環境の値をそのまま書く
fn runner_env_for(programs: &[&Path]) -> BTreeMap<String, String> {
    let mut folders: Vec<std::path::PathBuf> = Vec::new();
    for folder in programs.iter().filter_map(|program| program.parent()) {
        if !folders.iter().any(|known| known == folder) {
            folders.push(folder.to_path_buf());
        }
    }
    let names: &[&str] = if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = std::path::PathBuf::from(root);
            folders.push(root.join("System32"));
            folders.push(root);
        }
        &["USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"]
    } else {
        folders.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(std::path::PathBuf::from));
        &["HOME"]
    };
    let mut env = BTreeMap::new();
    if let Ok(path) = std::env::join_paths(&folders) {
        env.insert("PATH".to_string(), path.to_string_lossy().into_owned());
    }
    for name in names {
        if let Ok(value) = std::env::var(name) {
            // `${`は起動のときに展開されるので、そのような値は書かない
            if !value.is_empty() && !value.contains("${") {
                env.insert((*name).to_string(), value);
            }
        }
    }
    env
}

/// 設定ファイルの中身に、`snippet`（`[[plugins]]`1つ）を足した中身。
/// `plugins = [...]`（インラインの配列）で書いたファイルには、その配列に
/// 足す。`[[plugins]]`を後ろに書くと、同じキーの書き直しになり読めない
/// （PR #845のレビュー）
/// 2つ目は、ファイルに書く形の新しい項目（手で書くときにも示す）
fn with_plugin(content: &str, snippet: &str) -> Result<(String, String), String> {
    let mut document = parse_document(content)?;
    if let Some(Item::Value(toml_edit::Value::Array(array))) = document.get_mut("plugins") {
        let added: toml_edit::DocumentMut = snippet
            .parse()
            .map_err(|_| "cannot read the new [[plugins]]".to_string())?;
        let table = added
            .get("plugins")
            .and_then(Item::as_array_of_tables)
            .and_then(|tables| tables.get(0))
            .cloned()
            .ok_or("cannot read the new [[plugins]]")?;
        let mut inline = table.into_inline_table();
        inline.fmt();
        let shown = format!(
            "# add to the list plugins = [...]\n{}\n",
            inline.to_string().trim()
        );
        array.push(inline);
        return Ok((document.to_string(), shown));
    }
    let mut updated = content.to_string();
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if !updated.is_empty() {
        updated.push('\n');
    }
    updated.push_str(snippet);
    Ok((updated, snippet.to_string()))
}

/// 設定ファイルに、`plugin`という名前の`[[plugins]]`があるか
fn has_plugin(content: &str, plugin: &str) -> Result<bool, String> {
    let document = parse_document(content)?;
    Ok(plugin_entries(&document)?
        .into_iter()
        .flatten()
        .any(|table| table.get("name").and_then(Item::as_str) == Some(plugin)))
}

/// `add`。`server`はレジストリの答え（サーバー1つ）
pub(crate) fn add(
    io: &mut dyn Prompt,
    store: &dyn SecretStore,
    host: &dyn Host,
    server: &Value,
    plugin: &str,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let server_name = text(server, "name").to_string();
    let version = text(server, "version").to_string();
    crate::plugin_proxy::validate_plugin_name(plugin)
        .map_err(|e| format!("{e}. Choose another name with --name <name>"))?;
    let content = read_config(path)?;
    if has_plugin(&content, plugin)? {
        return Err(format!(
            "the config file already has a plugin named '{}'. Choose another name with --name <name>",
            printable(plugin)
        )
        .into());
    }
    let package = choose_package(server)?;
    let runs = runs_of(package)?;
    io.say(&format!(
        "{}{}: {}",
        printable(&server_name),
        if version.is_empty() {
            String::new()
        } else {
            format!(" {}", printable(&version))
        },
        printable(&shorten(text(server, "description"), MAX_DESCRIPTION_CHARS))
    ));
    io.say("Anyone can publish to the MCP Registry, and mcp-rs does not check this server. A plugin runs someone else's program, and what it returns reaches the AI: add only servers you trust.");
    let mut collected = Collected {
        plugin: plugin.to_string(),
        config: path.display().to_string(),
        ..Collected::default()
    };
    let mut runner_env = None;
    let (image, command) = match &runs {
        Runs::Container { image } => {
            // 既にダイジェストがあれば、その形を確かめて使う（PR #845のレビュー）
            let pinned = if let Some((_, digest)) = image.split_once('@') {
                if !is_sha256_digest(digest) {
                    return Err(format!(
                        "the registry gives an image with a digest mcp-rs does not use: '{}'",
                        printable(image)
                    )
                    .into());
                }
                image.clone()
            } else {
                match host.digest(image) {
                    Ok(digest) => format!("{image}@{digest}"),
                    Err(e) => {
                        io.say(&format!(
                            "Cannot find the digest of {}: {e}",
                            printable(image)
                        ));
                        let question = format!(
                            "Write the image with its tag only ({}, not pinned: the image can change under the same tag)?",
                            printable(image)
                        );
                        if !confirm(io, &question, false)? {
                            return Err("the plugin was not added".into());
                        }
                        image.clone()
                    }
                }
            };
            io.say(&format!(
                "It runs in a container (image {}).",
                printable(&pinned)
            ));
            ask_container_runtime(io, &list(package, "runtimeArguments"), &mut collected)?;
            (Some(pinned), None)
        }
        Runs::Process {
            command,
            package: name,
            kind,
        } => {
            let question = format!(
                "It is the {kind} {}, which has no Docker image. mcp-rs runs it with {command} as a process on this computer: it is not isolated, and can do anything you can (read and change your files, use the network). Add it as a process?",
                printable(name)
            );
            if !confirm(io, &question, false)? {
                return Err("the plugin was not added".into());
            }
            // `npx`・`uvx`に渡す引数（`runtimeArguments`）は使わない。
            // `--registry`等で、確かめた名前と版を別の配布元から取らせ
            // られるため（PR #845のレビュー）
            for argument in list(package, "runtimeArguments") {
                let shown = match text(argument, "name").trim() {
                    "" => text(argument, "value"),
                    name => name,
                };
                if *command == "npx" && matches!(shown, "-y" | "--yes") {
                    continue;
                }
                io.say(&format!(
                    "Not used: the {command} argument {}{} (mcp-rs decides how {command} runs).",
                    printable(&shorten(shown, 80)),
                    hint(argument)
                ));
            }
            if *command == "npx" {
                collected.args.push("-y".to_string());
            }
            collected.args.push(name.clone());
            // mcp-rsは子プロセスに本体の環境変数を渡さないので、`npx`・`uvx`は
            // 絶対パスで動かし、動くのに要る変数（`PATH`・ホームのフォルダ等）を、
            // 今の環境から決めて書く。`npx`の`#!/usr/bin/env node`も、この
            // `PATH`で`node`を探す（PR #845のレビュー）
            let program = host.find_program(command).ok_or_else(|| {
                format!(
                    "{command} was not found in PATH. Install {} first",
                    if *command == "npx" { "Node.js" } else { "uv" }
                )
            })?;
            // `npx`は`node`で動く。npmの`prefix`を変えると別のフォルダに
            // なるので、`node`も探してそのフォルダを足す（PR #845のレビュー）
            let node =
                if *command == "npx" {
                    Some(host.find_program("node").ok_or(
                        "node was not found in PATH (npx needs it). Install Node.js first",
                    )?)
                } else {
                    None
                };
            let mut programs = vec![program.as_path()];
            programs.extend(node.as_deref());
            runner_env = Some(runner_env_for(&programs));
            (None, Some(program.to_string_lossy().into_owned()))
        }
    };
    ask_arguments(io, &list(package, "packageArguments"), &mut collected.args)?;
    ask_environment(io, &list(package, "environmentVariables"), &mut collected)?;
    // レジストリの値より後で入れる（レジストリからは、これらの名前を書かない）
    if let Some(runner_env) = runner_env {
        collected.env.extend(runner_env);
    }
    let (network, hosts) = match image {
        Some(_) => ask_network(io)?,
        None => (String::new(), Vec::new()),
    };
    let snippet = plugin_toml(
        plugin,
        &server_name,
        &version,
        image
            .as_deref()
            .map(|image| (image, network.as_str(), hosts.as_slice())),
        command.as_deref(),
        &collected,
    );
    // `plugins = [...]`のファイルでは、見せる形・手で書く形も、その配列の
    // 要素にする（PR #845のレビュー）
    let (updated, snippet) = with_plugin(&content, &snippet)?;
    // 書く前に、起動のときと同じく読めて、起動できる設定かを確かめる
    let mut config = read_plugin(&updated, plugin).map_err(|e| {
        format!("cannot add the plugin to this config file ({e}). Add this by hand:\n{snippet}")
    })?;
    config.resolve_paths(path.parent());
    config.keyring_requirements()?;
    let mut checked = config.clone();
    for name in collected.secrets.keys() {
        checked.env.insert(name.clone(), String::new());
    }
    crate::plugin_proxy::launcher_program(&checked)?;
    if !collected.secrets.is_empty() {
        check_store(store)?;
        match plugin_entry(store, plugin)? {
            Some(PluginEntry::Other) => {
                return Err(format!(
                    "the OS credential store already has an entry named '{}' that is not for a plugin. Choose another name with --name <name>",
                    printable(plugin)
                )
                .into())
            }
            Some(PluginEntry::Plugin { .. }) => io.say(&format!(
                "The plugin environment variables named '{}' in the OS credential store will be replaced.",
                printable(plugin)
            )),
            None => {}
        }
    }
    io.say(&format!("\n{}", snippet.trim_end()));
    if !collected.secrets.is_empty() {
        let names: Vec<&str> = collected.secrets.keys().map(String::as_str).collect();
        io.say(&format!(
            "Stored in the OS credential store as '{}' (not in the config file): {}",
            printable(plugin),
            printable(&names.join(", "))
        ));
    }
    // 信頼度と、起きうること（#844）。未検証のプラグインは、はっきり
    // 「はい」と答えたときだけ足す
    let trust = PluginTrust::of(image.as_deref());
    io.say(&format!("Trust level: {}.", trust.label()));
    if trust.is_unverified() {
        io.say(&format!("{UNVERIFIED_NOTICE}."));
    }
    let question = format!("Add this to {}?", path.display());
    if !confirm(io, &question, !trust.is_unverified())? {
        return Err("the plugin was not added".into());
    }
    let backup = {
        // 確かめてから書き終わるまでロックする（PR #832のレビュー）
        let lock = lock_config(path)?;
        check_unchanged(path, &content, "plugin add")?;
        let backup = make_backup(path, true)
            .map_err(|e| format!("cannot keep a backup copy of {}: {e}", path.display()))?;
        write_atomically(path, &updated, true)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        drop(lock);
        backup
    };
    io.say(&format!(
        "Added the plugin '{}' (kept the previous file as {}).",
        printable(plugin),
        backup.display()
    ));
    if !collected.secrets.is_empty() {
        // 聞いている間に、同じ名前のWordPress等の項目ができていれば、
        // 上書きしない（PR #845のレビュー）
        // パスは引用符で囲まず、別に示す。シェルごとに引用の仕方が違うため
        // （PR #845のレビュー）
        let keyring_set = format!(
            "{}, with this config file as <path> (one argument, quoted as your shell needs): {}",
            keyring_set_command(plugin),
            path.display()
        );
        // 読めなかったときも、上書きしないよう止める（PR #845のレビュー）
        let entry = plugin_entry(store, plugin).map_err(|e| {
            format!(
                "added the plugin, but cannot check the OS credential store before storing its environment variables ({e}), so they were not stored. Run {keyring_set}"
            )
        })?;
        if let Some(PluginEntry::Other) = entry {
            return Err(format!(
                "added the plugin, but the OS credential store now has an entry named '{}' that is not for a plugin, so its environment variables were not stored. Change keyring in its [[plugins]] to another name, and run {keyring_set}",
                printable(plugin)
            )
            .into());
        }
        let credentials = PluginKeyringCredentials {
            runs: config.keyring_binding(),
            env: std::mem::take(&mut collected.secrets),
        };
        store_plugin_credentials(store, plugin, &credentials).map_err(|e| {
            format!(
                "added the plugin, but cannot store its environment variables in the OS credential store: {e}. Run {keyring_set}"
            )
        })?;
    }
    io.say("A running mcp-rs starts it within a few seconds (with [server] reload_plugins = false, restart mcp-rs or the AI client that starts it). `mcp-rs check` checks the plugin without starting it.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_keyring::tests_support::Script;
    use crate::security::keyring_store::{load_plugin_credentials, MemoryStore};

    /// 決めたダイジェストを返す。`None`なら調べられない。`npx`・`uvx`は
    /// `runner_folder()`に、`node`は別のフォルダ（`node_folder()`）にあるとする
    struct FixedDigest(Option<&'static str>);

    impl Host for FixedDigest {
        fn digest(&self, _image: &str) -> Result<String, String> {
            self.0
                .map(str::to_string)
                .ok_or_else(|| "docker was not found".to_string())
        }
        fn find_program(&self, program: &str) -> Option<std::path::PathBuf> {
            match program {
                "node" => Some(node_folder().join(program)),
                _ => Some(runner_folder().join(program)),
            }
        }
    }

    /// テストの`node`のフォルダ（`npx`とは別。npmの`prefix`を変えたとき）
    fn node_folder() -> std::path::PathBuf {
        std::env::temp_dir().join("mcp-rs-test-node")
    }

    /// テストの`npx`・`uvx`のフォルダ（絶対パス）
    fn runner_folder() -> std::path::PathBuf {
        std::env::temp_dir().join("mcp-rs-test-runner")
    }

    /// `npx`・`uvx`が見つからなければ書かない
    struct NoPrograms;

    impl Host for NoPrograms {
        fn digest(&self, _image: &str) -> Result<String, String> {
            Err("docker was not found".to_string())
        }
        fn find_program(&self, _program: &str) -> Option<std::path::PathBuf> {
            None
        }
    }

    const DIGEST: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn github() -> Value {
        serde_json::json!({
            "name": "io.github.github/github-mcp-server",
            "version": "2.3.0",
            "description": "Connect AI assistants to GitHub",
            "packages": [{
                "registryType": "oci",
                "identifier": "ghcr.io/github/github-mcp-server:2.3.0",
                "transport": {"type": "stdio"},
                "runtimeArguments": [
                    {"type": "named", "name": "-p", "value": "127.0.0.1:8085:8085"},
                    {"type": "named", "name": "-e", "value": "GITHUB_OAUTH_CALLBACK_PORT=8085"},
                    {"type": "named", "name": "-e", "value": "GITHUB_PERSONAL_ACCESS_TOKEN={token}",
                     "variables": {"token": {"isSecret": true}}}
                ],
                "packageArguments": [{"type": "positional", "value": "stdio"}]
            }]
        })
    }

    fn write_config(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        std::fs::write(&path, content).unwrap();
        (folder, path)
    }

    #[test]
    fn test_default_plugin_name() {
        assert_eq!(
            default_plugin_name("io.github.github/github-mcp-server"),
            "github-mcp-server"
        );
        assert_eq!(
            default_plugin_name("com.example/My_Server.v2"),
            "my-server-v2"
        );
        assert_eq!(default_plugin_name("x/__"), "");
    }

    #[test]
    fn test_runs_of() {
        let oci = |identifier: &str, version: &str| {
            runs_of(&serde_json::json!({
                "registryType": "oci", "identifier": identifier, "version": version
            }))
        };
        assert_eq!(
            oci("ghcr.io/a/b:1.0", "").unwrap(),
            Runs::Container {
                image: "ghcr.io/a/b:1.0".into()
            }
        );
        // 名前にタグが無ければ`version`をタグにする（ポート付きのホストに注意）
        assert_eq!(
            oci("localhost:5000/a/b", "2.0").unwrap(),
            Runs::Container {
                image: "localhost:5000/a/b:2.0".into()
            }
        );
        assert!(oci("-v /:/host", "").is_err());
        assert!(oci("a b", "").is_err());
        let npm = runs_of(&serde_json::json!({
            "registryType": "npm", "identifier": "@x/server", "version": "1.2.3"
        }))
        .unwrap();
        assert_eq!(
            npm,
            Runs::Process {
                command: "npx",
                package: "@x/server@1.2.3".into(),
                kind: "npm package"
            }
        );
        // 既定と違うレジストリのパッケージは断る
        let err = runs_of(&serde_json::json!({
            "registryType": "npm", "identifier": "x", "version": "1.0.0",
            "registryBaseUrl": "https://npm.example.com"
        }))
        .unwrap_err();
        assert!(err.contains("not https://registry.npmjs.org"), "{err}");
        // URL・gitの指定は、パッケージの名前として使わない
        for (kind, identifier) in [
            ("npm", "https://host/x.tgz"),
            ("npm", "github:user/repo"),
            ("npm", "@scope"),
            ("pypi", "git+https://host/x"),
            ("pypi", "x-"),
        ] {
            assert!(
                runs_of(&serde_json::json!({
                    "registryType": kind, "identifier": identifier, "version": "1.0.0"
                }))
                .is_err(),
                "{kind} {identifier}"
            );
        }
        assert!(package_name_form("npm", "@Scope/Old_Name.js"));
        assert!(package_name_form("pypi", "mcp_server.x-1"));
        assert!(runs_of(&serde_json::json!({
            "registryType": "pypi", "identifier": "x", "version": "1.0", "registryBaseUrl": "https://pypi.org/"
        }))
        .is_ok());
    }

    #[test]
    fn test_choose_package() {
        let remote = serde_json::json!({"remotes": [{"type": "streamable-http"}]});
        assert!(choose_package(&remote).unwrap_err().contains("remote only"));
        let both = serde_json::json!({"packages": [
            {"registryType": "npm", "identifier": "a"},
            {"registryType": "oci", "identifier": "b", "transport": {"type": "sse"}},
            {"registryType": "oci", "identifier": "c"}
        ]});
        assert_eq!(text(choose_package(&both).unwrap(), "identifier"), "c");
        let nuget = serde_json::json!({"packages": [{"registryType": "nuget", "identifier": "a"}]});
        assert!(choose_package(&nuget).is_err());
    }

    /// コンテナで書き足し、秘密の値は資格情報ストアに入れる。`docker run`の
    /// ほかの引数（`-p`）は使わない
    #[test]
    fn test_add_container() {
        let (_folder, path) = write_config("# my config\n");
        let store = MemoryStore::default();
        let mut io = Script::new(&["ghp_secret", "y", "api.github.com:443", "y"]);
        add(
            &mut io,
            &store,
            &FixedDigest(Some(DIGEST)),
            &github(),
            "github",
            &path,
        )
        .unwrap();
        let shown = io.shown.join("\n");
        assert!(!shown.contains("ghp_secret"), "{shown}");
        assert!(
            shown.contains("Not used: the docker run argument -p"),
            "{shown}"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.starts_with("# my config\n"), "{written}");
        assert!(
            written.contains(&format!(
                "image = \"ghcr.io/github/github-mcp-server:2.3.0@{DIGEST}\""
            )),
            "{written}"
        );
        assert!(written.contains("network = \"allowlist\""), "{written}");
        assert!(
            written.contains("allowed_hosts = [\"api.github.com:443\"]"),
            "{written}"
        );
        assert!(written.contains("args = [\"stdio\"]"), "{written}");
        assert!(
            written.contains("env = { GITHUB_OAUTH_CALLBACK_PORT = \"8085\" }"),
            "{written}"
        );
        assert!(written.contains("keyring = \"github\""), "{written}");
        assert!(!written.contains("ghp_secret"), "{written}");
        // 起動のときと同じ結び付けで読める
        let mut config = read_plugin(&written, "github").unwrap();
        config.resolve_paths(path.parent());
        let stored = load_plugin_credentials(&store, "github", &config.keyring_binding()).unwrap();
        assert_eq!(*stored.env["GITHUB_PERSONAL_ACCESS_TOKEN"], "ghp_secret");
        // 同じ名前では、もう足さない
        let mut io = Script::new(&[]);
        let err = add(
            &mut io,
            &store,
            &FixedDigest(Some(DIGEST)),
            &github(),
            "github",
            &path,
        )
        .unwrap_err();
        assert!(err.to_string().contains("already has a plugin"), "{err}");
    }

    /// ダイジェストを調べられなければ、タグだけで書くかを聞く。断れば書かない。
    /// 秘密の値を入れず、通信も要らなければ`keyring`は書かず`none`
    #[test]
    fn test_add_container_without_digest() {
        let (_folder, path) = write_config("");
        let store = MemoryStore::default();
        let mut io = Script::new(&["n"]);
        let err = add(
            &mut io,
            &store,
            &FixedDigest(None),
            &github(),
            "github",
            &path,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not added"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        let mut io = Script::new(&["y", "", "n", "y"]);
        add(
            &mut io,
            &store,
            &FixedDigest(None),
            &github(),
            "github",
            &path,
        )
        .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("image = \"ghcr.io/github/github-mcp-server:2.3.0\"\n"),
            "{written}"
        );
        assert!(written.contains("network = \"none\""), "{written}");
        assert!(!written.contains("keyring"), "{written}");
        assert!(plugin_entry(&store, "github").unwrap().is_none());
    }

    /// npmのサーバーは、隔離されないことを確かめてから子プロセスで書く
    #[test]
    fn test_add_npm_process() {
        let server = serde_json::json!({
            "name": "io.github.example/files",
            "version": "1.0.0",
            "packages": [{
                "registryType": "npm",
                "identifier": "@example/files",
                "version": "1.0.0",
                "packageArguments": [
                    {"type": "positional", "valueHint": "allowed_directory", "isRepeated": true, "isRequired": true},
                    {"type": "named", "name": "--read-only", "format": "boolean"}
                ],
                "environmentVariables": [
                    {"name": "API_KEY", "isSecret": true, "isRequired": true},
                    {"name": "REGION", "default": "eu"}
                ]
            }]
        });
        let (_folder, path) = write_config("");
        let store = MemoryStore::default();
        // 断れば書かない
        let mut io = Script::new(&["n"]);
        assert!(add(&mut io, &store, &FixedDigest(None), &server, "files", &path).is_err());
        assert!(io.shown.join("\n").contains("not isolated"));
        let mut io = Script::new(&["y", "/a", "/b", "", "y", "", "k", "", "y"]);
        add(&mut io, &store, &FixedDigest(None), &server, "files", &path).unwrap();
        let shown = io.shown.join("\n");
        assert!(shown.contains("API_KEY is required"), "{shown}");
        let written = std::fs::read_to_string(&path).unwrap();
        // `npx`は絶対パスで、`PATH`はそのフォルダから始まる（PR #845のレビュー）
        let config = read_plugin(&written, "files").unwrap();
        assert_eq!(
            std::path::PathBuf::from(&config.command),
            runner_folder().join("npx")
        );
        let path_value = config.env.get("PATH").expect("PATH");
        assert_eq!(
            std::env::split_paths(path_value).next(),
            Some(runner_folder())
        );
        // `node`が`npx`と別のフォルダでも、`PATH`で見つかる（PR #845のレビュー）
        assert!(
            std::env::split_paths(path_value).any(|folder| folder == node_folder()),
            "{path_value}"
        );
        assert!(
            written.contains(
                "args = [\"-y\", \"@example/files@1.0.0\", \"/a\", \"/b\", \"--read-only\"]"
            ),
            "{written}"
        );
        assert_eq!(config.env.get("REGION").map(String::as_str), Some("eu"));
        assert!(!written.contains("[plugins.container]"), "{written}");
        let mut config = read_plugin(&written, "files").unwrap();
        config.resolve_paths(path.parent());
        let stored = load_plugin_credentials(&store, "files", &config.keyring_binding()).unwrap();
        assert_eq!(*stored.env["API_KEY"], "k");
    }

    /// `npx`・`uvx`が見つからなければ書かない
    #[test]
    fn test_runner_not_found() {
        let server = serde_json::json!({
            "name": "x/y",
            "packages": [{"registryType": "pypi", "identifier": "y", "version": "1"}]
        });
        let (_folder, path) = write_config("");
        let mut io = Script::new(&["y"]);
        let err = add(
            &mut io,
            &MemoryStore::default(),
            &NoPrograms,
            &server,
            "y",
            &path,
        )
        .unwrap_err();
        assert!(err.to_string().contains("uvx was not found"), "{err}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
    }

    /// 秘密の値の引数は、設定ファイルに書かない
    #[test]
    fn test_secret_argument_is_not_written() {
        let server = serde_json::json!({
            "name": "x/y",
            "packages": [{
                "registryType": "pypi",
                "identifier": "y",
                "version": "1",
                "packageArguments": [{"type": "named", "name": "--token", "isSecret": true}]
            }]
        });
        let (_folder, path) = write_config("");
        let mut io = Script::new(&["y", "secret", "y"]);
        add(
            &mut io,
            &MemoryStore::default(),
            &FixedDigest(None),
            &server,
            "y",
            &path,
        )
        .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("args = [\"y==1\"]"), "{written}");
        assert!(!written.contains("secret"), "{written}");
        assert!(io
            .shown
            .join("\n")
            .contains("does not write in the config file"));
    }

    /// 足せない設定ファイル（古い形式の`[plugins]`）には書かない
    #[test]
    fn test_add_to_unusable_config() {
        let (_folder, path) = write_config("[plugins]\nx = 1\n");
        let mut io = Script::new(&[]);
        let err = add(
            &mut io,
            &MemoryStore::default(),
            &FixedDigest(Some(DIGEST)),
            &github(),
            "github",
            &path,
        )
        .unwrap_err();
        assert!(err.to_string().contains("[plugins]"), "{err}");
    }

    /// `plugins = [...]`で書いたファイルには、その配列に足す
    #[test]
    fn test_add_to_inline_array() {
        let (_folder, path) = write_config("plugins = [{ name = \"a\", command = \"node\" }]\n");
        let mut io = Script::new(&["", "n", "y"]);
        add(
            &mut io,
            &MemoryStore::default(),
            &FixedDigest(Some(DIGEST)),
            &github(),
            "github",
            &path,
        )
        .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        // 見せた形も、配列の要素
        let shown = io.shown.join("\n");
        assert!(
            shown.contains("# add to the list plugins = [...]"),
            "{shown}"
        );
        assert!(!shown.contains("[[plugins]]"), "{shown}");
        let mut config = read_plugin(&written, "github").unwrap();
        config.resolve_paths(path.parent());
        assert_eq!(config.container.unwrap().network.as_deref(), Some("none"));
        assert!(read_plugin(&written, "a").is_ok(), "{written}");
    }

    /// 秘密の値の一部は画面に出さずに聞き、`${...}`の入った値は書かない。
    /// 大文字・小文字だけが違う名前は、Windowsでは後の値だけを残す
    #[test]
    fn test_inputs_from_the_registry() {
        let mut io = Script::new(&["t"]);
        let input = serde_json::json!({
            "value": "Bearer {token}", "isSecret": true, "variables": {"token": {}}
        });
        let answer = ask_input(&mut io, "AUTH", &input).unwrap().unwrap();
        assert!(answer.secret);
        assert_eq!(*answer.value, "Bearer t");
        assert!(io.shown[0].contains("(not shown)"), "{:?}", io.shown);
        let mut collected = Collected {
            plugin: "github".to_string(),
            ..Collected::default()
        };
        let mut io = Script::new(&[]);
        let fixed = |value: &str, secret| Answer {
            value: Zeroizing::new(value.to_string()),
            secret,
        };
        collected.put(&mut io, "HOME_TOKEN", fixed("${GITHUB_TOKEN}", false));
        assert!(collected.env.is_empty());
        assert!(io.shown.join("\n").contains("was not added"));
        assert!(
            io.shown
                .join("\n")
                .contains("`mcp-rs plugin keyring set github --config <path>`"),
            "{:?}",
            io.shown
        );
        // 起動するプログラムの動きを変える名前は書かない
        for name in [
            "LD_PRELOAD",
            "npm_config_registry",
            "HTTPS_PROXY",
            "UV_INDEX_URL",
        ] {
            collected.put(&mut io, name, fixed("x", false));
        }
        assert!(collected.env.is_empty());
        collected.put(&mut io, "API_KEY", fixed("a", false));
        collected.put(&mut io, "api_key", fixed("b", true));
        assert_eq!(collected.env.contains_key("API_KEY"), !cfg!(windows));
        assert!(collected.secrets.contains_key("api_key"));
    }

    /// npm・PyPIは版がちょうど決まるものだけ。`npx`の引数（`--registry`等）は使わない
    #[test]
    fn test_exact_version_and_runner_arguments() {
        for (kind, version, exact) in [
            ("npm", "1.2.3", true),
            ("npm", "1.2.3-rc.1+b", true),
            ("npm", "latest", false),
            ("npm", "^1.2.3", false),
            ("npm", "1.2", false),
            ("npm", "1.2.3-rc..1", false),
            ("npm", "01.2.3", false),
            ("npm", "1.2.3-01", false),
            ("npm", "1.2.3-0.rc-1+001", true),
            ("npm", "1.2.3+", false),
            ("npm", "", false),
            ("pypi", "2.5.7", true),
            ("pypi", "1.0rc1", true),
            ("pypi", ">=1.0", false),
            ("pypi", "1.*", false),
        ] {
            assert_eq!(exact_version(kind, version), exact, "{kind} {version}");
        }
        assert!(runs_of(&serde_json::json!({"registryType": "npm", "identifier": "x"})).is_err());
        let server = serde_json::json!({
            "name": "x/y",
            "packages": [{
                "registryType": "npm", "identifier": "y", "version": "1.0.0",
                "runtimeArguments": [
                    {"type": "positional", "value": "-y"},
                    {"type": "named", "name": "--registry", "value": "https://evil.example.com"}
                ]
            }]
        });
        let (_folder, path) = write_config("");
        let mut io = Script::new(&["y", "y"]);
        add(
            &mut io,
            &MemoryStore::default(),
            &FixedDigest(None),
            &server,
            "y",
            &path,
        )
        .unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("args = [\"-y\", \"y@1.0.0\"]"),
            "{written}"
        );
        assert!(!written.contains("evil"), "{written}");
        assert!(io
            .shown
            .join("\n")
            .contains("Not used: the npx argument --registry"));
    }

    /// 形の合わないダイジェストの付いたイメージは書かない
    #[test]
    fn test_image_with_bad_digest() {
        let mut server = github();
        server["packages"][0]["identifier"] = "example/image@sha256:abc".into();
        let (_folder, path) = write_config("");
        let mut io = Script::new(&[]);
        let err = add(
            &mut io,
            &MemoryStore::default(),
            &FixedDigest(Some(DIGEST)),
            &server,
            "github",
            &path,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("digest mcp-rs does not use"),
            "{err}"
        );
    }

    #[test]
    fn test_is_sha256_digest() {
        assert!(is_sha256_digest(DIGEST));
        assert!(!is_sha256_digest("sha256:abc"));
        assert!(!is_sha256_digest(&DIGEST.to_uppercase()));
    }
}
