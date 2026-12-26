//! プラグインに渡す環境変数（`env`・`keyring`・本体から引き継ぐもの）と、ログで伏せる値

use super::*;

/// `env_clear`しても引き継ぐ本体の環境変数。Windowsでは、`SystemRoot`が
/// 無いと起動できないプログラムがある（ソケットの初期化等）。
#[cfg(windows)]
pub(super) const INHERITED_ENV_VARS: &[&str] = &["SystemRoot"];

#[cfg(not(windows))]
pub(super) const INHERITED_ENV_VARS: &[&str] = &[];

/// コンテナで起動する場合に、dockerコマンド自体に渡す本体の環境変数
/// （dockerの設定ファイルの場所・接続先等）。コンテナには渡らない。
/// このほか`DOCKER_`で始まるものも渡す。
pub(super) const DOCKER_CLI_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "SystemRoot",
    "TEMP",
    "TMP",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "CONTAINER_HOST",
    "CONTAINER_CONNECTION",
];

pub(super) fn is_docker_cli_env_var(key: &str) -> bool {
    DOCKER_CLI_ENV_VARS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(key))
        || key.to_ascii_uppercase().starts_with("DOCKER_")
}

/// プラグインに渡す環境変数（設定の`env`と、`keyring`の項目）。`env`の
/// 値に`${...}`があれば、起動しない（#866）。名前順。
pub(super) fn plugin_env(config: &PluginConfig) -> Result<Vec<(String, String)>, String> {
    plugin_env_with(config, &crate::security::keyring_store::OsKeyring)
}

/// 2つの環境変数の名前が同じか。Windowsでは、大文字・小文字を区別しない
/// （子プロセスにも`docker`等にも、同じ変数として渡るため。PR #843のレビュー）
pub fn same_env_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// `keyring`の項目が読め、このプラグインに渡せるか（`mcp-rs check`。#616）。
/// `keyring`が無ければ確かめない
pub fn check_keyring(config: &PluginConfig) -> Result<(), String> {
    if config.keyring.is_none() {
        return Ok(());
    }
    plugin_env(config).map(|_| ())
}

/// `wordpress_sites`に書いたサイトを使えるか（`mcp-rs check`。#787）。
/// 書いていなければ確かめない
pub fn check_wordpress_sites(config: &PluginConfig, sites: &PluginSites) -> Result<(), String> {
    if config.wordpress_sites.is_empty() {
        return Ok(());
    }
    wordpress::check(config, &sites.wordpress)?;
    // 起動のときと同じく、mcp-rsが使う環境変数の名前を確かめる（PR #856の
    // レビュー）。起動と同じ`plugin_env`で、`keyring`の項目の名前も含めて
    // 確かめる
    check_reserved_sites_env(config, wordpress::SITES_ENV_VAR)
}

/// `api_sites`に書いたサイトを使えるか（`mcp-rs check`。#841）。書いて
/// いなければ確かめない
pub fn check_api_sites(config: &PluginConfig, sites: &PluginSites) -> Result<(), String> {
    if config.api_sites.is_empty() {
        return Ok(());
    }
    api_sites::check(config, &sites.api)?;
    check_reserved_sites_env(config, api_sites::SITES_ENV_VAR)
}

/// mcp-rsがサイトの名前を知らせる環境変数（`name`）を、`env`・`keyring`の
/// 項目に書いていないか
fn check_reserved_sites_env(config: &PluginConfig, name: &str) -> Result<(), String> {
    if plugin_env(config)?
        .iter()
        .any(|(key, _)| same_env_name(key, name))
    {
        return Err(reserved_sites_env_error(name));
    }
    Ok(())
}

pub(super) fn reserved_sites_env_error(name: &str) -> String {
    let field = if name == api_sites::SITES_ENV_VAR {
        "api_sites"
    } else {
        "wordpress_sites"
    };
    format!("env: {name} is set by mcp-rs for {field}. Remove it from env or the keyring entry")
}

/// `env`に直接書いた値が、APIキー・トークンらしいかを見る接頭辞（#866）。
/// OpenAI・Anthropic（`sk-`）、GitHub、GitLab、Slack、AWS、Googleのもの
const SECRET_VALUE_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "xapp-",
    "AKIA",
    "AIza",
];

