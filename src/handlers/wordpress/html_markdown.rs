//! 記事の本文（HTML）をMarkdownにする（#814）
//!
//! `get_post_markdown`で、記事をほかのCMSへ移す・手元に残すために使う。
//! HTMLの字句解析は`html5ever`（`ammonia`が使うもの）に任せ、木は作らずに、
//! 字句を順に読んでMarkdownを書く。ブロックの区切りのコメント
//! （`<!-- wp:... -->`）・スクリプト・スタイルは書き出さない。Markdownに
//! 無いもの（表の結合したセル等）は、文字だけを残す

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer,
};
use std::cell::RefCell;

/// 本文のHTMLを、Markdownにする
pub(super) fn html_to_markdown(html: &str) -> String {
    let sink = MarkdownSink(RefCell::new(Writer {
        at_line_start: true,
        ..Writer::default()
    }));
    let input = BufferQueue::default();
    input.push_back(StrTendril::from(html));
    let tokenizer = Tokenizer::new(sink, Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut writer = tokenizer.sink.0.into_inner();
    // 閉じていない`<pre>`・`<code>`の中身を、閉じたときと同じに書く。
    // 書かないと、それより後の本文が消える（PR #896のレビュー）
    writer.skip = 0;
    while writer.pre > 0 {
        writer.end("pre");
    }
    if writer.code.is_some() {
        writer.end("code");
    }
    writer.finish()
}

struct MarkdownSink(RefCell<Writer>);

impl TokenSink for MarkdownSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut writer = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                let name = tag.name.to_string();
                match tag.kind {
                    TagKind::StartTag => {
                        writer.start(&name, &tag);
                        // 字句解析だけでは、中身を文字として読む要素を知らない
                        match name.as_str() {
                            "script" if !tag.self_closing => {
                                return TokenSinkResult::RawData(RawKind::ScriptData)
                            }
                            "style" | "xmp" | "iframe" | "noembed" | "noframes"
                                if !tag.self_closing =>
                            {
                                return TokenSinkResult::RawData(RawKind::Rawtext)
                            }
                            "textarea" | "title" if !tag.self_closing => {
                                return TokenSinkResult::RawData(RawKind::Rcdata)
                            }
                            _ => {}
                        }
                    }
                    TagKind::EndTag => writer.end(&name),
                }
            }
            Token::CharacterTokens(text) => writer.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// 行頭に付けるもの（引用の`> `・リストの印と字下げ）
struct Prefix {
    /// 最初の行に付けるもの
    first: String,
    /// 続きの行に付けるもの
    rest: String,
    /// 最初の行を書いたか
    used: bool,
}

/// 開いているリスト
struct List {
    ordered: bool,
    next: u64,
    /// 開いている項目の、行頭のもの（`prefixes`）の位置。HTMLでは`</li>`を
    /// 省けるので、次の`<li>`・リストの終わりで閉じる（PR #896のレビュー）
    item: Option<usize>,
}

/// 順序付きリストの番号の上限（CommonMarkは9桁まで）
const MAX_LIST_NUMBER: u64 = 999_999_999;

/// 開いている表
#[derive(Default)]
struct Table {
    /// 書き終えた行の数
    rows: usize,
    /// 今の行のセルの数
    cells: usize,
}

#[derive(Default)]
struct Writer {
    out: String,
    /// 次に文字を書く前に入れる改行の数（2なら空行）
    pending_newlines: usize,
    /// 行の初めか（字下げ・印を書く前）
    at_line_start: bool,
    /// 直前に空白を書いたか（空白をまとめる）
    last_space: bool,
    prefixes: Vec<Prefix>,
    lists: Vec<List>,
    /// `<pre>`の深さ
    pre: usize,
    /// `<pre>`の中身。閉じたときに、中身に合う長さの囲みで書く
    pre_text: String,
    /// 直前が`<pre>`の開始タグか（その直後の改行だけは、中身に入らない）
    pre_opened: bool,
    /// コードの行の、`out`での始まりの位置（`finish`で空白・空行を変えない）
    verbatim: std::collections::HashSet<usize>,
    /// `<code>`（`<pre>`の外）の中身。閉じたときに、中身に合う数の`` ` ``で囲む
    code: Option<String>,
    /// リンクの先。閉じたときに`](...)`を書く
    links: Vec<Option<String>>,
    /// 中身を書かない要素（`script`等）の深さ
    skip: usize,
    tables: Vec<Table>,
    /// 見出しの中（改行を空白にする）
    heading: bool,
}

