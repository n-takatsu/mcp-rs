//! `mcp-rs api-site-keyring`: keep the API key of an `[api_sites.<name>]`
//! site in the OS credential store (#841).
//!
//! Plugins that name the site in `api_sites` send their requests through
//! mcp-rs, which adds the header stored here. Like `wordpress-keyring`, the
//! secret is never taken as a command-line argument: on a terminal it is read
//! with echo disabled, otherwise as a line from standard input.

use std::io::{self, BufRead, IsTerminal, Write};

use zeroize::Zeroizing;

use super::credential_tool::read_hidden;
use super::keyring_store::{
    entry_kind, read_api_site_credentials, store_api_site_credentials, ApiSiteKeyringCredentials,
    EntryKind, OsKeyring, SecretStore, KEYRING_SERVICE,
};

/// The subcommand name, as passed as the first argument to `mcp-rs`.
pub const SUBCOMMAND: &str = "api-site-keyring";

/// The header asked for first: the most common way to send a token
const DEFAULT_HEADER: &str = "Authorization";

const HELP: &str = "\
Usage:
  mcp-rs api-site-keyring set <name>
  mcp-rs api-site-keyring show <name>
  mcp-rs api-site-keyring delete <name>

Keep the API key of a site that plugins use through mcp-rs (api_sites) in
the OS credential store (Windows Credential Manager, macOS Keychain, Secret
Service on Linux). mcp-rs adds it as an HTTP header to the requests the
plugins send to the site; the plugins never see it.

  set     Store or replace the API key named <name>. On a terminal it asks
          for the API's URL, the header name (for example X-MICROCMS-API-KEY
          for microCMS, or Authorization) and the header value (input
          hidden; for a bearer token, write `Bearer <token>`). Without a
          terminal it reads them as three lines from standard input.
  show    Print the URL and the header name stored under <name> (never the
          value).
  delete  Delete the API key named <name>.

Refer to it from the config file:

  [api_sites.blog]
  url = \"https://example.microcms.io\"
  keyring = \"blog\"

  [[plugins]]
  name = \"cms\"
  api_sites = [\"blog\"]

The key is used only when url has the same scheme, host and port as the URL
stored with it, so it is not sent to another site. Secrets are never
accepted as command-line arguments.

The same command stores the API key of measure_page_speed (Google PageSpeed
Insights): URL https://www.googleapis.com, header X-Goog-Api-Key. Refer to
it with keyring = \"<name>\" under [pagespeed] in the config file.";

/// What the arguments ask for.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Set(String),
    Show(String),
    Delete(String),
}

fn parse(args: &[String]) -> Result<Action, String> {
    let usage = format!("See `mcp-rs {SUBCOMMAND} --help`.");
    match args {
        [] => Err(format!("{SUBCOMMAND} needs set, show or delete. {usage}")),
        [flag, ..] if flag == "-h" || flag == "--help" => Ok(Action::Help),
        [action, name] => {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err(format!("the entry name is empty. {usage}"));
            }
            match action.as_str() {
                "set" => Ok(Action::Set(name)),
                "show" => Ok(Action::Show(name)),
                "delete" => Ok(Action::Delete(name)),
                // 入力は文に入れない（取り違えたキーを、もう一度出さないように）
                _ => Err(format!("unknown action (use set, show or delete). {usage}")),
            }
        }
        [action] if matches!(action.as_str(), "set" | "show" | "delete") => {
            Err(format!("{action} needs an entry name. {usage}"))
        }
        // The arguments are not echoed back: a key passed by mistake would
        // otherwise be printed once more.
        _ => Err(format!(
            "{SUBCOMMAND} takes an action and an entry name only. Secrets are read from the terminal or standard input, never from arguments. {usage}"
        )),
    }
}

/// Run the subcommand. `args` are the arguments after the subcommand name.
pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    run_with(args, &OsKeyring, || {
        if io::stdin().is_terminal() {
            read_interactive()
        } else {
            read_lines(io::stdin().lock())
        }
    })
}