/// APIキーらしいとみなす値の、最も短い長さ（文字数）。`sk-`等で始まる
/// 短い値（名前等）を、キーと取り違えないため
const MIN_SECRET_VALUE_CHARS: usize = 16;

/// 値が、APIキー・トークンらしいか（#866）
fn looks_like_secret(value: &str) -> bool {
    let value = value.trim();
    value.chars().count() >= MIN_SECRET_VALUE_CHARS
        && !value.chars().any(char::is_whitespace)
        && SECRET_VALUE_PREFIXES
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

/// `env`の値の`${...}`（mcp-rsの環境変数の参照）を断る（#866）。v0.33.0で
/// 使えなくした。MCPのクライアント（Claude Desktop等）は、利用者の環境変数を
/// mcp-rsに渡さず、無い変数は黙って渡さなかったため。`${...}`をそのままの
/// 文字で渡すと、APIキーの代わりに`${API_KEY}`の文字が渡るので、プラグインを
/// 起動しない。値は出さない（`${...}`の中に値を書いていることがある。
/// PR #871のレビュー）。名前の制御文字で、行を崩さない
pub fn check_env_references(config: &PluginConfig) -> Result<(), String> {
    let mut names: Vec<&String> = config
        .env
        .iter()
        .filter(|(_, value)| value.contains("${"))
        .map(|(name, _)| name)
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    names.sort();
    let names = names
        .iter()
        .map(|name| name.escape_debug().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "env: the value of {names} contains ${{...}} (what is inside is not shown). mcp-rs no longer reads its own environment variables for plugins (v0.33.0 and later), so the plugin is not started. For an API key or token, remove it from env, then store it with `mcp-rs plugin keyring set {}`; otherwise write the value itself",
        config.name.escape_debug()
    ))
}

/// `env`の書き方への警告（`mcp-rs check`。#866）。直接書いたAPIキーらしい
/// 値は、資格情報ストア（`keyring`）へ移す案内を出す。値は出さない。名前順。
/// `${...}`のある値は、`check_env_references`が断るので、ここでは見ない
pub fn env_warnings(config: &PluginConfig) -> Vec<String> {
    let set = format!("mcp-rs plugin keyring set {}", config.name);
    let mut keys: Vec<&String> = config.env.keys().collect();
    keys.sort();
    let mut warnings = Vec::new();
    for name in keys {
        let value = &config.env[name];
        // 名前の制御文字で、報告の行を崩さない（PR #871のレビュー）
        let key = name.escape_debug();
        if value.contains("${") {
            continue;
        }
        if looks_like_secret(value) {
            warnings.push(format!(
                "env: the value of {key} looks like an API key or token written in the config file (the value is not shown). Remove {key} from env, then store it with `{set}`"
            ));
        }
    }
    warnings
}

/// `plugin_env`の本体。`keyring`があれば、`store`からその項目の環境変数を
/// 読んで足す（#616）。項目が、このプラグインの動かすもの
/// （`keyring_binding`）に結び付いていなければ、起動しない
pub(super) fn plugin_env_with(
    config: &PluginConfig,
    store: &dyn crate::security::keyring_store::SecretStore,
) -> Result<Vec<(String, String)>, String> {
    let mut env = plugin_env_from_config(config)?;
    let Some(name) = config.keyring.as_deref() else {
        return Ok(env);
    };
    config
        .keyring_requirements()
        .map_err(|e| format!("keyring: {e}"))?;
    let credentials = crate::security::keyring_store::load_plugin_credentials(
        store,
        name,
        &config.keyring_binding(),
    )
    .map_err(|e| format!("keyring: {e}"))?;
    for (key, value) in &credentials.env {
        if config
            .env
            .keys()
            .any(|existing| same_env_name(existing, key))
        {
            return Err(format!(
                "keyring: the environment variable {key} is both in env and in the keyring entry '{}'. Remove it from one of them",
                name.trim()
            ));
        }
        // 別のコードを読み込ませる変数は、`env`に書いたときだけ渡す。`env`なら
        // 信頼度を未検証にできるが、資格情報ストアの中は信頼度の判定に
        // 見えないため（PR #944のレビュー）
        if is_local_process(config) && crate::plugin_trust::is_loader_env_var(key) {
            return Err(format!(
                "keyring: the entry '{}' has {key}, which makes the program load other code. Write it in env of [[plugins]] instead (the plugin is then unverified)",
                name.trim()
            ));
        }
        env.push((key.clone(), value.to_string()));
    }
    // 項目の名前も、`env`と同じくコンテナ・Kubernetesで使えるかを確かめる
    // （`DOCKER_HOST`・`PATH`等。`mcp-rs check`でも分かるように。
    // PR #843のレビュー）。値は確かめに使わない
    if config.container.is_some() || config.kubernetes.is_some() {
        let mut merged = config.clone();
        merged.env.extend(
            credentials
                .env
                .keys()
                .map(|key| (key.clone(), String::new())),
        );
        launcher_program(&merged).map_err(|e| format!("keyring '{}': {e}", name.trim()))?;
    }
    env.sort();
    Ok(env)
}

