//! スラッグの確かめ（WordPressのsanitize_titleと同じ形か）

use super::*;

/// `<?`の後の`instruction`で、処理命令が終わる位置（`?>`の`>`の次）。PHPの
/// `strip_tags`と同じく、`"`の中（`'`は数えるが、終わりは止めない）と、
/// `(`が`)`で閉じていない間は終えない。`\`の後の引用符は数えない。
/// 終わらなければ`None`（PR #781のレビュー）。引用符と括弧は、PHPと同じく
/// 最後の1文字（`lc`）だけで追う（入れ子にしない。`'"'`の後は`'`の中とみ
/// なし、`(`を数えない）
pub(super) fn processing_instruction_end(instruction: &str) -> Option<usize> {
    // PHPの`lc`。`<`で始まり、引用符が閉じたら空（`\0`）
    let mut last = '<';
    let mut parentheses = 0i64;
    let mut previous = '?';
    for (i, c) in instruction.char_indices() {
        match c {
            '"' | '\'' if previous != '\\' => {
                last = if last == c { '\0' } else { c };
            }
            '(' if last != '"' && last != '\'' => {
                last = '(';
                parentheses += 1;
            }
            ')' if last != '"' && last != '\'' => {
                last = ')';
                parentheses -= 1;
            }
            '>' if parentheses == 0 && last != '"' && previous == '?' => {
                return Some(i + 1);
            }
            _ => {}
        }
        previous = c;
    }
    None
}

/// WordPressがスラッグを作るときに取り除く、HTMLのタグを除いた文字列
/// （#750）。PHPの`strip_tags`と同じく、引用符の中の`>`ではタグを閉じず
/// （`<a title='>→'>`は全部消える）、入れ子の`<`は数え、`<!--`は`-->`まで
/// 消し、`<?`は`?>`まで消す。閉じないタグは、残りを全部消す。`<`の後が
/// 空白なら、タグではない
/// （PR #781のレビュー）
pub(super) fn slug_without_tags(slug: &str) -> String {
    let mut kept = String::new();
    let mut rest = slug;
    while let Some(i) = rest.find('<') {
        kept.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if after.starts_with(|c: char| c.is_ascii_whitespace()) {
            kept.push('<');
            rest = after;
            continue;
        }
        // `<?`（PHPの処理命令）は、`?>`まで消す（PR #781のレビュー）。
        // `strip_tags`と同じく、`"`の中と、括弧が閉じていない間は終えない
        // `<?xml`は、PHPでは普通のタグに戻る（PR #781のレビュー）
        let xml = after
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("?xml"));
        if let Some(instruction) = after.strip_prefix('?').filter(|_| !xml) {
            match processing_instruction_end(instruction) {
                Some(end) => {
                    rest = &instruction[end..];
                    continue;
                }
                None => return kept,
            }
        }
        if let Some(comment) = after.strip_prefix("!--") {
            match comment.find("-->") {
                Some(end) => {
                    rest = &comment[end + 3..];
                    continue;
                }
                None => return kept,
            }
        }
        let mut depth = 0usize;
        let mut quote: Option<char> = None;
        let mut previous = '<';
        let mut closed_at = None;
        for (j, c) in after.char_indices() {
            match quote {
                Some(q) => {
                    if c == q && previous != '\\' {
                        quote = None;
                    }
                }
                None => match c {
                    '"' | '\'' if previous != '\\' => quote = Some(c),
                    '<' => depth += 1,
                    '>' if depth > 0 => depth -= 1,
                    '>' => {
                        closed_at = Some(j);
                        break;
                    }
                    _ => {}
                },
            }
            previous = c;
        }
        match closed_at {
            Some(j) => rest = &after[j + 1..],
            // 閉じないタグは、残りを全部消す（`strip_tags`と同じ）
            None => return kept,
        }
    }
    kept.push_str(rest);
    kept
}

