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

/// 引用符で囲んだ値。`\"`等のエスケープを含めて、閉じる引用符まで。閉じる
/// 引用符が無ければ（切れた最後の行等）、行の終わりまで
const QUOTED: &str = r#""(?:[^"\\]|\\.)*(?:"|\\?$)|'(?:[^'\\]|\\.)*(?:'|\\?$)"#;

/// `define( 'DB_PASSWORD', '...' )`等、PHPの定数の値
static DEFINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(define\s*\(\s*['"][a-z0-9_]*(?:password|passwd|secret|token|key|salt)[a-z0-9_]*['"]\s*,\s*)(?:{QUOTED})"#
    ))
    .expect("valid regex")
});

/// `password=...`・`'api_key' => '...'`・`token: ...`等、名前の付いた値。
/// 名前に`password`等を含むもの（`DB_PASSWORD`・`user_pass`は含む。
/// `passed`・`bypass`は含まない）。引用符で囲んだ値は、空白を含めて全体を
/// 伏せる
static KEY_VALUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?i)({SECRET_NAME})({QUOTED}|[^\s'",;&)]+)"#)).expect("valid regex")
});

/// 秘密らしい名前と、値の前の`=`・`=>`・`:`まで
const SECRET_NAME: &str = r#"(?:^|[^a-z0-9_])[a-z0-9_\-]*(?:password|passwd|pwd|secret|token|api_?key|auth_?key|access_?key|private_?key|_pass|nonce|salt|cookie|authorization|session_?id)[a-z0-9_\-]*['"\]]*\s*(?:=>|=|:)\s*"#;

/// 秘密らしい名前の、引用符で始まって行の終わりまで閉じない値。値は次の
/// 行に続く（複数行の秘密鍵等。v0.34.0の前のレビュー、PR #943）。
/// 2つ目のグループは、開いた引用符
static OPEN_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)(?:{SECRET_NAME})(?:(")(?:[^"\\]|\\.)*\\?|(')(?:[^'\\]|\\.)*\\?)$"#
    ))
    .expect("valid regex")
});

/// PEMの秘密鍵の始まりと終わり（`-----BEGIN RSA PRIVATE KEY-----`等）
static PEM_BEGIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").expect("valid regex"));
static PEM_END_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"-----END [A-Z0-9 ]*PRIVATE KEY-----").expect("valid regex"));

/// `Authorization:`・`Proxy-Authorization:`の見出し。`Basic`の短い値や、
/// `Digest`の`response=`等が残らないよう、行の終わりまで伏せる
/// （PR #925の3回目のレビュー）
static AUTHORIZATION_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b((?:proxy-)?authorization\s*:\s*)\S.*$").expect("valid regex")
});

/// `Cookie:`・`Set-Cookie:`の見出し。`;`で区切った値がいくつも続くので、
/// 行の終わりまで伏せる
static COOKIE_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b((?:set-)?cookie\s*:\s*)\S.*$").expect("valid regex"));

/// `Bearer ...`・`Basic ...`等、Authorizationの値
static AUTH_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer|basic|digest)\s+[a-z0-9._~+/=\-]{8,}").expect("valid regex")
});

/// URLのユーザー名・パスワード（`mysql://user:pass@host`）。パスワードに
/// `@`があっても、最後の`@`まで伏せる（PR #925の5回目のレビュー）
static URL_USERINFO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://)[^\s/@:]+:[^\s/?#]+@").expect("valid regex")
});

/// JWT（`eyJ...`の3つの部分）
static JWT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\beyJ[a-zA-Z0-9_\-]+\.[a-zA-Z0-9_\-]+\.[a-zA-Z0-9_\-]+").expect("valid regex")
});