/// コンテナ・Kubernetesでなく、子プロセスとして動かすか
fn is_local_process(config: &PluginConfig) -> bool {
    config.container.is_none() && config.kubernetes.is_none()
}

/// `env`に書いた環境変数（書いた値のまま）。`${...}`のある値があれば、
/// 起動しない（#866）
pub(super) fn plugin_env_from_config(
    config: &PluginConfig,
) -> Result<Vec<(String, String)>, String> {
    check_env_references(config)?;
    let mut env: Vec<(String, String)> = config
        .env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    env.sort();
    Ok(env)
}

/// dockerコマンド自体に渡す、本体の環境変数
pub(super) fn docker_cli_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(key, _)| is_docker_cli_env_var(key))
        .collect()
}

/// `args`のうち伏せるもの（#909）。`--token=...`の`=`の後ろと、名前が秘密らしい
/// オプション（`--token`・`--api-key`等）の次の引数だけ。ほかの引数（フォルダ・
/// パッケージの名前）は伏せない（止まった理由の標準エラーで、どのフォルダ等が
/// 無いのかを読めるように。#897）
fn args_to_redact(args: &[String]) -> impl Iterator<Item = String> + '_ {
    let secret_flag = |arg: &str| {
        let name = arg.trim_start_matches('-').to_ascii_lowercase();
        arg.starts_with('-')
            && !arg.contains('=')
            && [
                "token",
                "key",
                "secret",
                "password",
                "passwd",
                "auth",
                "credential",
            ]
            .iter()
            .any(|word| name.contains(word))
    };
    args.iter()
        .enumerate()
        .filter_map(move |(i, arg)| {
            // 秘密らしいオプションの次なら、`=`があっても引数のすべて
            // （`--token abc=`の`abc=`。PR #911のレビュー）
            if i > 0 && secret_flag(&args[i - 1]) {
                return Some(arg.clone());
            }
            arg.split_once('=').map(|(_, value)| value.to_string())
        })
        // 改行のある値は、`env`と同じく行ごとにも伏せる（PR #911のレビュー）
        .flat_map(|value| {
            let lines: Vec<String> = value
                .lines()
                .filter(|line| line.len() < value.len())
                .map(|line| line.trim_end_matches('\r').to_string())
                .collect();
            std::iter::once(value).chain(lines)
        })
}

/// プラグインに渡した値のうち、ログで伏せるもの（#861）。短い値（`eu`・`1`等）は、
/// 関係の無い文字まで伏せるので除く。ただし、資格情報ストアの項目から読んだ値
/// （`from_keyring`が真を返す名前の値）は、短くても伏せる（秘密として預けた値の
/// ため。空の値は除く。#909）。`args`の値も、`args_to_redact`が選ぶものを、
/// 短い値を除いて伏せる（`args`にトークンを書く使い方もあるため。#909）。
/// 本体が作るサイトの名前の変数（`MCP_RS_WORDPRESS_SITES`・`MCP_RS_API_SITES`）は
/// 秘密ではないので、それを足す前の`env`を渡す（変数の名前だけでは除かない。
/// `env`や資格情報ストアで同じ名前に入れた値は伏せる。PR #902のレビュー）。
/// 長い順（重なる値の、長い方を先に伏せる）
pub(super) fn secrets_to_redact(
    env: &[(String, String)],
    from_keyring: impl Fn(&str) -> bool,
    args: &[String],
) -> Arc<Vec<String>> {
    let long_enough = |value: &String| value.chars().count() >= MIN_REDACTED_SECRET_CHARS;
    let mut secrets: Vec<String> = env
        .iter()
        // 改行のある値は、行ごとにも伏せる（標準エラーは1行ずつ読むため。
        // PR #864のレビュー）。行は、資格情報ストアの値でも短ければ除く
        .flat_map(|(key, value)| {
            let whole = (!value.is_empty() && (from_keyring(key) || long_enough(value)))
                .then(|| value.clone());
            whole.into_iter().chain(
                value
                    .lines()
                    .filter(|line| line.len() < value.len())
                    .map(|line| line.trim_end_matches('\r').to_string())
                    .filter(long_enough),
            )
        })
        .chain(args_to_redact(args).filter(long_enough))
        .collect();
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    secrets.dedup();
    Arc::new(secrets)
}