/// WordPressがスラッグを作るときに取り除く、エンティティ（`&…;`。
/// `sanitize_title_with_dashes`の`&.+?;`）を除いた文字列（#750）。`&amp;`等
/// だけのスラッグも、WordPressでは空になるため。WordPressは、符号化して
/// 200文字に切り詰めた後に取り除く（#781）
pub(super) fn slug_without_entities(slug: &str) -> String {
    let mut rest = slug;
    let mut kept = String::new();
    while let Some(i) = rest.find('&') {
        kept.push_str(&rest[..i]);
        // `;`が無ければ、残りはそのまま（WordPressも取り除かない）。後ろの
        // `&`ごとに残り全体を探し直すと、長い入力で時間が2乗で増えるため、
        // ここで終える
        let Some(end) = rest[i + 1..].find(';') else {
            rest = &rest[i..];
            break;
        };
        if end == 0 {
            kept.push('&');
            rest = &rest[i + 1..];
        } else {
            rest = &rest[i + 1 + end + 1..];
        }
    }
    kept.push_str(rest);
    kept
}

/// WordPressがスラッグを符号化するとき（`utf8_uri_encode`）の長さの上限（#781）
pub(super) const SLUG_ENCODED_MAX_LENGTH: usize = 200;

/// WordPressがスラッグを保存するとき（`sanitize_title_with_dashes`の`save`）に、
/// ハイフンにする文字（NBSP・ダッシュ）のUTF-8（#779）
/// `%e2%80%91`（ノーブレークハイフン）は、WordPress 6.9から（PR #781のレビュー。
/// それより前のWordPressでも、これだけのスラッグを断るだけ）
pub(super) const SLUG_DASH_OCTETS: &[&str] = &["%c2%a0", "%e2%80%91", "%e2%80%93", "%e2%80%94"];

/// 同じく、取り除く文字（ソフトハイフン・¡¿・山括弧・曲がった引用符・
/// •・©・®・°・…・™・アクセント・幅の無い制御文字等）のUTF-8（#779）
pub(super) const SLUG_STRIPPED_OCTETS: &[&str] = &[
    "%c2%ad",
    "%c2%a1",
    "%c2%bf",
    "%c2%ab",
    "%c2%bb",
    "%e2%80%b9",
    "%e2%80%ba",
    "%e2%80%98",
    "%e2%80%99",
    "%e2%80%9c",
    "%e2%80%9d",
    "%e2%80%9a",
    "%e2%80%9b",
    "%e2%80%9e",
    "%e2%80%9f",
    "%e2%80%a2",
    "%c2%a9",
    "%c2%ae",
    "%c2%b0",
    "%e2%80%a6",
    "%e2%84%a2",
    "%c2%b4",
    "%cb%8a",
    "%cc%81",
    "%cd%81",
    "%cc%80",
    "%cc%84",
    "%cc%8c",
    "%e2%80%8b",
    "%e2%80%8c",
    "%e2%80%8d",
    "%e2%80%8e",
    "%e2%80%8f",
    "%e2%80%aa",
    "%e2%80%ab",
    "%e2%80%ac",
    "%e2%80%ad",
    "%e2%80%ae",
    "%ef%bb%bf",
    "%ef%bf%bc",
];

/// 同じく、ハイフンにする幅のある空白（En quad〜Hair space・行区切り等）の
/// UTF-8（#779）
pub(super) const SLUG_SPACE_OCTETS: &[&str] = &[
    "%e2%80%80",
    "%e2%80%81",
    "%e2%80%82",
    "%e2%80%83",
    "%e2%80%84",
    "%e2%80%85",
    "%e2%80%86",
    "%e2%80%87",
    "%e2%80%88",
    "%e2%80%89",
    "%e2%80%8a",
    "%e2%80%a8",
    "%e2%80%a9",
    "%e2%80%af",
];