/// WordPressのアプリケーションパスワード（4文字の組が6つ）らしい、4文字の組が
/// 6つ以上続くまとまり。まとまり全体を1つとして伏せるかを決める（組の数え方で
/// パスワードの一部が残らないよう。PR #925の4〜7回目のレビュー）
static APP_PASSWORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[a-zA-Z0-9]{4}(?: [a-zA-Z0-9]{4}){5,}\b").expect("valid regex")
});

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
    // アプリケーションパスワードは、`password=`等の置き換えで組が分かれる
    // 前に伏せる。4文字の組が6つ以上続くまとまりは、直前40文字かまとまりの
    // 中に`pass`（`password`等）があるか、数字と英字が混ざれば、まとまり全体を
    // 伏せる（英字だけのアプリケーションパスワードもある）。後ろに続く4文字の
    // 語（`used`等）も伏せることがあるが、パスワードの一部は残さない。
    // ふつうの英単語の並び（`this text that will have some`）は残す
    let replaced = APP_PASSWORD_RE.replace_all(&text, |caps: &regex::Captures| {
        let found = &caps[0];
        let start = caps.get(0).map_or(0, |m| m.start());
        let before: String = line[..start].chars().rev().take(40).collect();
        let near_pass =
            before.to_lowercase().contains("ssap") || found.to_lowercase().contains("pass");
        let mixed = found.chars().any(|c| c.is_ascii_digit())
            && found.chars().any(|c| c.is_ascii_alphabetic());
        if near_pass || mixed {
            REDACTED.to_string()
        } else {
            found.to_string()
        }
    });
    if replaced != text {
        text = replaced.into_owned();
        redacted = true;
    }
    let mut apply = |re: &Regex, replacement: &str| {
        if re.is_match(&text) {
            text = re.replace_all(&text, replacement).into_owned();
            redacted = true;
        }
    };
    apply(&DEFINE_RE, "${1}'[REDACTED]'");
    apply(&URL_USERINFO_RE, "${1}[REDACTED]@");
    apply(&AUTHORIZATION_HEADER_RE, "${1}[REDACTED]");
    apply(&AUTH_SCHEME_RE, "${1} [REDACTED]");
    apply(&JWT_RE, REDACTED);
    apply(&COOKIE_HEADER_RE, "${1}[REDACTED]");
    apply(&EMAIL_RE, "[EMAIL]");
    // 引用符で囲んだ値は、引用符を残す。伏せた後の`[REDACTED]`・`[EMAIL]`は
    // そのまま（`[`で始まる値も伏せるので、伏せた印とだけ見分ける）
    let replaced = KEY_VALUE_RE.replace_all(&text, |caps: &regex::Captures| {
        let value = &caps[2];
        if value == REDACTED || value == "[EMAIL]" {
            return caps[0].to_string();
        }
        let quote = match value.chars().next() {
            Some(q @ ('"' | '\'')) => q.to_string(),
            _ => String::new(),
        };
        format!("{}{quote}{REDACTED}{quote}", &caps[1])
    });
    if replaced != text {
        text = replaced.into_owned();
        redacted = true;
    }
    (text, redacted)
}

/// 行の中の、エスケープされていない最初の`quote`の位置
fn closing_quote(line: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            return Some(i);
        }
    }
    None
}

/// 秘密らしい名前の、行の終わりまで閉じない値の、開いた引用符
fn open_quote(line: &str) -> Option<char> {
    let caps = OPEN_SECRET_RE.captures(line)?;
    Some(if caps.get(1).is_some() { '"' } else { '\'' })
}

/// 行の中のPEMの秘密鍵を`[REDACTED]`に置き換える。`inside_key`は、前の行から
/// 秘密鍵が続いているか。2つ目は、秘密鍵が次の行へ続くか
fn mask_keys(line: &str, inside_key: bool) -> (String, bool) {
    let mut text = String::new();
    let mut rest = line;
    if inside_key {
        text.push_str(REDACTED);
        match PEM_END_RE.find(rest) {
            Some(end) => rest = &rest[end.end()..],
            None => return (text, true),
        }
    }
    while let Some(begin) = PEM_BEGIN_RE.find(rest) {
        text.push_str(&rest[..begin.start()]);
        text.push_str(REDACTED);
        match PEM_END_RE.find_at(rest, begin.end()) {
            Some(end) => rest = &rest[end.end()..],
            None => return (text, true),
        }
    }
    text.push_str(rest);
    (text, false)
}