/// `line`の中の`secrets`を`***`にする（#861。プラグインが、渡された値を
/// エラー等で標準エラーに書いても、mcp-rsのログに残さない）。1つずつ置き換えると、
/// 値どうしが重なるときに残りが出て、`*`を含む値では`***`をまた置き換えて
/// 長くなる。元の`line`で範囲をすべて求め、重なりをまとめてから、1度だけ伏せる
/// （PR #946のレビュー）
pub(super) fn redact_secrets(line: &str, secrets: &[String]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        // 同じ値どうしの重なり（`aXaXa`の中の`aXa`）も見つけるため、1文字ずつ進める
        let step = secret.chars().next().map_or(1, char::len_utf8);
        let mut from = 0;
        while let Some(at) = line[from..].find(secret.as_str()) {
            let start = from + at;
            ranges.push((start, start + secret.len()));
            from = start + step;
        }
    }
    ranges.sort_unstable();
    let mut redacted = String::with_capacity(line.len());
    let mut end = 0;
    for (start, stop) in ranges {
        // 前の範囲と重ならなければ、新しく伏せる（隣り合うだけなら、分けて伏せる）
        if start >= end {
            redacted.push_str(&line[end..start]);
            redacted.push_str("***");
        }
        end = end.max(stop);
    }
    redacted.push_str(&line[end..]);
    redacted
}