/// 中身を書かない要素
const SKIPPED: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "math", "head", "title", "textarea",
    "select", "button", "form", "object",
];

/// 前後で段落を分ける要素
const BLOCKS: &[&str] = &[
    "p",
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "aside",
    "nav",
    "figure",
    "figcaption",
    "address",
    "details",
    "summary",
    "dl",
    "dt",
    "dd",
    "center",
    "body",
    "html",
];

/// 文中のコードの中身。続く空白はそのまま残し、改行（と、その前後の空白）
/// だけを1つの空白にする（Markdownの文中のコードは、改行を持てない、#910）
fn code_span_text(code: &str) -> String {
    if !code.contains(['\n', '\r']) {
        return code.to_string();
    }
    code.split(['\n', '\r'])
        .map(|line| line.trim_matches([' ', '\t']))
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl Writer {
    fn start(&mut self, name: &str, tag: &Tag) {
        if self.skip > 0 {
            if SKIPPED.contains(&name) && !tag.self_closing {
                self.skip += 1;
            }
            return;
        }
        if SKIPPED.contains(&name) {
            if !tag.self_closing {
                self.skip += 1;
            }
            return;
        }
        // コードの中の書式は書かない（Markdownのコードの中では、印にならない）
        if self.pre > 0 {
            self.pre_opened = false;
            match name {
                "pre" => self.pre += 1,
                "br" => self.pre_text.push('\n'),
                _ => {}
            }
            return;
        }
        let attr = |key: &str| {
            tag.attrs
                .iter()
                .find(|a| a.name.local.as_ref() == key)
                .map(|a| a.value.to_string())
        };
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if self.tables.is_empty() => {
                self.block();
                let level = name[1..].parse::<usize>().unwrap_or(1);
                self.raw(&format!("{} ", "#".repeat(level)));
                self.heading = true;
            }
            "br" => {
                if !self.tables.is_empty() || self.heading {
                    self.space();
                } else {
                    // 行末の`\`は、改行（CommonMarkのhard line break）
                    self.raw("\\");
                    self.newline(1);
                }
            }
            "hr" if self.tables.is_empty() => {
                self.block();
                self.raw("---");
                self.block();
            }
            "pre" if self.tables.is_empty() => {
                self.pre = 1;
                self.pre_text.clear();
                self.pre_opened = true;
            }
            "blockquote" if self.tables.is_empty() => {
                self.block();
                self.prefixes.push(Prefix {
                    first: "> ".to_string(),
                    rest: "> ".to_string(),
                    used: false,
                });
            }
            "ul" | "ol" if self.tables.is_empty() => {
                if self.lists.is_empty() {
                    self.block();
                } else {
                    self.newline(1);
                }
                let start = attr("start")
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(1)
                    .min(MAX_LIST_NUMBER);
                self.lists.push(List {
                    ordered: name == "ol",
                    next: start,
                    item: None,
                });
            }
            "li" if self.tables.is_empty() => {
                self.close_item();
                self.newline(1);
                let depth = self.prefixes.len();
                let marker = match self.lists.last_mut() {
                    Some(list) => {
                        list.item = Some(depth);
                        if list.ordered {
                            // 9桁を超える番号は、リストの項目にならない。2つ目
                            // からの番号は表示に使われないので、上限で止める
                            let marker = format!("{}. ", list.next);
                            list.next = (list.next + 1).min(MAX_LIST_NUMBER);
                            marker
                        } else {
                            "- ".to_string()
                        }
                    }
                    None => "- ".to_string(),
                };
                let rest = " ".repeat(marker.len());
                self.prefixes.push(Prefix {
                    first: marker,
                    rest,
                    used: false,
                });
            }
            "table" => {
                self.block();
                self.tables.push(Table::default());
            }
            "tr" => {
                if let Some(table) = self.tables.last_mut() {
                    table.cells = 0;
                }
                self.newline(1);
            }
            "th" | "td" => {
                if let Some(table) = self.tables.last_mut() {
                    table.cells += 1;
                }
                self.raw("| ");
                self.last_space = true;
            }
            "strong" | "b" => self.inline("**"),
            "em" | "i" => self.inline("*"),
            "del" | "s" | "strike" => self.inline("~~"),
            "code" if self.pre == 0 => {
                self.code = Some(String::new());
            }
            "a" => {
                let href = attr("href").filter(|h| !h.trim().is_empty());
                if href.is_some() {
                    self.inline("[");
                }
                self.links.push(href);
            }
            "img" => {
                if let Some(src) = attr("src").filter(|s| !s.trim().is_empty()) {
                    let alt = escape_text(&attr("alt").unwrap_or_default());
                    self.inline(&format!("![{}]({})", alt, link_target(&src)));
                }
            }
            // 埋め込み（YouTube等）・動画・音声は、URLのリンクにする
            "iframe" | "video" | "audio" | "source" | "embed" => {
                if let Some(src) = attr("src").filter(|s| !s.trim().is_empty()) {
                    let text = if name == "source" { "media" } else { name };
                    self.inline(&format!("[{}]({})", text, link_target(&src)));
                }
            }
            _ if BLOCKS.contains(&name) && self.tables.is_empty() => self.block(),
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        if self.skip > 0 {
            if SKIPPED.contains(&name) {
                self.skip -= 1;
            }
            return;
        }
        if self.pre > 0 && name != "pre" {
            return;
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if self.tables.is_empty() => {
                self.heading = false;
                self.block();
            }
            "pre" if self.pre > 0 => {
                self.pre -= 1;
                if self.pre == 0 {
                    let text = std::mem::take(&mut self.pre_text);
                    self.write_code_block(&text);
                }
            }
            "blockquote" if self.tables.is_empty() => {
                self.prefixes.pop();
                self.block();
            }
            "ul" | "ol" if self.tables.is_empty() => {
                self.close_item();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.block();
                }
            }
            "li" if self.tables.is_empty() => self.close_item(),
            "table" => {
                self.tables.pop();
                self.block();
            }
            "th" | "td" => {
                if !self.last_space {
                    self.raw(" ");
                }
                self.last_space = true;
            }
            "tr" => {
                let Some(table) = self.tables.last_mut() else {
                    return;
                };
                if table.cells == 0 {
                    return;
                }
                let cells = table.cells;
                table.rows += 1;
                let first = table.rows == 1;
                self.raw("|");
                // Markdownの表は、1行目が見出し
                if first {
                    self.newline(1);
                    self.raw(&format!("|{}", " --- |".repeat(cells)));
                }
            }
            "strong" | "b" => self.inline("**"),
            "em" | "i" => self.inline("*"),
            "del" | "s" | "strike" => self.inline("~~"),
            "code" if self.pre == 0 => {
                if let Some(code) = self.code.take() {
                    let code = code_span_text(&code);
                    if !code.is_empty() {
                        let fence = "`".repeat(longest_run(&code, '`') + 1);
                        // 両端が空白のときも足す（Markdownは、両端の空白を
                        // 1つずつ除く。空白だけのコードは除かない）
                        let spaced = code.starts_with(' ')
                            && code.ends_with(' ')
                            && !code.trim_matches(' ').is_empty();
                        let pad = if spaced || code.starts_with('`') || code.ends_with('`') {
                            " "
                        } else {
                            ""
                        };
                        self.inline(&format!("{fence}{pad}{code}{pad}{fence}"));
                    }
                }
            }
            "a" => {
                if let Some(Some(href)) = self.links.pop() {
                    self.inline(&format!("]({})", link_target(&href)));
                }
            }
            _ if BLOCKS.contains(&name) && self.tables.is_empty() => self.block(),
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.skip > 0 {
            return;
        }
        if let Some(code) = self.code.as_mut() {
            code.push_str(text);
            return;
        }
        if self.pre > 0 {
            // `<pre>`の直後の改行は、HTMLでも中身に入らない。`<pre><code>`の
            // 後の改行は、コードの1行目の空行（#910）
            let text = if std::mem::take(&mut self.pre_opened) {
                text.strip_prefix("\r\n")
                    .or_else(|| text.strip_prefix('\n'))
                    .unwrap_or(text)
            } else {
                text
            };
            self.pre_text.push_str(text);
            return;
        }
        for word in text.split_inclusive(char::is_whitespace) {
            let trimmed = word.trim_end_matches(char::is_whitespace);
            // URLは戻さない（`_`等を`\`で戻すと、自動のリンクが壊れる）
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                self.raw(trimmed);
                self.last_space = false;
            } else if !trimmed.is_empty() {
                let escaped = if self.at_line_start || self.pending_newlines > 0 {
                    escape_line_start(&escape_text(trimmed))
                } else {
                    escape_text(trimmed)
                };
                self.raw(&escaped);
                self.last_space = false;
            }
            if trimmed.len() < word.len() {
                self.space();
            }
        }
    }

    /// 開いているリストの項目を閉じる
    fn close_item(&mut self) {
        if let Some(depth) = self.lists.last_mut().and_then(|list| list.item.take()) {
            self.prefixes.truncate(depth);
        }
    }

    /// コードのブロックを書く。中身に3つ以上の`` ` ``が続くなら、それより
    /// 長い囲みにする（PR #896のレビュー）
    fn write_code_block(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let text = text.strip_suffix('\n').unwrap_or(&text);
        let fence = "`".repeat(longest_run(text, '`').max(2) + 1);
        self.block();
        self.raw(&fence);
        // 囲みの行で、行頭のものはすべて書いた。続きの行には`rest`を付ける
        let prefix: String = self.prefixes.iter().map(|p| p.rest.as_str()).collect();
        let lines: Vec<&str> = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').collect()
        };
        for line in lines {
            self.out.push('\n');
            self.verbatim.insert(self.out.len());
            if line.is_empty() {
                self.out.push_str(prefix.trim_end());
            } else {
                self.out.push_str(&prefix);
                self.out.push_str(line);
            }
        }
        self.out.push('\n');
        self.out.push_str(&prefix);
        self.out.push_str(&fence);
        self.at_line_start = false;
        self.last_space = false;
        self.block();
    }

    /// 空白を1つ書く（続く空白・行頭の空白は書かない）
    fn space(&mut self) {
        if !self.last_space
            && !self.at_line_start
            && self.pending_newlines == 0
            && !self.out.is_empty()
        {
            self.out.push(' ');
            self.last_space = true;
        }
    }

    /// 書式の印（`**`等）を、空白をまとめずに書く
    fn inline(&mut self, text: &str) {
        self.raw(text);
        self.last_space = false;
    }

    /// 次に書く前に、空行を入れる
    fn block(&mut self) {
        if !self.out.is_empty() {
            self.pending_newlines = 2;
        }
    }

    /// 次に書く前に、`count`個の改行を入れる
    fn newline(&mut self, count: usize) {
        if !self.out.is_empty() {
            self.pending_newlines = self.pending_newlines.max(count);
        }
    }

    /// 文字をそのまま書く。待っている改行と、行頭のものを先に書く
    fn raw(&mut self, text: &str) {
        if self.pending_newlines > 0 {
            while self.out.ends_with(' ') {
                self.out.pop();
            }
            for index in 0..self.pending_newlines {
                self.out.push('\n');
                // 引用の中の空行にも`>`を付ける（最後の改行の後は、次の行で書く）
                if index + 1 < self.pending_newlines {
                    let blank: String = self
                        .prefixes
                        .iter()
                        .filter(|p| p.used)
                        .map(|p| p.rest.as_str())
                        .collect();
                    self.out.push_str(blank.trim_end());
                }
            }
            self.pending_newlines = 0;
            self.at_line_start = true;
        }
        let mut lines = text.split('\n').peekable();
        while let Some(line) = lines.next() {
            if self.at_line_start && !line.is_empty() {
                let prefix: String = self
                    .prefixes
                    .iter_mut()
                    .map(|p| {
                        if p.used {
                            p.rest.clone()
                        } else {
                            p.used = true;
                            p.first.clone()
                        }
                    })
                    .collect();
                self.out.push_str(&prefix);
                self.at_line_start = false;
            }
            self.out.push_str(line);
            if lines.peek().is_some() {
                self.out.push('\n');
                self.at_line_start = true;
            }
        }
        if !text.is_empty() {
            self.last_space = text.ends_with(' ');
        }
    }

    fn finish(self) -> String {
        let mut text = String::new();
        let mut blank = 0;
        let mut start = 0;
        for line in self.out.split('\n') {
            let line_start = start;
            start += line.len() + 1;
            // コードの行は、空白・空行も中身（PR #896のレビュー）
            if self.verbatim.contains(&line_start) {
                blank = 0;
                text.push_str(line);
                text.push('\n');
                continue;
            }
            let line = line.trim_end();
            if line.is_empty() || line == ">" {
                blank += 1;
                if blank > 1 {
                    continue;
                }
            } else {
                blank = 0;
            }
            text.push_str(line);
            text.push('\n');
        }
        let text = text.trim().to_string();
        if text.is_empty() {
            text
        } else {
            format!("{text}\n")
        }
    }
}