/// WordPressが保存するとき（`sanitize_title`の`remove_accents`）に、ASCIIの
/// 文字にする文字なら、その文字（#781）。Latin-1・ラテン文字拡張Aの文字
/// （×・÷を除く）、`ª`・`º`、ラテン文字拡張Bの一部（`Ơ`・`Ư`・`Ǎ`〜`ǜ`・
/// `Ș`〜`ț`）、ベトナム語の文字、`€`（`E`になる）。小文字で返す（WordPressも
/// 後で小文字にする）。`%`の後で16進の数字になりうるので、文字そのものを
/// 返す（PR #781のレビュー）。ここに無い文字は`None`で、符号化した長さで
/// 数える（長いスラッグで、残る文字を見落として断ることはあっても、誤って
/// 通さない）。言語ごとの変換（ドイツ語の`ä`→`ae`等）は扱わない
pub(super) fn remove_accents_ascii(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{c6}' | '\u{e6}' => "ae",
        '\u{de}' | '\u{fe}' => "th",
        '\u{132}' | '\u{133}' => "ij",
        '\u{152}' | '\u{153}' => "oe",
        '\u{aa}'
        | '\u{c0}'..='\u{c5}'
        | '\u{e0}'..='\u{e5}'
        | '\u{100}'..='\u{105}'
        | '\u{1cd}'
        | '\u{1ce}'
        | '\u{1ea0}'..='\u{1eb7}' => "a",
        '\u{c7}' | '\u{e7}' | '\u{106}'..='\u{10d}' => "c",
        '\u{d0}' | '\u{f0}' | '\u{10e}'..='\u{111}' => "d",
        '\u{c8}'..='\u{cb}'
        | '\u{e8}'..='\u{eb}'
        | '\u{112}'..='\u{11b}'
        | '\u{18f}'
        | '\u{1dd}'
        | '\u{1eb8}'..='\u{1ec7}'
        | '\u{20ac}' => "e",
        '\u{11c}'..='\u{123}' => "g",
        '\u{124}'..='\u{127}' => "h",
        '\u{cc}'..='\u{cf}'
        | '\u{ec}'..='\u{ef}'
        | '\u{128}'..='\u{131}'
        | '\u{1cf}'
        | '\u{1d0}'
        | '\u{1ec8}'..='\u{1ecb}' => "i",
        '\u{134}' | '\u{135}' => "j",
        '\u{136}'..='\u{138}' => "k",
        '\u{139}'..='\u{142}' => "l",
        '\u{d1}' | '\u{f1}' | '\u{143}'..='\u{14b}' => "n",
        '\u{ba}'
        | '\u{d2}'..='\u{d6}'
        | '\u{d8}'
        | '\u{f2}'..='\u{f6}'
        | '\u{f8}'
        | '\u{14c}'..='\u{151}'
        | '\u{1a0}'
        | '\u{1a1}'
        | '\u{1d1}'
        | '\u{1d2}'
        | '\u{1ecc}'..='\u{1ee3}' => "o",
        '\u{154}'..='\u{159}' => "r",
        '\u{df}' | '\u{15a}'..='\u{161}' | '\u{17f}' | '\u{218}' | '\u{219}' => "s",
        '\u{162}'..='\u{167}' | '\u{21a}' | '\u{21b}' => "t",
        '\u{d9}'..='\u{dc}'
        | '\u{f9}'..='\u{fc}'
        | '\u{168}'..='\u{173}'
        | '\u{1af}'
        | '\u{1b0}'
        | '\u{1d3}'..='\u{1dc}'
        | '\u{1ee4}'..='\u{1ef1}' => "u",
        '\u{174}' | '\u{175}' => "w",
        '\u{dd}' | '\u{fd}' | '\u{ff}' | '\u{176}'..='\u{178}' | '\u{1ef2}'..='\u{1ef9}' => "y",
        '\u{179}'..='\u{17e}' => "z",
        _ => return None,
    })
}