/// 行ごとに、資格情報・メールアドレスらしい部分を伏せる。行をまたぐ値
/// （PEMの秘密鍵、秘密らしい名前の、引用符が次の行まで閉じない値）は、
/// 続きの行も伏せる。読み始めが秘密鍵の途中（`-----BEGIN`より前に
/// `-----END`がある）なら、その`-----END`までを伏せる（v0.34.0の前の
/// レビュー、PR #943）。伏せたかを行ごとに返す
///
/// 秘密鍵を先に`[REDACTED]`に置き換え、行を分けずに調べる。分けて調べると、
/// 秘密鍵を含む値や`Authorization:`の残りが、名前と離れて残る（PR #946の
/// レビュー）
fn redact_lines(lines: &[String]) -> Vec<(String, bool)> {
    let mut inside_key = lines
        .iter()
        .find_map(|line| {
            let end = PEM_END_RE.find(line).map(|m| m.start());
            let begin = PEM_BEGIN_RE.find(line).map(|m| m.start());
            match (begin, end) {
                (None, None) => None,
                (Some(begin), Some(end)) => Some(end < begin),
                (begin, _) => Some(begin.is_none()),
            }
        })
        .unwrap_or(false);
    // 前の行から続く値の引用符。値の中の秘密鍵が終わっても、引用符が閉じる
    // までは続く
    let mut quote: Option<char> = None;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let (masked, key_continues) = mask_keys(line, inside_key);
        inside_key = key_continues;
        let has_key = masked != *line;
        let Some(open) = quote else {
            let (text, redacted) = redact_line(&masked);
            quote = open_quote(&masked);
            out.push((text, redacted || has_key || quote.is_some()));
            continue;
        };
        let Some(end) = closing_quote(&masked, open) else {
            out.push((REDACTED.to_string(), true));
            continue;
        };
        let rest = &masked[end..];
        quote = open_quote(rest).or_else(|| open_quote(&masked));
        // 前の値が閉じずに切れていて、この行が別の値の始まりのこともある。
        // 行全体で見て秘密らしい値があれば、どちらとも決めずに行を伏せる
        let text = if redact_line(&masked).1 || quote.is_some() {
            REDACTED.to_string()
        } else {
            format!("{REDACTED}{}", redact_line(rest).0)
        };
        out.push((text, true));
    }
    out
}

