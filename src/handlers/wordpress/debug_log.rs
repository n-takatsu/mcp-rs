//! `get_debug_log`: サイトの`debug.log`の末尾を読む（#839）
//!
//! AIがテーマ・CSSの変更を使い捨てのサイトで試したとき、PHPのエラーを
//! 自分で確かめられるようにする。読むのは、mcp-rsが動く機械の上の
//! ファイルだけ（設定の`debug_log`。本番のサーバーから読む経路は#924）。
//! 返す前に、資格情報・メールアドレスらしい部分を伏せる。

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::*;

pub(super) const DEBUG_LOG_TOOL_NAME: &str = "get_debug_log";

/// 返す行数の既定と上限
const DEFAULT_LINES: u64 = 100;
const MAX_LINES: u64 = 500;
/// ファイルの末尾から読む大きさ。これより前の行は読まない
const MAX_READ_BYTES: u64 = 256 * 1024;
/// 1行の長さの上限（文字数）。長いスタックトレース等を切る
const MAX_LINE_CHARS: usize = 1000;
/// `contains`の長さの上限
const MAX_FILTER_CHARS: usize = 200;

/// 伏せた部分に入れる文字列
const REDACTED: &str = "[REDACTED]";

/// `define( 'DB_PASSWORD', '...' )`等、PHPの定数の値
static DEFINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(define\s*\(\s*['"][a-z0-9_]*(?:password|passwd|secret|token|key|salt)[a-z0-9_]*['"]\s*,\s*)(?:'[^']*'|"[^"]*")"#)
        .expect("valid regex")
});

/// `password=...`・`'api_key' => '...'`・`token: ...`等、名前の付いた値。
/// 名前に`password`等を含むもの（`DB_PASSWORD`・`user_pass`は含む。
/// `passed`・`bypass`は含まない）
static KEY_VALUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)((?:^|[^a-z0-9_])[a-z0-9_\-]*(?:password|passwd|pwd|secret|token|api_?key|auth_?key|access_?key|private_?key|_pass|nonce|salt|cookie|authorization|session_?id)[a-z0-9_\-]*['"\]]*\s*(?:=>|=|:)\s*['"]?)([^\s'",;&)\]]+)"#,
    )
    .expect("valid regex")
});

/// `Bearer ...`・`Basic ...`等、Authorizationの値
static AUTH_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer|basic|digest)\s+[a-z0-9._~+/=\-]{8,}").expect("valid regex")
});

/// URLのユーザー名・パスワード（`mysql://user:pass@host`）
static URL_USERINFO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://)[^\s/@:]+:[^\s/@]+@").expect("valid regex")
});

/// JWT（`eyJ...`の3つの部分）
static JWT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\beyJ[a-zA-Z0-9_\-]+\.[a-zA-Z0-9_\-]+\.[a-zA-Z0-9_\-]+").expect("valid regex")
});

/// WordPressのアプリケーションパスワード（4文字の組が6つ）
static APP_PASSWORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[a-zA-Z0-9]{4}(?: [a-zA-Z0-9]{4}){5}\b").expect("valid regex"));

/// メールアドレス
static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[a-zA-Z0-9._%+\-]+@[a-zA-Z0-9\-]+(?:\.[a-zA-Z0-9\-]+)*\.[a-zA-Z]{2,}")
        .expect("valid regex")
});

/// 設定の`debug_log`を確かめる。空や相対パスは断る（mcp-rsの作業フォルダは
/// 起動の仕方で変わるため）。ファイルはまだ無くてよい（WordPressは、最初の
/// エラーで作る）
pub(super) fn check_debug_log_path(path: Option<&str>) -> Result<Option<PathBuf>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let path = path.trim();
    if path.is_empty() || !Path::new(path).is_absolute() {
        return Err(
            "debug_log must be the full path of the debug.log file on the machine mcp-rs runs on, such as C:/wp-sandbox/wp-content/debug.log"
                .to_string(),
        );
    }
    Ok(Some(PathBuf::from(path)))
}