/// WordPressが保存するとき、スラッグに何か残るか（#779）。WordPressは、
/// RESTの引数としてスラッグを1回整え（`sanitize_title`）、保存するときに
/// もう1回整える。1回目で取り除かれた記号の後に`%xx`ができる（`%c2!%a0`は
/// `%c2%a0`になり、2回目で空になる）ので、2回なぞる（PR #781のレビュー）
pub(super) fn slug_survives_sanitizing(slug: &str) -> bool {
    sanitized_slug(&sanitized_slug(slug))
        .chars()
        .any(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// WordPressがスラッグを1回整えた結果（`sanitize_title`の`save`）。
/// `sanitize_title_with_dashes`（`save`）と同じく、ASCIIでない文字を
/// `%xx`にし、パーセントエンコード（`%xx`）はそのまま残して、決まった
/// 記号を取り除く・ハイフンにする。`%c3%97`（×）は`x`になる。残るのは
/// 英数字・`_`・`%xx`だけ（ほかのASCIIの記号・空白・ハイフンは消える）。
/// その前の`remove_accents`が消す`£`は先に取り除き、`utf8_uri_encode`と
/// 同じく、符号化した後の200文字（ASCIIは1文字、ほかはUTF-8のバイト数×3）
/// に収まる文字までを見る。`remove_accents`がASCIIの文字にする文字（`é`等）
/// は、その文字数で数える。エンティティは、切り詰めた後に取り除く（#781）。
/// 最後に、`%`・英数字・空白・`_`・`-`のほかを取り除く（空白をハイフンに
/// する等の、残るかに関わらない処理はしない）
pub(super) fn sanitized_slug(slug: &str) -> String {
    let stripped = slug_without_tags(&slug.replace('£', ""));
    // `remove_accents`は、`%xx`を探す前・小文字にする前に、アクセントの
    // ある文字をASCIIの文字にする（`İ`は`i`＋結合文字ではなく`i`。
    // `%c2%À0`は`%c2%a0`になる。PR #781のレビュー）
    let mut converted = String::new();
    for c in stripped.chars() {
        match remove_accents_ascii(c) {
            Some(ascii) => converted.push_str(ascii),
            None => converted.push(c),
        }
    }
    // WordPressが符号化する前の文字。`%xx`は、ASCIIの3文字として数える
    let mut lowered = String::new();
    let mut chars = converted.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let octet: String = chars.clone().take(2).collect();
            if octet.len() == 2 && octet.chars().all(|h| h.is_ascii_hexdigit()) {
                lowered.push('%');
                lowered.push_str(&octet);
                chars.nth(1);
            }
            // オクテットでない`%`は、WordPressが取り除く
        } else {
            lowered.extend(c.to_lowercase());
        }
    }
    let mut encoded = String::new();
    let mut length = 0;
    for c in lowered.chars() {
        if c.is_ascii() {
            if length >= SLUG_ENCODED_MAX_LENGTH {
                break;
            }
            encoded.push(c.to_ascii_lowercase());
            length += 1;
        } else {
            let mut buf = [0u8; 4];
            let bytes = c.encode_utf8(&mut buf).as_bytes();
            if length + bytes.len() * 3 > SLUG_ENCODED_MAX_LENGTH {
                break;
            }
            for byte in bytes {
                encoded.push_str(&format!("%{byte:02x}"));
            }
            length += bytes.len() * 3;
        }
    }
    for octets in SLUG_DASH_OCTETS {
        encoded = encoded.replace(octets, "-");
    }
    for octets in SLUG_STRIPPED_OCTETS {
        encoded = encoded.replace(octets, "");
    }
    for octets in SLUG_SPACE_OCTETS {
        encoded = encoded.replace(octets, "-");
    }
    // 切り詰めで`%xx`の途中が切れた`%`は残るが、2回目で消える（PR #781の
    // レビュー）
    slug_without_entities(&encoded)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '%' | ' ' | '_' | '-'))
        .collect()
}