fn run_with(
    args: &[String],
    store: &dyn SecretStore,
    read: impl FnOnce() -> Result<ApiSiteKeyringCredentials, Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    match parse(args)? {
        Action::Help => println!("{HELP}"),
        Action::Set(name) => {
            // ほかの資格情報（WordPress・データベース・プラグイン）を上書きしない
            check_not_other(store, &name)?;
            let credentials = read()?;
            // 入力を待つ間に、同じ名前でほかの資格情報が入ったかもしれないので、
            // 書く直前にもう一度確かめる（ストアは、確かめて書くことを1度には
            // できないので、隙間は残る）
            check_not_other(store, &name)?;
            store_api_site_credentials(store, &name, &credentials)?;
            let stored = read_api_site_credentials(store, &name)?;
            eprintln!(
                "Stored {} for {} as '{name}' in the OS credential store (service '{KEYRING_SERVICE}').",
                shown_header(&stored.header),
                stored.site_url
            );
            // PageSpeed InsightsのAPIキー（#838）は、`[api_sites]`でなく`[pagespeed]`に書く
            if stored.site_url == PAGESPEED_URL
                && stored.header.eq_ignore_ascii_case(PAGESPEED_HEADER)
            {
                eprintln!("In the config file, write this to use it for measure_page_speed:");
                eprintln!("  [pagespeed]");
            } else {
                eprintln!("In the config file, write this in the site's [api_sites.<site>]:");
            }
            eprintln!("  keyring = {}", toml_string(&name));
        }
        Action::Show(name) => {
            let credentials = read_api_site_credentials(store, &name)?;
            println!("site: {}", credentials.site_url);
            println!("header: {}", shown_header(&credentials.header));
            println!("value: (stored, not shown)");
        }
        Action::Delete(name) => {
            match entry_kind(store, &name)? {
                None => return Err(format!("no API key named '{name}' to delete").into()),
                Some(EntryKind::ApiSite) => {}
                Some(_) => {
                    return Err(format!(
                        "the keyring entry '{name}' is not an API key of an API site, so it was not deleted"
                    )
                    .into())
                }
            }
            store.delete(&name)?;
            eprintln!("Deleted the API key named '{name}'.");
        }
    }
    Ok(())
}

/// PageSpeed InsightsのAPIキー（#838）のURLとヘッダー
const PAGESPEED_URL: &str = "https://www.googleapis.com";
const PAGESPEED_HEADER: &str = "X-Goog-Api-Key";

/// よく使われるヘッダーの名前。ほかの名前は表示しない（ヘッダー名の行に、
/// 誤ってキーを貼ったかもしれないので。PR #902のレビュー）
const KNOWN_HEADERS: &[&str] = &[
    "Authorization",
    "X-MICROCMS-API-KEY",
    "X-API-KEY",
    "API-KEY",
    "X-AUTH-TOKEN",
    "X-ACCESS-TOKEN",
    // PageSpeed InsightsのAPIキー（#838）
    "X-Goog-Api-Key",
];

/// 表示するヘッダーの名前。よく使われる名前でなければ、名前を出さない
pub(crate) fn shown_header(header: &str) -> String {
    match KNOWN_HEADERS
        .iter()
        .find(|known| known.eq_ignore_ascii_case(header))
    {
        Some(known) => format!("the {known} header"),
        None => format!(
            "a custom header ({} characters; the name is not shown in case it is a key)",
            header.chars().count()
        ),
    }
}

/// `name`に、APIキーでない資格情報が入っていれば断る
fn check_not_other(store: &dyn SecretStore, name: &str) -> Result<(), String> {
    match entry_kind(store, name).map_err(|e| e.to_string())? {
        None | Some(EntryKind::ApiSite) => Ok(()),
        Some(_) => Err(format!(
            "the keyring entry '{name}' holds other credentials. Choose another name"
        )),
    }
}

/// Non-interactive input: the URL, the header name and the header value as
/// the first three lines.
fn read_lines(
    mut reader: impl BufRead,
) -> Result<ApiSiteKeyringCredentials, Box<dyn std::error::Error>> {
    let mut next_line = |what: &str| -> Result<Zeroizing<String>, Box<dyn std::error::Error>> {
        let mut line = Zeroizing::new(String::new());
        if reader.read_line(&mut line)? == 0 {
            return Err(format!(
                "standard input ended before the {what}. Provide three lines: URL, header name, header value"
            )
            .into());
        }
        Ok(Zeroizing::new(line.trim().to_string()))
    };
    let site_url = next_line("URL")?.to_string();
    let header = next_line("header name")?.to_string();
    let value = next_line("header value")?;
    check_input(site_url, header, value)
}