/// 読むためにファイルを開く。Unixでは`O_NONBLOCK`で開く（FIFOを開くと、
/// 書く側が来るまで止まり、スレッドを占め続ける。PR #925・#943のレビュー）。
/// ふつうのファイルの読み書きは、`O_NONBLOCK`の影響を受けない
fn open_without_waiting(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

/// ファイルの末尾（`MAX_READ_BYTES`まで）の行。行の途中から読んだときは、
/// 最初の切れた行を除く（読み始めの直前が改行なら、最初の行は欠けていない）。
/// ファイルが無ければ`None`
fn read_tail(path: &Path) -> std::io::Result<Option<(Vec<String>, u64)>> {
    let mut file = match open_without_waiting(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    // ふつうのファイルでなければ（FIFO・フォルダ等）、読まない。開いた後の
    // ものを確かめる（確かめてから開くと、その間に置き換えられる。v0.34.0の
    // 前のレビュー、PR #943）
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let size = meta.len();
    let start = size.saturating_sub(MAX_READ_BYTES);
    // 途中から読むときは、直前の1バイトも読み、改行かを見る
    let before = u64::from(start > 0);
    file.seek(SeekFrom::Start(start - before))?;
    let mut bytes = Vec::new();
    file.take(MAX_READ_BYTES + before).read_to_end(&mut bytes)?;
    let cut = before == 1 && bytes.first() != Some(&b'\n');
    let body = if before == 1 && !bytes.is_empty() {
        &bytes[1..]
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(body);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if cut && !lines.is_empty() {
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
        // 伏せてから絞り込む（伏せる前の値で絞ると、一致するかどうかで
        // 伏せた値を当てられる）。切るのは伏せた後（切ると、値の終わりの
        // 引用符が無くなり、伏せられなくなる）
        let matching: Vec<(String, bool)> = redact_lines(&all)
            .into_iter()
            .filter(|(line, _)| {
                contains
                    .as_deref()
                    .is_none_or(|text| line.to_lowercase().contains(text))
            })
            .collect();
        let from = matching.len().saturating_sub(lines as usize);
        let redacted_lines = matching[from..].iter().filter(|(_, r)| *r).count();
        let shown: Vec<String> = matching[from..]
            .iter()
            .map(|(line, _)| truncate_line(line))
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
                "app password [REDACTED]",
            ),
            (
                "mail to taro.yamada@example.co.jp failed",
                "mail to [EMAIL] failed",
            ),
            ("Cookie: wordpress_logged_in=abc123", "Cookie: [REDACTED]"),
            // 引用符の中の空白、`;`の後のCookie、`password=`の後の
            // アプリケーションパスワードも、全体を伏せる（PR #925のレビュー）
            (
                "{\"password\": \"alpha bravo\", \"ok\": 1}",
                "\"password\": \"[REDACTED]\", \"ok\": 1",
            ),
            ("Cookie: foo=abc; sid=secret", "Cookie: [REDACTED]"),
            (
                "password=abcd EFGH 1234 ijkl MNOP 5678 end",
                "password=[REDACTED] end",
            ),
            // `[`を含む値、エスケープした引用符、閉じる引用符の無い値
            // （PR #925の2回目のレビュー）
            ("login password=[hunter2] x", "password=[REDACTED] x"),
            ("login password=alpha[bravo x", "password=[REDACTED] x"),
            // `Authorization:`の短い値・`Digest`の`response=`、英字だけの
            // アプリケーションパスワード（PR #925の3回目のレビュー）
            ("Authorization: Basic dTpw", "Authorization: [REDACTED]"),
            (
                "Authorization: Digest username=\"editor\", response=\"0123bravo\"",
                "Authorization: [REDACTED]",
            ),
            (
                "app password abcd EFGH ijkl MNOP qrst UVWX used",
                "app password [REDACTED]",
            ),
            // 名前の`pass`が4文字でも、1組目と数えない（PR #925の4回目）
            (
                "app pass abcd EFGH ijkl MNOP qrst UVWX used",
                "app [REDACTED]",
            ),
            // 名前と値の間に言葉がある。パスワードの中の`@`（PR #925の5回目）
            (
                "app password is abcd EFGH ijkl MNOP qrst UVWX used",
                "app password is [REDACTED]",
            ),
            // 間の言葉の`pass`を1組目と数えても、6組とも伏せる（6回目）
            (
                "password failed; pass abcd EFGH ijkl MNOP qrst UVWX used",
                "password failed; [REDACTED]",
            ),
            // 1行に2つ（PR #925の7回目）
            (
                "password abcd EFGH ijkl MNOP qrst UVWX pass zzzz YYYY xxxx WWWW vvvv UUUU",
                "password [REDACTED]",
            ),
            (
                "dsn mysql://user:p@ss@w0rd@host/db",
                "mysql://[REDACTED]@host/db",
            ),
            (
                "{\"password\": \"ab\\\"bravo\", \"ok\": 1}",
                "\"password\": \"[REDACTED]\", \"ok\": 1",
            ),
            (
                "{\"password\": \"hunter2bravo",
                "\"password\": \"[REDACTED]\"",
            ),
            (
                "define('DB_PASSWORD', 'ab\\'bravo');",
                "define('DB_PASSWORD', '[REDACTED]');",
            ),
        ];
        for (line, expected) in cases {
            let (text, redacted) = redact_line(line);
            assert!(redacted, "{line}");
            assert!(text.contains(expected), "{line} -> {text}");
            for secret in [
                "bravo",
                "sid=secret",
                "MNOP",
                "hunter2",
                "dTpw",
                "w0rd",
                "UVWX",
                "UUUU",
            ] {
                assert!(!text.contains(secret), "{line} -> {text}");
            }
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

    fn lines_of(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    /// 行をまたぐ秘密の値は、続きの行も伏せる（v0.34.0の前のレビュー、PR #943）
    #[test]
    fn test_redact_lines() {
        let secrets = ["MIIEvQIB", "AoGBALx", "Zm9vYmFy", "hunter2"];
        let check = |log: &str, kept: &[&str]| {
            let out = redact_lines(&lines_of(log));
            let text = out
                .iter()
                .map(|(line, _)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            for secret in secrets {
                assert!(!text.contains(secret), "{log}\n->\n{text}");
            }
            for keep in kept {
                assert!(text.contains(keep), "{keep}: {log}\n->\n{text}");
            }
            out
        };

        // PEMの秘密鍵。名前が無くても、引用符が無くても伏せる
        let out = check(
            "PHP Notice: key is -----BEGIN PRIVATE KEY-----\nMIIEvQIB\nAoGBALx\n-----END PRIVATE KEY----- after\nPHP Notice: next",
            &["PHP Notice: key is", "after", "PHP Notice: next"],
        );
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [true, true, true, true, false]
        );
        // 同じ行で閉じる秘密鍵（JSONの`\n`等）
        check(
            r"config: -----BEGIN RSA PRIVATE KEY-----\nMIIEvQIB\n-----END RSA PRIVATE KEY----- ok",
            &["config:", " ok"],
        );
        // 秘密らしい名前の、引用符が次の行まで閉じない値
        let out = check(
            "private_key=\"Zm9vYmFy\nAoGBALx\nMIIEvQIB\" user=bob\nPHP Notice: next",
            &["private_key=", "user=bob", "PHP Notice: next"],
        );
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [true, true, true, false]
        );
        // エスケープした引用符では閉じない
        check(
            "'password' => 'ab\\'\nhunter2' ]\nok",
            &["'password' =>", "ok"],
        );
        // 読み始めが秘密鍵の途中
        let out = check(
            "AoGBALx\nMIIEvQIB\n-----END PRIVATE KEY-----\nPHP Notice: next\n-----BEGIN PRIVATE KEY-----\nZm9vYmFy",
            &["PHP Notice: next"],
        );
        assert_eq!(
            out.iter().map(|(_, r)| *r).collect::<Vec<_>>(),
            [true, true, true, false, true, true]
        );
        // 秘密鍵の後ろに続く、同じ値・同じ見出しの残り（PR #946のレビュー）
        const KEY: &str = "-----BEGIN PRIVATE KEY-----MIIEvQIB-----END PRIVATE KEY-----";
        check(
            &format!("password=\"{KEY}hunter2\" ok"),
            &["password=", " ok"],
        );
        check(
            &format!("password=\"{KEY} hunter2\" ok"),
            &["password=", " ok"],
        );
        check(
            &format!("Authorization: {KEY} hunter2"),
            &["Authorization:"],
        );
        check(&format!("Cookie: a={KEY}; b=hunter2"), &["Cookie:"]);
        check(
            "password=\"-----BEGIN PRIVATE KEY-----\nMIIEvQIB\n-----END PRIVATE KEY-----hunter2\nhunter2\" ok\nnext",
            &["password=", " ok", "next"],
        );
        // 前の値が閉じずに切れて、次の行に別の値がある（PR #946のレビュー）
        check(
            "password=\"Zm9vYmFy\npassword=\"hunter2\"\nPHP Notice: next",
            &["password=", "PHP Notice: next"],
        );
        check(
            "password=\"Zm9vYmFy\npassword=\"MIIEvQIB\nhunter2\"\nPHP Notice: next",
            &["PHP Notice: next"],
        );
        // ふつうの行は、今までどおり
        let log = "PHP Notice: the test passed\nStack trace: #0 {main}";
        assert_eq!(
            redact_lines(&lines_of(log)),
            lines_of(log)
                .into_iter()
                .map(|line| (line, false))
                .collect::<Vec<_>>()
        );
    }

    /// FIFOは、開くところで止まらずに断る（v0.34.0の前のレビュー、PR #943）
    #[cfg(unix)]
    #[test]
    fn test_read_tail_refuses_a_fifo_without_waiting() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("debug.log");
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name`は、NULで終わる正しいパス
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(read_tail(&path).map(|_| ()));
        });
        let result = wait
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("read_tail waited on the FIFO");
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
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

        // 読み始めの直前が改行なら、最初の行は欠けていないので残す
        let first = "Fatal error\n";
        let rest = "x\n".repeat((MAX_READ_BYTES as usize - first.len()) / 2);
        std::fs::write(&path, format!("\n{first}{rest}")).unwrap();
        let text = read_log(&handler, serde_json::json!({ "contains": "fatal error" })).await;
        assert!(text.contains("1 of 1 lines"), "{text}");

        // 伏せた値では絞り込めない。長い行は、伏せてから切る
        let long = format!("define('DB_PASSWORD', '{}');", "s".repeat(1100));
        std::fs::write(&path, format!("token=123456\n{long}\n")).unwrap();
        let text = read_log(&handler, serde_json::json!({ "contains": "token=123" })).await;
        assert!(text.contains("No lines."), "{text}");
        let text = read_log(&handler, serde_json::json!({ "contains": "DB_PASSWORD" })).await;
        assert!(
            text.contains("'[REDACTED]'") && !text.contains("sss"),
            "{text}"
        );

        // ふつうのファイルでなければ、読まない
        handler.debug_log = Some(dir.path().to_path_buf());
        let error = call_tool_with(&handler, DEBUG_LOG_TOOL_NAME, serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Could not read"), "{error}");
        handler.debug_log = Some(path.clone());
        let text = read_log(&handler, serde_json::json!({ "contains": "DB_PASSWORD" })).await;
        assert!(
            text.contains("'[REDACTED]'") && !text.contains("sss"),
            "{text}"
        );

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