/// `get_debug_log`のツールの定義
pub(super) fn debug_log_tool_definition() -> Tool {
    Tool {
        name: DEBUG_LOG_TOOL_NAME.to_string(),
        title: Some("Read the PHP error log".to_string()),
        description: format!(
            "Read the end of the site's debug.log (the PHP errors and warnings WordPress writes when WP_DEBUG and WP_DEBUG_LOG are on), to check a theme or CSS change tried on the site. Changes nothing. Only for a site whose debug.log is on the machine mcp-rs runs on (debug_log in the mcp-rs config), such as a disposable WordPress made with wp-env. Passwords, tokens, Authorization and Cookie values, and email addresses are replaced with {REDACTED} or [EMAIL], as far as mcp-rs can tell: do not rely on it for other personal data. Returns at most {MAX_LINES} lines from the last {} KB of the file, the newest last."
            ,
            MAX_READ_BYTES / 1024
        ),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "lines": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_LINES,
                    "description": format!("How many lines to return from the end (default {DEFAULT_LINES})")
                },
                "contains": {
                    "type": "string",
                    "maxLength": MAX_FILTER_CHARS,
                    "description": "Return only the lines that contain this text, ignoring case (optional, such as 'Fatal error' or a theme's folder name)"
                }
            },
            "required": []
        }),
        ..Default::default()
    }
}

/// 1行の資格情報・メールアドレスらしい部分を伏せる。伏せたかを返す
pub(super) fn redact_line(line: &str) -> (String, bool) {
    let mut text = line.to_string();
    let mut redacted = false;
    let mut apply = |re: &Regex, replacement: &str| {
        if re.is_match(&text) {
            text = re.replace_all(&text, replacement).into_owned();
            redacted = true;
        }
    };
    apply(&DEFINE_RE, "${1}'[REDACTED]'");
    apply(&URL_USERINFO_RE, "${1}[REDACTED]@");
    apply(&AUTH_SCHEME_RE, "${1} [REDACTED]");
    apply(&JWT_RE, REDACTED);
    apply(&KEY_VALUE_RE, "${1}[REDACTED]");
    apply(&EMAIL_RE, "[EMAIL]");
    // ふつうの英単語の並び（`this text that will have some`）は伏せない。
    // アプリケーションパスワードは、数字と英字が混ざる
    let replaced = APP_PASSWORD_RE.replace_all(&text, |caps: &regex::Captures| {
        let found = &caps[0];
        if found.chars().any(|c| c.is_ascii_digit())
            && found.chars().any(|c| c.is_ascii_alphabetic())
        {
            REDACTED.to_string()
        } else {
            found.to_string()
        }
    });
    if replaced != text {
        text = replaced.into_owned();
        redacted = true;
    }
    (text, redacted)
}

/// ファイルの末尾（`MAX_READ_BYTES`まで）の行。途中から読んだときは、
/// 最初の切れた行を除く。ファイルが無ければ`None`
fn read_tail(path: &Path) -> std::io::Result<Option<(Vec<String>, u64)>> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let size = file.metadata()?.len();
    let start = size.saturating_sub(MAX_READ_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    Ok(Some((lines, size)))
}

fn truncate_line(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let mut cut: String = line.chars().take(MAX_LINE_CHARS).collect();
    cut.push_str(" …(cut)");
    cut
}