/// 文の中で、Markdownの印になる文字を`\`で戻す
fn escape_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        // `~`は、取り消し線・コードの囲み（`~~~`）になる（PR #896のレビュー）
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '|' | '~') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// 行の初めで、見出し・引用・リストの印になるものを戻す
fn escape_line_start(text: &str) -> String {
    if text.starts_with(['#', '>', '+', '-', '=']) {
        return format!("\\{text}");
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && text[digits..].starts_with(['.', ')']) {
        return format!("{}\\{}", &text[..digits], &text[digits..]);
    }
    text.to_string()
}

/// リンク先。空白・括弧を含むときは`<>`で囲む
fn link_target(url: &str) -> String {
    let url = url.trim();
    if url.contains([' ', '(', ')', '<', '>']) {
        format!("<{}>", url.replace('<', "%3C").replace('>', "%3E"))
    } else {
        url.to_string()
    }
}

/// `c`が続く最も長い数
fn longest_run(text: &str, c: char) -> usize {
    let (mut longest, mut run) = (0, 0);
    for ch in text.chars() {
        if ch == c {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_blocks_and_inline() {
        let html = r#"<!-- wp:heading --><h2 class="wp-block-heading">Hello &amp; welcome</h2><!-- /wp:heading -->
<!-- wp:paragraph --><p>Some <strong>bold</strong>, <em>italic</em> and <a href="https://example.com/a">a link</a>.<br>Next line with <code>x*y</code>.</p><!-- /wp:paragraph -->
<p>2024. was a year * of _stars_</p>
<script>alert("x")</script><style>p{}</style>"#;
        assert_eq!(
            html_to_markdown(html),
            "## Hello & welcome\n\nSome **bold**, *italic* and [a link](https://example.com/a).\\\nNext line with `x*y`.\n\n2024\\. was a year \\* of \\_stars\\_\n"
        );
    }

    #[test]
    fn test_lists_quotes_and_code() {
        let html = "<ul><li>One</li><li>Two<ul><li>Two a</li></ul></li></ul><ol start=\"3\"><li>Three</li><li>Four</li></ol><blockquote><p>Quoted</p><p>Again</p></blockquote><pre class=\"wp-block-code\"><code>fn main() {\n    &lt;x&gt;\n}</code></pre><hr><p>End</p>";
        assert_eq!(
            html_to_markdown(html),
            "- One\n- Two\n  - Two a\n\n3. Three\n4. Four\n\n> Quoted\n>\n> Again\n\n```\nfn main() {\n    <x>\n}\n```\n\n---\n\nEnd\n"
        );
    }

    #[test]
    fn test_images_tables_and_embeds() {
        let html = r#"<figure class="wp-block-image"><img src="https://example.com/a b.jpg" alt="A [cat]"/><figcaption>Caption</figcaption></figure>
<figure class="wp-block-table"><table><thead><tr><th>Name</th><th>Value</th></tr></thead><tbody><tr><td>a|b</td><td><p>1</p></td></tr></tbody></table></figure>
<figure class="wp-block-embed"><div class="wp-block-embed__wrapper">
https://www.youtube.com/watch?v=abc
</div></figure>
<iframe src="https://player.example/v/1"></iframe>"#;
        assert_eq!(
            html_to_markdown(html),
            "![A \\[cat\\]](<https://example.com/a b.jpg>)\n\nCaption\n\n| Name | Value |\n| --- | --- |\n| a\\|b | 1 |\n\nhttps://www.youtube.com/watch?v=abc\n\n[iframe](https://player.example/v/1)\n"
        );
    }

    /// コードの中身（空白・空行・`` ``` ``）を変えない。`</li>`を省いた
    /// リスト・9桁を超える番号・行頭の`~~~`（PR #896のレビュー）
    #[test]
    fn test_code_blocks_lists_and_fences() {
        let html = "<pre>a  \n\n\n```\nb</pre><p>~~~</p><ul><li>A<li>B</ul><ol start=\"999999999\"><li>C</li><li>D</li></ol><blockquote><pre>\nx\n\ny\n</pre></blockquote><p>End</p>";
        assert_eq!(
            html_to_markdown(html),
            "````\na  \n\n\n```\nb\n````\n\n\\~\\~\\~\n\n- A\n- B\n\n999999999. C\n999999999. D\n\n> ```\n> x\n>\n> y\n> ```\n\nEnd\n"
        );
        // 閉じていない`<pre>`・`<code>`の後の本文も消えない
        assert_eq!(
            html_to_markdown("<p>Before</p><pre>code\n<p>After</p>"),
            "Before\n\n```\ncode\nAfter\n```\n"
        );
        assert_eq!(
            html_to_markdown("<p>Before <code>x</p><p>After"),
            "Before\n\n`xAfter`\n"
        );
    }

    #[test]
    fn test_empty_and_plain() {
        assert_eq!(html_to_markdown(""), "");
        assert_eq!(html_to_markdown("<!-- wp:spacer --><div></div>"), "");
        assert_eq!(html_to_markdown("# not a heading"), "\\# not a heading\n");
        assert_eq!(html_to_markdown("<code>a`b</code>"), "``a`b``\n");
        // 続く空白は残し、改行だけを空白にする（#910）
        assert_eq!(html_to_markdown("<code>a  b</code>"), "`a  b`\n");
        assert_eq!(html_to_markdown("<code>a\n  b</code>"), "`a b`\n");
        assert_eq!(html_to_markdown("<code> a </code>"), "`  a  `\n");
        // `<pre><code>`の後の改行は、コードの空行。`<pre>`の直後の改行だけを
        // 除く（#910）
        assert_eq!(
            html_to_markdown("<pre><code>\nx</code></pre>"),
            "```\n\nx\n```\n"
        );
        assert_eq!(html_to_markdown("<pre>\nx</pre>"), "```\nx\n```\n");
        assert_eq!(html_to_markdown("<pre>\n\nx</pre>"), "```\n\nx\n```\n");
    }
}