/// ツール引数の`slug`を取り出す。省略時は`None`（WordPressに送らない）。
/// 空文字列はWordPressにとって「自動生成に戻す」意味になり、意図せず
/// 既存のスラッグを消しうるため受け付けない。WordPressが保存のときに
/// 記号を取り除いて空にするスラッグ（`!!!`・`%c2%a0`等）も、同じく
/// 受け付けない（#750、#774）。HTMLのタグ・エンティティ（`&amp;`等）も、
/// 取り除いた後で確かめる。WordPressが残す値（日本語・`%c3%97`・`→`等の
/// 記号）は通す（#779）
pub(super) fn optional_slug_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<Option<String>, McpError> {
    match args.get("slug") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(slug)) => {
            let slug = slug.trim();
            if slug.is_empty() {
                Err(McpError::InvalidParams(
                    "slug must not be empty. Omit it to let WordPress generate one".to_string(),
                ))
            } else if !slug_survives_sanitizing(slug) {
                Err(McpError::InvalidParams(
                    "slug must contain at least one letter or digit (or another character WordPress keeps): WordPress removes spaces, dashes, quotes and similar symbols, which would leave it empty. Omit it to let WordPress generate one".to_string(),
                ))
            } else {
                Ok(Some(slug.to_string()))
            }
        }
        Some(_) => Err(McpError::InvalidParams("slug must be a string".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 閉じる文字の無い`&`・`<`が多い長いスラッグも、すぐに確かめ終わる
    /// （残りを何度も探し直さない。#750）
    #[test]
    fn test_slug_without_markup_long_input() {
        let started = std::time::Instant::now();
        // 閉じないタグは残りを全部消す。`;`の無い`&`は残す
        assert_eq!(slug_without_tags(&"&<".repeat(500_000)), "&");
        assert_eq!(
            slug_without_entities(&"&<".repeat(500_000)),
            "&<".repeat(500_000)
        );
        assert_eq!(
            slug_without_tags(&"< ".repeat(500_000)),
            "< ".repeat(500_000)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            slug_without_entities(&slug_without_tags("a&amp;b<i>c</i>&x")),
            "abc&x"
        );
    }

    /// PHPの`strip_tags`と同じく、タグを取り除く（PR #781のレビュー）
    #[test]
    fn test_slug_without_tags_like_strip_tags() {
        assert_eq!(slug_without_tags("<a title='>→'>x"), "x");
        assert_eq!(slug_without_tags(r#"<a title=">→">x"#), "x");
        assert_eq!(slug_without_tags("<b>→</b>"), "→");
        assert_eq!(slug_without_tags("a<b"), "a");
        assert_eq!(slug_without_tags("a < b"), "a < b");
        assert_eq!(slug_without_tags("<a<b>>x"), "x");
        assert_eq!(slug_without_tags("<!-- > → -->x"), "x");
        assert_eq!(slug_without_tags("<!-- → "), "");
    }

    #[test]
    fn test_optional_slug_arg() {
        use serde_json::json;
        let mut args = HashMap::new();
        assert_eq!(optional_slug_arg(&args).unwrap(), None);

        args.insert("slug".to_string(), json!(null));
        assert_eq!(optional_slug_arg(&args).unwrap(), None);

        args.insert("slug".to_string(), json!("  my-first-post "));
        assert_eq!(
            optional_slug_arg(&args).unwrap().as_deref(),
            Some("my-first-post")
        );

        // 空文字列はWordPressでは「自動生成に戻す」意味になるため拒否する
        args.insert("slug".to_string(), json!("   "));
        assert!(matches!(
            optional_slug_arg(&args),
            Err(McpError::InvalidParams(_))
        ));

        args.insert("slug".to_string(), json!(123));
        assert!(matches!(
            optional_slug_arg(&args),
            Err(McpError::InvalidParams(_))
        ));

        // WordPressが保存のときに空にするスラッグは拒否する（#750）
        for slug in [
            "!!!",
            "-",
            " -- ",
            "&amp;",
            "&#38;",
            "<b></b>",
            "<em>-</em>&nbsp;",
            // パーセントエンコードの記号だけ（NBSP・ダッシュ）も断る（#774）
            "%c2%a0",
            "%E2%80%94",
            "%e2%80%94",
            "-%c2%ad-",
            // 生の記号でも、WordPressが取り除くものだけなら断る（#779）
            "\u{a0}—“”…",
            "%e2%80%8b%e2%80%83",
            // `remove_accents`が`£`を消す。符号化した後の200文字を超える
            // 文字（…22個の後の→）は残らない（#781）
            "£",
            "£—£",
        ] {
            args.insert("slug".to_string(), json!(slug));
            assert!(
                matches!(
                    optional_slug_arg(&args),
                    Err(McpError::InvalidParams(ref msg)) if msg.contains("letter or digit")
                ),
                "slug: {slug}"
            );
        }

        // 日本語・パーセントエンコードのスラッグは通す
        for slug in [
            "テスト",
            "%e3%83%86%e3%82%b9%e3%83%88",
            "2024",
            "a-",
            "a&amp;b",
            "<b>post</b>",
            "a&b",
            "%e6%97%a5%e6%9c%ac",
            "hello-%c2%a0world",
            // WordPressが残す値は通す（#779）。×は`x`になり、→等の記号は
            // `%xx`のまま残る
            "%c3%97",
            "×",
            "%e2%86%92",
            "→",
            // `%c2%a3`はASCIIのまま残る。`£`のほかに文字があれば残る（#781）
            "%c2%a3",
            "£abc",
            "・。",
            "_",
            "%c2%a0%e2%86%92",
            "%41",
        ] {
            args.insert("slug".to_string(), json!(slug));
            assert_eq!(optional_slug_arg(&args).unwrap().as_deref(), Some(slug));
        }

        // WordPressは、符号化した後の200文字を超える文字を捨ててから記号を
        // 取り除く（#781）。…（9文字）22個で198文字になり、続く→は入らない
        assert!(!slug_survives_sanitizing(&format!("{}→", "…".repeat(22))));
        assert!(slug_survives_sanitizing(&format!("{}→", "…".repeat(21))));
        assert!(!slug_survives_sanitizing(&format!("{}a", "-".repeat(200))));
        assert!(slug_survives_sanitizing(&format!("{}a", "-".repeat(199))));
        // エンティティは200文字に切り詰めた後に取り除く。`remove_accents`が
        // `e`にする`é`は、198文字の後でも収まる（#781）
        assert!(!slug_survives_sanitizing(&format!(
            "{}→",
            "&amp;".repeat(40)
        )));
        assert!(slug_survives_sanitizing("&amp;→"));
        assert!(slug_survives_sanitizing(&format!("{}é", "…".repeat(22))));
        assert!(slug_survives_sanitizing("é"));
        // エンティティの中の`é`も、エンティティごと消える（PR #781のレビュー）
        assert!(!slug_survives_sanitizing("&é;"));
        assert!(!slug_survives_sanitizing("&æ;"));
        // `%xx`を探す前に`À`が`a`になり、`%c2%a0`（NBSP）としてハイフンに
        // なる（PR #781のレビュー）
        assert!(!slug_survives_sanitizing("%c2%À0"));
        assert!(!slug_survives_sanitizing("%e2%80%à6"));
        assert!(slug_survives_sanitizing("À"));
        assert!(slug_survives_sanitizing("%c2%a0abc"));
        // 引用符の中の`>`ではタグを閉じない。閉じないタグは全部消える。
        // ノーブレークハイフンは、WordPress 6.9からハイフンになる
        // （PR #781のレビュー）
        assert!(!slug_survives_sanitizing("<a title='>→'>"));
        assert!(!slug_survives_sanitizing("<b→"));
        assert!(slug_survives_sanitizing("<b>→</b>"));
        // `<?`は`?>`まで消える。`ǝ`は`e`になる。切り詰めで残った`%`だけでは
        // 残らない（PR #781のレビュー）
        assert!(!slug_survives_sanitizing("<?x>→"));
        assert!(slug_survives_sanitizing("<?x?>→"));
        assert!(slug_survives_sanitizing("<?>→"));
        // `"`の中・閉じていない括弧の間の`?>`では終わらない（PR #781のレビュー）
        assert!(!slug_survives_sanitizing("<?\"?>→"));
        assert!(!slug_survives_sanitizing("<?(?>→"));
        assert!(slug_survives_sanitizing("<?\"x\"?>→"));
        // PHPは最後の引用符だけを覚える。`'"'`の後は`'`の中なので、`(`を
        // 数えない（PR #781のレビュー）
        assert!(slug_survives_sanitizing("<?'\"'(?>a"));
        // `<?xml`は普通のタグ。1回目で取り除いた記号の後にできた`%xx`は、
        // 2回目で消える（PR #781のレビュー）
        assert!(slug_survives_sanitizing("-<?xml>a"));
        assert!(slug_survives_sanitizing("-<?XML version='1.0'>a"));
        assert!(!slug_survives_sanitizing("%c2!%a0"));
        assert!(!slug_survives_sanitizing("%e2%80!%94"));
        assert!(slug_survives_sanitizing(&format!("{}ǝ", "-".repeat(198))));
        assert!(!slug_survives_sanitizing(&format!(
            "{}%21",
            "-".repeat(199)
        )));
        assert!(slug_survives_sanitizing("%41"));
        assert!(!slug_survives_sanitizing("\u{2011}"));
        assert!(!slug_survives_sanitizing("%e2%80%91"));
        assert!(slug_survives_sanitizing("a\u{2011}b"));
        // `İ`は、小文字にする前に`I`の1文字になる（`i`＋結合文字の9文字では
        // ない）。`&I;`は消え、200文字の中の`a`が残る（PR #781のレビュー）
        assert!(slug_survives_sanitizing(&format!(
            "&İ;{}a",
            "-".repeat(193)
        )));
        // `æ`は`ae`の2文字。198文字の後では、`a`だけが入る
        assert!(slug_survives_sanitizing(&format!("{}æ", "…".repeat(22))));
        assert!(!slug_survives_sanitizing(&format!(
            "--{}é",
            "%e2%80%94".repeat(22)
        )));
        // `%xx`はASCIIの3文字として数える（2文字＋9文字×22個で200文字）
        assert!(!slug_survives_sanitizing(&format!(
            "--{}a",
            "%e2%80%94".repeat(22)
        )));
        assert!(slug_survives_sanitizing(&format!(
            "-{}a",
            "%e2%80%94".repeat(22)
        )));
    }
}