impl WordPressHandler {
    /// `get_debug_log`（#839）
    pub(super) async fn get_debug_log_text(
        &self,
        args: &HashMap<String, serde_json::Value>,
    ) -> Result<String, McpError> {
        let Some(path) = self.debug_log.clone() else {
            return Err(McpError::InvalidParams(
                "get_debug_log is not set up for this site: write debug_log (the full path of its debug.log on the machine mcp-rs runs on) in the site's table of the mcp-rs config".to_string(),
            ));
        };
        let lines = match args.get("lines") {
            None | Some(serde_json::Value::Null) => DEFAULT_LINES,
            Some(value) => value
                .as_u64()
                .filter(|n| (1..=MAX_LINES).contains(n))
                .ok_or_else(|| {
                    McpError::InvalidParams(format!(
                        "lines must be a whole number from 1 to {MAX_LINES}"
                    ))
                })?,
        };
        let contains = match args.get("contains") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text))
                if !text.trim().is_empty() && text.chars().count() <= MAX_FILTER_CHARS =>
            {
                Some(text.trim().to_lowercase())
            }
            Some(_) => {
                return Err(McpError::InvalidParams(format!(
                    "contains must be text of 1 to {MAX_FILTER_CHARS} characters"
                )))
            }
        };
        let tail = tokio::task::spawn_blocking(move || read_tail(&path))
            .await
            .map_err(|e| McpError::Other(format!("Could not read debug.log: {e}")))?
            // 場所は出さない（HTTPでは、サーバーのフォルダ構成を相手に見せる）
            .map_err(|e| McpError::Other(format!("Could not read debug.log: {}", e.kind())))?;
        let Some((all, size)) = tail else {
            return Ok("There is no debug.log yet. WordPress writes it when WP_DEBUG and WP_DEBUG_LOG are true in wp-config.php and a PHP error or warning happens. Check that debug_log in the mcp-rs config is where WordPress writes it (by default wp-content/debug.log).".to_string());
        };
        let matching: Vec<&String> = all
            .iter()
            .filter(|line| {
                contains
                    .as_deref()
                    .is_none_or(|text| line.to_lowercase().contains(text))
            })
            .collect();
        let from = matching.len().saturating_sub(lines as usize);
        let mut redacted_lines = 0;
        let shown: Vec<String> = matching[from..]
            .iter()
            .map(|line| {
                let (line, redacted) = redact_line(&truncate_line(line));
                if redacted {
                    redacted_lines += 1;
                }
                line
            })
            .collect();
        let mut text = format!(
            "debug.log: {size} bytes. {} of {} lines{} from the last {} KB, the newest last.",
            shown.len(),
            matching.len(),
            if contains.is_some() {
                " that contain the text"
            } else {
                ""
            },
            MAX_READ_BYTES.min(size).div_ceil(1024),
        );
        if redacted_lines > 0 {
            text.push_str(&format!(
                " Values that look like passwords, tokens or email addresses were hidden in {redacted_lines} lines."
            ));
        }
        if shown.is_empty() {
            text.push_str("\n\nNo lines.");
        } else {
            text.push_str("\n\n");
            text.push_str(&shown.join("\n"));
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    /// 資格情報・メールアドレスらしい部分を伏せる（#839）
    #[test]
    fn test_redact_line() {
        let cases = [
            (
                "PHP Warning: login failed for password=hunter2&user=bob",
                "password=[REDACTED]&user=bob",
            ),
            (
                "Array ( [user_pass] => s3cret [name] => bob )",
                "[user_pass] => [REDACTED] [name] => bob",
            ),
            (
                "define( 'DB_PASSWORD', 'abc def' );",
                "define( 'DB_PASSWORD', '[REDACTED]' );",
            ),
            (
                "{\"api_key\": \"sk-12345\", \"ok\": true}",
                "\"api_key\": \"[REDACTED]\", \"ok\": true",
            ),
            (
                "Authorization: Bearer abcdefgh12345678",
                "Authorization: [REDACTED]",
            ),
            ("header Basic dXNlcjpwYXNzd29yZA==", "Basic [REDACTED]"),
            (
                "dsn mysql://root:pw@db:3306/wp",
                "mysql://[REDACTED]@db:3306/wp",
            ),
            (
                "token eyJhbGciOi.eyJzdWIiOi.c2lnbmF0dXJl here",
                "token [REDACTED] here",
            ),
            (
                "app password abcd EFGH 1234 ijkl MNOP 5678 used",
                "app password [REDACTED] used",
            ),
            (
                "mail to taro.yamada@example.co.jp failed",
                "mail to [EMAIL] failed",
            ),
            ("Cookie: wordpress_logged_in=abc123", "Cookie: [REDACTED]"),
        ];
        for (line, expected) in cases {
            let (text, redacted) = redact_line(line);
            assert!(redacted, "{line}");
            assert!(text.contains(expected), "{line} -> {text}");
        }
        // 伏せないもの
        for line in [
            "PHP Fatal error:  Uncaught Error: Call to undefined function foo() in /var/www/html/wp-content/themes/x/functions.php:12",
            "PHP Notice: the test passed, bypass is off",
            "Stack trace: #0 {main}",
            "PHP Notice: this text that will have some words",
        ] {
            let (text, redacted) = redact_line(line);
            assert!(!redacted, "{line} -> {text}");
            assert_eq!(text, line);
        }
    }

    #[test]
    fn test_check_debug_log_path() {
        assert_eq!(check_debug_log_path(None), Ok(None));
        for bad in ["", "  ", "wp-content/debug.log"] {
            assert!(check_debug_log_path(Some(bad)).is_err(), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("debug.log");
        assert_eq!(
            check_debug_log_path(Some(path.to_str().unwrap())),
            Ok(Some(path))
        );
    }

    async fn read_log(handler: &WordPressHandler, args: serde_json::Value) -> String {
        let result = call_tool_with(handler, DEBUG_LOG_TOOL_NAME, args)
            .await
            .unwrap();
        tool_text(&result).to_string()
    }

    #[tokio::test]
    async fn test_get_debug_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("debug.log");
        let mut handler = handler_for_local_server("http://127.0.0.1:9".to_string());

        // 設定が無ければ、使えない
        let error = call_tool_with(&handler, DEBUG_LOG_TOOL_NAME, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("not set up"), "{error}");

        // ファイルがまだ無い
        handler.debug_log = Some(path.clone());
        let text = read_log(&handler, serde_json::json!({})).await;
        assert!(text.contains("no debug.log yet"), "{text}");

        let mut log = String::new();
        for n in 1..=150 {
            log.push_str(&format!(
                "[19-Dec-2026 00:00:{:02} UTC] PHP Notice: line {n}\n",
                n % 60
            ));
        }
        log.push_str("[19-Dec-2026 00:01:00 UTC] PHP Fatal error: oops for admin@example.com\n");
        std::fs::write(&path, &log).unwrap();

        // 既定は末尾の100行。伏せる
        let text = read_log(&handler, serde_json::json!({})).await;
        assert!(text.contains("100 of 151 lines"), "{text}");
        assert!(
            text.contains("line 52\n") && !text.contains("line 51\n"),
            "{text}"
        );
        assert!(text.ends_with("oops for [EMAIL]"), "{text}");
        assert!(text.contains("hidden in 1 lines"), "{text}");

        // 絞り込みと行数
        let text = read_log(
            &handler,
            serde_json::json!({ "contains": "fatal ERROR", "lines": 5 }),
        )
        .await;
        assert!(
            text.contains("1 of 1 lines that contain the text"),
            "{text}"
        );

        // 大きなファイルは、末尾だけを読む（切れた最初の行は除く）
        let big = "x".repeat(MAX_READ_BYTES as usize) + "\nlast line\n";
        std::fs::write(&path, big).unwrap();
        let text = read_log(&handler, serde_json::json!({})).await;
        assert!(text.contains("1 of 1 lines"), "{text}");
        assert!(text.ends_with("last line"), "{text}");

        for bad in [
            serde_json::json!({ "lines": 0 }),
            serde_json::json!({ "lines": MAX_LINES + 1 }),
            serde_json::json!({ "contains": "" }),
            serde_json::json!({ "contains": 3 }),
        ] {
            let error = call_tool_with(&handler, DEBUG_LOG_TOOL_NAME, bad.clone())
                .await
                .unwrap_err();
            assert!(
                matches!(error, McpError::InvalidParams(_)),
                "{bad}: {error}"
            );
        }
    }
}