/// ログで伏せる値の、最も短い長さ（文字数）
pub(super) const MIN_REDACTED_SECRET_CHARS: usize = 6;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PluginMountConfig;
    use crate::plugin_proxy::tests::*;

    /// 重なる値は、まとめて1度だけ伏せる。伏せた`***`は、また伏せない
    /// （PR #946のレビュー）
    #[test]
    fn test_redact_secrets_overlapping() {
        let redact = |line: &str, secrets: &[&str]| {
            let secrets: Vec<String> = secrets.iter().map(|s| s.to_string()).collect();
            redact_secrets(line, &secrets)
        };
        assert_eq!(
            redact("a prefixXlonger b", &["prefixX", "Xlonger"]),
            "a *** b"
        );
        assert_eq!(redact("[abcdefg]", &["abc", "abcdefg"]), "[***]");
        assert_eq!(redact("aXaXa.", &["aXa"]), "***.");
        assert_eq!(
            redact("秘密の値と値です", &["秘密の値", "値と値"]),
            "***です"
        );
        assert_eq!(redact("onetwo", &["one", "two"]), "******");
        assert_eq!(redact("*", &["*"; 20]), "***");
        assert_eq!(redact("nothing", &["", "secret"]), "nothing");
    }

    /// `env`の`${VAR}`と、直接書いたAPIキーらしい値を警告する。値は出さない（#866）
    #[test]
    fn test_env_warnings() {
        let mut config = test_plugin_config("p");
        config.env.clear();
        assert!(env_warnings(&config).is_empty());
        let key = "sk-proj-0123456789abcdefghij";
        config.env = HashMap::from([
            ("REGION".to_string(), "eu".to_string()),
            ("API_KEY".to_string(), "${SEARCH_API_KEY}".to_string()),
            ("BROKEN".to_string(), "${UNCLOSED".to_string()),
            // `${...}`の中に書いた値も出さない（PR #871のレビュー）
            (
                "DEFAULTED".to_string(),
                "${TOKEN:-ghp_0123456789abcdefghij}".to_string(),
            ),
            // 決まった接頭辞の無い秘密の値も出さない
            (
                "INNER".to_string(),
                "${Plain0123456789Secret}/${HOME}".to_string(),
            ),
            ("OPENAI_API_KEY".to_string(), key.to_string()),
            (
                "GITHUB_TOKEN".to_string(),
                " ghp_0123456789abcdefghij ".to_string(),
            ),
            // `sk-`で始まっても、短い値・空白を含む値はキーとみなさない
            ("SHORT".to_string(), "sk-short".to_string()),
            ("LABEL".to_string(), "sk-learn model for tests".to_string()),
        ]);
        // `${...}`のある値は、`check_env_references`が断るので、警告しない
        let warnings = env_warnings(&config);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        // 名前順
        assert!(warnings[0].starts_with("env: the value of GITHUB_TOKEN looks like"));
        assert!(warnings[0].contains("`mcp-rs plugin keyring set p`"));
        assert!(warnings[1].starts_with("env: the value of OPENAI_API_KEY looks like"));
        assert!(warnings
            .iter()
            .all(|w| !w.contains(key) && !w.contains("ghp_0")));
        // 名前の制御文字は、そのまま出さない
        let mut control = config.clone();
        control.env = HashMap::from([("A\nB".to_string(), key.to_string())]);
        assert!(env_warnings(&control)[0].starts_with("env: the value of A\\nB looks like"));
    }

    /// `env`の値の`${...}`は、v0.33.0で使えなくした。プラグインを起動せず、
    /// 名前だけを出し、`keyring`へ案内する（#866）
    #[test]
    fn test_env_references_are_refused() {
        let mut config = test_plugin_config("p");
        config.env = HashMap::from([("REGION".to_string(), "eu".to_string())]);
        assert!(check_env_references(&config).is_ok());
        assert_eq!(
            plugin_env_from_config(&config).unwrap(),
            vec![("REGION".to_string(), "eu".to_string())]
        );
        config.env = HashMap::from([
            ("REGION".to_string(), "eu".to_string()),
            ("TOKEN".to_string(), "${GITHUB_TOKEN}".to_string()),
            (
                "API_KEY".to_string(),
                "${KEY:-sk-proj-0123456789abcdefghij}".to_string(),
            ),
            ("A\nB".to_string(), "x-${Y}".to_string()),
        ]);
        let e = check_env_references(&config).unwrap_err();
        assert!(
            e.starts_with("env: the value of A\\nB, API_KEY, TOKEN contains ${...}"),
            "{e}"
        );
        assert!(e.contains("`mcp-rs plugin keyring set p`"), "{e}");
        assert!(
            !e.contains("GITHUB_TOKEN") && !e.contains("sk-proj") && !e.contains("REGION"),
            "{e}"
        );
        // 起動に使う`plugin_env`も、同じく断る
        assert_eq!(plugin_env(&config).unwrap_err(), e);
    }

    /// Windowsでは、環境変数の名前の大文字・小文字を区別しない（PR #843のレビュー）
    #[test]
    fn test_same_env_name() {
        assert!(same_env_name("TOKEN", "TOKEN"));
        assert_eq!(same_env_name("token", "TOKEN"), cfg!(windows));
        assert!(!same_env_name("TOKEN", "TOKENS"));
    }

    /// `keyring`の環境変数は、同じものを動かすプラグインにだけ渡す。`env`と
    /// 同じ名前は断る（#616）
    #[test]
    fn test_plugin_env_reads_the_keyring() {
        use crate::security::keyring_store::{
            store_plugin_credentials, MemoryStore, PluginKeyringCredentials,
        };
        let store = MemoryStore::default();
        let mut config = test_plugin_config("p");
        config.env = HashMap::from([("PLAIN".to_string(), "v".to_string())]);
        // `keyring`が無ければ、`env`だけ
        assert_eq!(
            plugin_env_with(&config, &store).unwrap(),
            vec![("PLAIN".to_string(), "v".to_string())]
        );
        config.keyring = Some("p".to_string());
        let err = plugin_env_with(&config, &store).unwrap_err();
        assert!(
            err.starts_with("keyring: no plugin environment variables"),
            "{err}"
        );
        let env = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), zeroize::Zeroizing::new(v.to_string())))
                .collect()
        };
        store_plugin_credentials(
            &store,
            "p",
            &PluginKeyringCredentials {
                runs: config.keyring_binding(),
                env: env(&[("TOKEN", "secret")]),
            },
        )
        .unwrap();
        assert_eq!(
            plugin_env_with(&config, &store).unwrap(),
            vec![
                ("PLAIN".to_string(), "v".to_string()),
                ("TOKEN".to_string(), "secret".to_string())
            ]
        );
        // 別のコマンドを動かす設定には渡さない
        let mut other = config.clone();
        other.command = "evil".to_string();
        let err = plugin_env_with(&other, &store).unwrap_err();
        assert!(err.contains("not passed to another program"), "{err}");
        assert!(!err.contains("secret"));
        // `env`と同じ名前
        store_plugin_credentials(
            &store,
            "p",
            &PluginKeyringCredentials {
                runs: config.keyring_binding(),
                env: env(&[("PLAIN", "x")]),
            },
        )
        .unwrap();
        let err = plugin_env_with(&config, &store).unwrap_err();
        assert!(
            err.contains("both in env and in the keyring entry"),
            "{err}"
        );
        assert!(!err.contains("\"x\""));
        // 別のコードを読み込ませる変数は、資格情報ストアからは渡さない
        // （信頼度の判定に見えないため。PR #944のレビュー）
        store_plugin_credentials(
            &store,
            "p",
            &PluginKeyringCredentials {
                runs: config.keyring_binding(),
                env: env(&[("LD_PRELOAD", "/tmp/x.so")]),
            },
        )
        .unwrap();
        let err = plugin_env_with(&config, &store).unwrap_err();
        assert!(err.contains("LD_PRELOAD"), "{err}");
        assert!(err.contains("Write it in env"), "{err}");
        assert!(!err.contains("/tmp/x.so"), "{err}");
        // 引数が違うときのエラーに、引数（トークンのことがある）を出さない
        store_plugin_credentials(
            &store,
            "p",
            &PluginKeyringCredentials {
                runs: config.keyring_binding(),
                env: env(&[("TOKEN", "secret")]),
            },
        )
        .unwrap();
        let mut with_token = config.clone();
        with_token.args[0] = "--token=ghp_secret".to_string();
        let err = plugin_env_with(&with_token, &store).unwrap_err();
        assert!(err.contains("(with other settings)"), "{err}");
        assert!(!err.contains("ghp_secret"), "{err}");
        // マウント元だけを変えた設定には渡さない（PR #843のレビュー）
        let sources = tempfile::tempdir().unwrap();
        let source = |name: &str| {
            let dir = sources.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir.to_string_lossy().into_owned()
        };
        let mut mounted = test_plugin_config("m");
        mounted.command = String::new();
        mounted.args = Vec::new();
        mounted.env = HashMap::new();
        mounted.keyring = Some("m".to_string());
        let mut container: PluginContainerConfig =
            toml::from_str("image = \"example/server:1\"").unwrap();
        container.mounts = vec![PluginMountConfig {
            source: source("app"),
            target: "/app".to_string(),
            read_only: None,
        }];
        mounted.container = Some(container);
        store_plugin_credentials(
            &store,
            "m",
            &PluginKeyringCredentials {
                runs: mounted.keyring_binding(),
                env: env(&[("TOKEN", "secret")]),
            },
        )
        .unwrap();
        assert!(plugin_env_with(&mounted, &store).is_ok());
        let mut other_source = mounted.clone();
        other_source.container.as_mut().unwrap().mounts[0].source = source("evil");
        let err = plugin_env_with(&other_source, &store).unwrap_err();
        assert!(err.contains("not passed to another program"), "{err}");
        assert!(!err.contains("secret"), "{err}");
        // コンテナでは、項目の名前も`env`と同じく確かめる（PR #843のレビュー）
        let mut container = test_plugin_config("c");
        container.command = String::new();
        container.args = Vec::new();
        container.env = HashMap::new();
        container.keyring = Some("c".to_string());
        container.container = Some(toml::from_str("image = \"example/server:1\"").unwrap());
        for (key, ok) in [("TOKEN", true), ("DOCKER_HOST", false), ("PATH", false)] {
            store_plugin_credentials(
                &store,
                "c",
                &PluginKeyringCredentials {
                    runs: container.keyring_binding(),
                    env: env(&[(key, "v")]),
                },
            )
            .unwrap();
            assert_eq!(plugin_env_with(&container, &store).is_ok(), ok, "{key}");
        }
    }

    /// プラグインに渡した値は、標準エラーのログで伏せる。短い値は伏せない（#861）
    #[test]
    fn test_secrets_are_redacted_from_stderr() {
        let env = vec![
            ("API_KEY".to_string(), "sk-secret-123".to_string()),
            ("TOKEN".to_string(), "sk-secret-123456".to_string()),
            ("REGION".to_string(), "eu".to_string()),
        ];
        let secrets = secrets_to_redact(&env, |_| false, &[]);
        assert_eq!(
            *secrets,
            vec!["sk-secret-123456".to_string(), "sk-secret-123".to_string()]
        );
        // サイトの名前の変数と同じ名前でも、本体が作った値でなければ伏せる
        let user_set = secrets_to_redact(
            &[("MCP_RS_API_SITES".to_string(), "sk-secret-789".to_string())],
            |_| false,
            &[],
        );
        assert_eq!(*user_set, vec!["sk-secret-789".to_string()]);
        assert_eq!(
            redact_secrets(
                "bad key sk-secret-123456 and sk-secret-123 in eu for blogsite",
                &secrets
            ),
            "bad key *** and *** in eu for blogsite"
        );
    }

    /// 資格情報ストアの値は、短くても伏せる。`env`の短い値は伏せない。`args`の
    /// 値（`=`の後ろも）も伏せる（#909）
    #[test]
    fn test_short_keyring_values_and_args_are_redacted() {
        let env = vec![
            ("PASSWORD".to_string(), "pw123".to_string()),
            ("EMPTY".to_string(), String::new()),
            ("REGION".to_string(), "eu".to_string()),
        ];
        let args = vec![
            "--token=abcdefgh".to_string(),
            "-v".to_string(),
            "--a=b".to_string(),
            "/home/me/data".to_string(),
            "--api-key".to_string(),
            "secretvalue1".to_string(),
            "--token".to_string(),
            "tokenvalue=".to_string(),
            "--password".to_string(),
            "line-one\nline-two".to_string(),
        ];
        let from_keyring = |name: &str| name == "PASSWORD" || name == "EMPTY";
        let secrets = secrets_to_redact(&env, from_keyring, &args);
        // フォルダの名前等、ほかの引数は伏せない
        assert_eq!(
            *secrets,
            vec![
                "line-one\nline-two".to_string(),
                "secretvalue1".to_string(),
                "tokenvalue=".to_string(),
                "abcdefgh".to_string(),
                "line-one".to_string(),
                "line-two".to_string(),
                "pw123".to_string(),
            ]
        );
        assert_eq!(
            redact_secrets(
                "login pw123 failed in eu with token abcdefgh in /home/me/data (secretvalue1)",
                &secrets
            ),
            "login *** failed in eu with token *** in /home/me/data (***)"
        );
    }

    /// `mcp-rs check`は、`env`の`MCP_RS_WORDPRESS_SITES`を、起動せずに
    /// 知らせる（PR #856のレビュー）
    #[test]
    fn test_check_wordpress_sites_finds_reserved_env() {
        let mut site: crate::config::WordPressConfig = toml::from_str(
            "url = \"https://example.com\"
username = \"user\"
password = \"secret\"
",
        )
        .unwrap();
        site.enabled = Some(true);
        let sites = PluginSites::from_list(vec![("blog".to_string(), site)]);
        let mut config = test_plugin_config("wpcheck");
        assert!(check_wordpress_sites(&config, &sites).is_ok());
        config.wordpress_sites = vec!["blog".to_string()];
        assert!(check_wordpress_sites(&config, &sites).is_ok());
        config
            .env
            .insert("MCP_RS_WORDPRESS_SITES".to_string(), "x".to_string());
        let e = check_wordpress_sites(&config, &sites).unwrap_err();
        assert!(e.contains("is set by mcp-rs"), "{e}");
        // `${...}`のある値は、起動と同じく断る（#866）
        config.env.insert(
            "MCP_RS_WORDPRESS_SITES".to_string(),
            "${MCP_RS_TEST_SURELY_UNSET_VAR}".to_string(),
        );
        let e = check_wordpress_sites(&config, &sites).unwrap_err();
        assert!(e.contains("contains ${...}"), "{e}");
    }
}