fn read_interactive() -> Result<ApiSiteKeyringCredentials, Box<dyn std::error::Error>> {
    eprintln!("The header value (the API key) is not shown while typing.");
    eprintln!();
    eprint!("API URL (as in url of the config file, e.g. https://example.microcms.io; {PAGESPEED_URL} for PageSpeed Insights): ");
    io::stderr().flush()?;
    let mut site_url = String::new();
    io::stdin().lock().read_line(&mut site_url)?;
    eprint!("Header name (X-MICROCMS-API-KEY for microCMS, {PAGESPEED_HEADER} for PageSpeed Insights; Enter alone uses {DEFAULT_HEADER}) [{DEFAULT_HEADER}]: ");
    io::stderr().flush()?;
    let mut header = String::new();
    io::stdin().lock().read_line(&mut header)?;
    let header = match header.trim() {
        "" => DEFAULT_HEADER.to_string(),
        header => header.to_string(),
    };
    let value = Zeroizing::new(read_hidden("Header value: ")?.trim().to_string());
    check_input(site_url.trim().to_string(), header, value)
}

/// TOMLの文字列（引用符とエスケープ付き）
fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

fn check_input(
    site_url: String,
    header: String,
    value: Zeroizing<String>,
) -> Result<ApiSiteKeyringCredentials, Box<dyn std::error::Error>> {
    // 入力は文に入れない（行を取り違えると、キーが表示されるため）。起動時と
    // 同じ検査（クエリ等の付いたURLは、起動時に使えない）
    if let Err(e) = super::keyring_store::check_api_site_url(&site_url) {
        return Err(format!(
            "the first line (the URL) cannot be used: {e} (mcp-rs sends API keys over HTTPS only). Provide three lines: URL, header name, header value"
        )
        .into());
    }
    if let Err(e) = super::keyring_store::check_api_header_name(&header) {
        // 名前の形が正しくなければ、取り違えたキーかもしれないので出さない
        return Err(
            if header.is_empty()
                || reqwest::header::HeaderName::from_bytes(header.as_bytes()).is_err()
            {
                "the second line (the header name) is not a valid HTTP header name".into()
            } else {
                e.into()
            },
        );
    }
    if value.is_empty() {
        return Err("the header value is empty".into());
    }
    Ok(ApiSiteKeyringCredentials {
        site_url,
        header,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::keyring_store::{load_api_site_credentials, MemoryStore};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn microcms() -> ApiSiteKeyringCredentials {
        ApiSiteKeyringCredentials {
            site_url: "https://example.microcms.io".to_string(),
            header: "X-MICROCMS-API-KEY".to_string(),
            value: Zeroizing::new("secret-key".to_string()),
        }
    }

    #[test]
    fn test_parse() {
        assert_eq!(parse(&args(&["--help"])), Ok(Action::Help));
        assert_eq!(
            parse(&args(&["set", " blog "])),
            Ok(Action::Set("blog".to_string()))
        );
        assert!(parse(&[]).unwrap_err().contains("set, show or delete"));
        assert!(parse(&args(&["set"])).unwrap_err().contains("entry name"));
        let err = parse(&args(&["set", "a", "my-secret-key"])).unwrap_err();
        assert!(err.contains("never from arguments"));
        assert!(!err.contains("my-secret-key"));
        // 知らない動作の名前も、文に出さない
        let err = parse(&args(&["my-secret-key", "blog"])).unwrap_err();
        assert!(err.contains("unknown action"), "{err}");
        assert!(!err.contains("my-secret-key"), "{err}");
    }

    #[test]
    fn test_custom_header_name_is_not_shown() {
        assert_eq!(
            shown_header("x-microcms-api-key"),
            "the X-MICROCMS-API-KEY header"
        );
        let shown = shown_header("sk_live_abcdef123");
        assert!(!shown.contains("sk_live"), "{shown}");
        assert!(shown.contains("custom header"), "{shown}");
    }

    #[test]
    fn test_read_lines() {
        let parsed = read_lines(
            " https://example.microcms.io/api \n X-MICROCMS-API-KEY \n key \n".as_bytes(),
        )
        .unwrap();
        assert_eq!(parsed.site_url, "https://example.microcms.io/api");
        assert_eq!(parsed.header, "X-MICROCMS-API-KEY");
        assert_eq!(parsed.value.as_str(), "key");

        // 1行目がURLでなければ止め、入力は文に出さない
        let err = read_lines("secret-key\nX-A\nv\n".as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("the first line (the URL)"), "{err}");
        assert!(!err.contains("secret-key"), "{err}");
        let err = read_lines("http://example.com\nX-A\nv\n".as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("https://"), "{err}");
        // 起動時に使えないURL（クエリ・フラグメント・パスワード）は、入れる前に止める
        for url in [
            "https://example.com/api?draft=1",
            "https://example.com/api#a",
            "https://:pw@example.com",
        ] {
            let err = read_lines(format!("{url}\nX-A\nv\n").as_bytes())
                .err()
                .unwrap()
                .to_string();
            assert!(err.contains("the first line (the URL)"), "{err}");
            assert!(!err.contains("example.com"), "{err}");
        }
        // ヘッダーの名前の行にキーを書いても、出さない
        let err = read_lines("https://example.com\nmy secret key\nv\n".as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("the second line"), "{err}");
        assert!(!err.contains("my secret key"), "{err}");
        // 本体が付けるヘッダーは使わせない
        let err = read_lines("https://example.com\nHost\nv\n".as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("cannot be used"), "{err}");
        let err = read_lines("https://example.com\nX-A\n\n".as_bytes())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("empty"), "{err}");
    }

    #[test]
    fn test_set_show_and_delete() {
        let store = MemoryStore::default();
        assert!(run_with(&args(&["show", "blog"]), &store, || Ok(microcms())).is_err());
        assert!(run_with(&args(&["delete", "blog"]), &store, || Ok(microcms())).is_err());

        run_with(&args(&["set", "blog"]), &store, || Ok(microcms())).unwrap();
        let stored =
            load_api_site_credentials(&store, "blog", "https://EXAMPLE.microcms.io/api/v1")
                .unwrap();
        assert_eq!(stored.header, "X-MICROCMS-API-KEY");
        assert_eq!(stored.value.as_str(), "secret-key");
        // ほかのオリジンには使わない
        let err = load_api_site_credentials(&store, "blog", "https://other.example").unwrap_err();
        assert!(err.contains("not sent to another site"), "{err}");
        assert!(!err.contains("secret-key"), "{err}");

        run_with(&args(&["show", "blog"]), &store, || Ok(microcms())).unwrap();
        run_with(&args(&["delete", "blog"]), &store, || Ok(microcms())).unwrap();
        assert!(store.get("blog").unwrap().is_none());
    }

    /// ほかの種類の資格情報は、上書きも削除もしない
    #[test]
    fn test_other_entries_are_not_touched() {
        let store = MemoryStore::default();
        store
            .set(
                "blog",
                r#"{"kind":"wordpress","url":"https://a.example","username":"u","password":"p"}"#,
            )
            .unwrap();
        let err = run_with(&args(&["set", "blog"]), &store, || Ok(microcms()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("holds other credentials"), "{err}");
        // 入力を待つ間に、ほかの資格情報が入ったときも、上書きしない
        let racing = MemoryStore::default();
        let err = run_with(&args(&["set", "blog"]), &racing, || {
            racing
                .set(
                    "blog",
                    r#"{"kind":"wordpress","url":"https://a.example","username":"u","password":"p"}"#,
                )
                .unwrap();
            Ok(microcms())
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("holds other credentials"), "{err}");
        assert!(racing.get("blog").unwrap().unwrap().contains("wordpress"));
        let err = run_with(&args(&["delete", "blog"]), &store, || Ok(microcms()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("not deleted"), "{err}");
        assert!(store.get("blog").unwrap().is_some());
        // APIキーとして読もうとしても、読まない
        assert!(read_api_site_credentials(&store, "blog").is_err());
    }
}
