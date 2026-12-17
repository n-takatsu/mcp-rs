//! Markdownの本文を、ブロックエディターのブロックに変換する（#835）
//!
//! AIはMarkdownで書くのが得意だが、ブロックの区切りのコメントの付いたHTMLを
//! 直接書かせると、閉じ忘れや属性の誤りで、エディターで開いたときに
//! 「想定されていないか無効なコンテンツ」になりやすい。mcp-rsで、WordPressの
//! エディターが保存するのと同じ形のHTMLにする。
//!
//! 対応表（Markdown → ブロック）:
//! - 段落 → `core/paragraph`。画像1つだけの段落 → `core/image`（このサイトの
//!   メディアライブラリのファイルなら、メディアのIDと大きさを付ける、#875）
//! - 見出し → `core/heading`（`##`は既定の2なので`level`を付けない）
//! - リスト → `core/list`と`core/list-item`（番号付きは`ordered`、2から
//!   始まる等は`start`）
//! - 引用 → `core/quote`（中身もブロックに変換する）
//! - コード → `core/code`。区切り線 → `core/separator`。表 → `core/table`
//! - HTMLの塊 → `core/html`（そのまま）。文中のHTMLは、そのまま残す

use std::collections::HashMap;

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::WordPressHandler;
use crate::mcp::McpError;

/// メディアライブラリの画像（#875）。画像のブロックに、エディターで
/// ライブラリから選んだときと同じく、IDと大きさを付ける
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MediaImage {
    pub(super) id: u64,
    /// 大きさの名前（`full`・`large`・`medium`等）
    pub(super) size_slug: String,
}

/// 画像のURLから、メディアライブラリの画像へ
pub(super) type MediaImages = HashMap<String, MediaImage>;

/// 本文の形式（`content_format`、#835）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContentFormat {
    /// 送られたまま（HTML・ブロックのコメントを含むHTML）
    Html,
    /// Markdownを、ブロックに変換して送る
    Markdown,
}

impl ContentFormat {
    pub(super) fn parse(
        args: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Self, McpError> {
        match args.get("content_format") {
            None | Some(serde_json::Value::Null) => Ok(Self::Html),
            Some(serde_json::Value::String(format)) => match format.as_str() {
                "html" => Ok(Self::Html),
                "markdown" => Ok(Self::Markdown),
                other => Err(McpError::InvalidParams(format!(
                    "content_format must be 'html' or 'markdown', not '{other}'"
                ))),
            },
            Some(_) => Err(McpError::InvalidParams(
                "content_format must be a string".to_string(),
            )),
        }
    }

    /// 本文を、WordPressに送る形にする。Markdownを変換できなければ
    /// （ブロックにできない書き方）、そのわけを返す。画像はURLのまま入れる
    #[cfg(test)]
    pub(super) fn convert(self, content: &str) -> Result<String, McpError> {
        self.convert_with_media(content, &MediaImages::new())
    }

    /// `convert`と同じ。`media`にあるURLの画像には、メディアのIDを付ける
    fn convert_with_media(self, content: &str, media: &MediaImages) -> Result<String, McpError> {
        match self {
            Self::Html => Ok(content.to_string()),
            Self::Markdown => markdown_to_blocks_with_media(content, media).map_err(|e| {
                McpError::InvalidParams(format!(
                    "the Markdown content cannot be converted to blocks: {e}"
                ))
            }),
        }
    }
}

impl WordPressHandler {
    /// 本文を、WordPressに送る形にする。Markdownの画像のうち、このサイトの
    /// メディアライブラリのファイルは、メディアのIDを探して結び付ける
    /// （#875）。探せなかった画像は、URLのまま入れる
    pub(super) async fn convert_content(
        &self,
        format: ContentFormat,
        content: &str,
    ) -> Result<String, McpError> {
        // 変換できない本文は、メディアを探す前に断る（問い合わせを送らない）
        let plain = format.convert_with_media(content, &MediaImages::new())?;
        if format == ContentFormat::Html {
            return Ok(plain);
        }
        let media = self.find_media_images(&markdown_image_urls(content)).await;
        if media.is_empty() {
            return Ok(plain);
        }
        format.convert_with_media(content, &media)
    }
}

/// MarkdownをブロックのHTMLにする。ブロックの間は空行で区切る
#[cfg(test)]
pub(super) fn markdown_to_blocks(markdown: &str) -> Result<String, String> {
    markdown_to_blocks_with_media(markdown, &MediaImages::new())
}

/// Markdownを変換し、（ブロック、ブロックにできない書き方、画像のブロックに
/// したURL）を返す
fn run_converter(
    markdown: &str,
    media: &MediaImages,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let events: Vec<Event> = Parser::new_ext(markdown, options).collect();
    let mut converter = Converter {
        events,
        pos: 0,
        error: None,
        depth: 0,
        media,
        image_urls: Vec::new(),
    };
    let blocks = converter.blocks(None);
    (blocks, converter.error, converter.image_urls)
}

/// 画像のブロックにする画像（画像1つだけの段落）のURL。同じURLは1つにまとめる
pub(super) fn markdown_image_urls(markdown: &str) -> Vec<String> {
    let (_, _, urls) = run_converter(markdown, &MediaImages::new());
    // 出てきた順を保ち、重複は`HashSet`で見分ける（PR #880のレビュー）
    let mut seen = std::collections::HashSet::new();
    urls.into_iter()
        .filter(|url| seen.insert(url.clone()))
        .collect()
}

/// `markdown_to_blocks`と同じ。`media`にあるURLの画像には、メディアのIDと
/// 大きさを付ける
pub(super) fn markdown_to_blocks_with_media(
    markdown: &str,
    media: &MediaImages,
) -> Result<String, String> {
    let (blocks, error, _) = run_converter(markdown, media);
    if let Some(error) = error {
        return Err(error);
    }
    let content = blocks.join("\n\n");
    // 変換した本文を読み直し、作ったブロックの数だけ、ブロックが読める
    // こと（HTMLのコメントが区切りとして読まれない）を確かめる
    // （PR #874のレビュー）
    let parsed = super::blocks::parse_blocks(&content)
        .map_err(|e| format!("the converted content is not valid block markup ({e})"))?;
    if parsed.len() != blocks.len() || parsed.iter().any(|b| b.name == "core/freeform") {
        return Err(BLOCK_COMMENT_IN_HTML.to_string());
    }
    Ok(content)
}

const BLOCK_COMMENT_IN_HTML: &str =
    "its HTML has a comment that looks like a block comment (<!-- wp:... -->); remove it, or write the content as HTML with content_format 'html'";

/// HTMLの文字と属性の値で使えない文字を、文字参照にする
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

/// ブロックの区切りのコメントで包む。属性はJSONで、WordPressと同じく
/// `--`・`<`・`>`・`&`をエスケープする（コメントを閉じさせない）
fn wrap_block(name: &str, attrs: Option<serde_json::Value>, html: &str) -> String {
    let attrs = attrs
        .map(|attrs| {
            let json = attrs
                .to_string()
                .replace("--", "\\u002d\\u002d")
                .replace('<', "\\u003c")
                .replace('>', "\\u003e")
                .replace('&', "\\u0026");
            format!(" {json}")
        })
        .unwrap_or_default();
    format!("<!-- wp:{name}{attrs} -->\n{html}\n<!-- /wp:{name} -->")
}

/// 段落の中身（文中の要素）。画像1つだけなら、その画像
struct Inline {
    html: String,
    /// 画像1つだけ（前後の空白のほかに何も無い）なら、（URL, 代わりの文, 題）
    sole_image: Option<(String, String, String)>,
}

/// リストの項目は文中の要素だけを持てるので、区切り線を入れられない。黙って
/// 落とさずに断る（#910）
const RULE_IN_LIST_ITEM: &str = "a list item contains a horizontal rule (such as --- or ***), which a list block cannot hold; put the rule outside the list";

struct Converter<'a> {
    events: Vec<Event<'a>>,
    pos: usize,
    /// ブロックにできない書き方。最初の1つだけ覚える
    error: Option<String>,
    /// いま変換しているブロックの入れ子の深さ（引用・リスト・項目）
    depth: usize,
    /// メディアライブラリの画像（#875）
    media: &'a MediaImages,
    /// 画像のブロックにした画像のURL（出てきた順）
    image_urls: Vec<String>,
}

impl<'a> Converter<'a> {
    fn fail(&mut self, error: &str) {
        if self.error.is_none() {
            self.error = Some(error.to_string());
        }
    }

    /// 書かれたままのHTMLに、ブロックの区切りのコメントが無いことを確かめる
    fn check_raw_html(&mut self, html: &str) {
        if !super::blocks::delimiters(html).is_empty() {
            self.fail(BLOCK_COMMENT_IN_HTML);
        }
    }

    /// 入れ子のブロックに入る。深すぎれば（`parse_blocks`と同じ上限）、
    /// `end`まで読み飛ばして`false`を返す。再帰で変換するため、深い入れ子で
    /// スタックを使い切らないように（PR #874のレビュー）
    fn enter(&mut self, end: TagEnd) -> bool {
        if self.depth >= super::blocks::MAX_BLOCK_DEPTH {
            self.fail(&format!(
                "quotes and lists are nested more than {} deep",
                super::blocks::MAX_BLOCK_DEPTH
            ));
            self.skip_until(end);
            return false;
        }
        self.depth += 1;
        true
    }

    fn next(&mut self) -> Option<Event<'a>> {
        let event = self.events.get(self.pos).cloned();
        self.pos += 1;
        event
    }

    /// `end`までのブロックを変換する（`None`は最後まで）
    fn blocks(&mut self, end: Option<TagEnd>) -> Vec<String> {
        let mut blocks = Vec::new();
        while let Some(event) = self.next() {
            match event {
                Event::End(tag) if Some(tag) == end => break,
                Event::Start(Tag::Paragraph) => {
                    let inline = self.inline(TagEnd::Paragraph);
                    blocks.push(match inline.sole_image {
                        Some((src, alt, title)) => {
                            let block = image_block(&src, &alt, &title, self.media.get(&src));
                            self.image_urls.push(src);
                            block
                        }
                        None => wrap_block("paragraph", None, &format!("<p>{}</p>", inline.html)),
                    });
                }
                Event::Start(Tag::Heading { level, .. }) => {
                    let inline = self.inline(TagEnd::Heading(level));
                    let n = heading_number(level);
                    let attrs = (n != 2).then(|| serde_json::json!({"level": n}));
                    blocks.push(wrap_block(
                        "heading",
                        attrs,
                        &format!("<h{n} class=\"wp-block-heading\">{}</h{n}>", inline.html),
                    ));
                }
                Event::Start(Tag::BlockQuote(kind)) => {
                    if !self.enter(TagEnd::BlockQuote(kind)) {
                        continue;
                    }
                    let inner = self.blocks(Some(TagEnd::BlockQuote(kind)));
                    self.depth -= 1;
                    blocks.push(wrap_block(
                        "quote",
                        None,
                        &format!(
                            "<blockquote class=\"wp-block-quote\">{}</blockquote>",
                            inner.join("\n\n")
                        ),
                    ));
                }
                Event::Start(Tag::CodeBlock(_)) => {
                    let code = self.text_until(TagEnd::CodeBlock);
                    // 最後の改行は、コードの一部ではない
                    let code = code.strip_suffix('\n').unwrap_or(&code);
                    blocks.push(wrap_block(
                        "code",
                        None,
                        &format!(
                            "<pre class=\"wp-block-code\"><code>{}</code></pre>",
                            escape_html(code)
                        ),
                    ));
                }
                Event::Start(Tag::HtmlBlock) => {
                    let html = self.text_until(TagEnd::HtmlBlock);
                    self.check_raw_html(&html);
                    blocks.push(wrap_block("html", None, html.trim_end()));
                }
                Event::Start(Tag::List(start)) => {
                    blocks.push(self.list(start));
                }
                Event::Start(Tag::Table(alignments)) => {
                    blocks.push(self.table(&alignments));
                }
                Event::Rule => blocks.push(wrap_block(
                    "separator",
                    None,
                    "<hr class=\"wp-block-separator has-alpha-channel-opacity\"/>",
                )),
                // 段落の外のHTML・文字（ふつうは無い）は、段落にする
                Event::Html(html) | Event::InlineHtml(html) => {
                    self.check_raw_html(&html);
                    blocks.push(wrap_block("html", None, html.trim_end()))
                }
                Event::Text(text) => blocks.push(wrap_block(
                    "paragraph",
                    None,
                    &format!("<p>{}</p>", escape_html(&text)),
                )),
                // 対応していない塊（脚注等。有効にしていない）は、中身を飛ばす
                Event::Start(tag) => {
                    let end = TagEnd::from(tag);
                    self.skip_until(end);
                }
                _ => {}
            }
        }
        blocks
    }

    /// `end`まで、文中の要素をHTMLにする
    fn inline(&mut self, end: TagEnd) -> Inline {
        let mut html = String::new();
        let mut images = Vec::new();
        let mut other = false;
        while let Some(event) = self.next() {
            match event {
                Event::End(tag) if tag == end => break,
                Event::Text(text) => {
                    if !text.trim().is_empty() {
                        other = true;
                    }
                    html.push_str(&escape_html(&text));
                }
                Event::Code(code) => {
                    other = true;
                    html.push_str(&format!("<code>{}</code>", escape_html(&code)));
                }
                Event::Html(raw) | Event::InlineHtml(raw) => {
                    other = true;
                    self.check_raw_html(&raw);
                    html.push_str(&raw);
                }
                Event::SoftBreak => html.push(' '),
                Event::HardBreak => {
                    other = true;
                    html.push_str("<br>");
                }
                Event::Start(Tag::Emphasis) => {
                    other = true;
                    html.push_str("<em>");
                }
                Event::End(TagEnd::Emphasis) => html.push_str("</em>"),
                Event::Start(Tag::Strong) => {
                    other = true;
                    html.push_str("<strong>");
                }
                Event::End(TagEnd::Strong) => html.push_str("</strong>"),
                Event::Start(Tag::Strikethrough) => {
                    other = true;
                    html.push_str("<s>");
                }
                Event::End(TagEnd::Strikethrough) => html.push_str("</s>"),
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }) => {
                    other = true;
                    html.push_str(&format!("<a href=\"{}\"", escape_html(&dest_url)));
                    if !title.is_empty() {
                        html.push_str(&format!(" title=\"{}\"", escape_html(&title)));
                    }
                    html.push('>');
                }
                Event::End(TagEnd::Link) => html.push_str("</a>"),
                Event::Start(Tag::Image {
                    dest_url, title, ..
                }) => {
                    let alt = self.plain_until(TagEnd::Image);
                    html.push_str(&image_tag(&dest_url, &alt, &title, None));
                    images.push((dest_url.to_string(), alt, title.to_string()));
                }
                // リストの項目の中の区切り線（#910）
                Event::Rule => self.fail(RULE_IN_LIST_ITEM),
                // 文中で対応していない要素（ふつうは無い）は、中身の文字だけ残す
                Event::Start(tag) => {
                    other = true;
                    let end = TagEnd::from(tag);
                    html.push_str(&escape_html(&self.plain_until(end)));
                }
                _ => {}
            }
        }
        let sole_image = if !other && images.len() == 1 {
            images.pop()
        } else {
            None
        };
        Inline { html, sole_image }
    }

    /// `end`までの文字を、そのまま集める（コード・HTMLの塊）
    fn text_until(&mut self, end: TagEnd) -> String {
        let mut text = String::new();
        while let Some(event) = self.next() {
            match event {
                Event::End(tag) if tag == end => break,
                Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) | Event::Code(t) => {
                    text.push_str(&t)
                }
                _ => {}
            }
        }
        text
    }

    /// `end`までの文字だけを集める（画像の代わりの文等）
    fn plain_until(&mut self, end: TagEnd) -> String {
        let mut text = String::new();
        let mut depth = 0;
        while let Some(event) = self.next() {
            match event {
                Event::Start(_) => depth += 1,
                Event::End(tag) if depth == 0 && tag == end => break,
                Event::End(_) => depth -= 1,
                Event::Text(t) | Event::Code(t) => text.push_str(&t),
                Event::SoftBreak | Event::HardBreak => text.push(' '),
                // リストの項目の中の引用の区切り線（#910）
                Event::Rule => self.fail(RULE_IN_LIST_ITEM),
                _ => {}
            }
        }
        text
    }

    fn skip_until(&mut self, end: TagEnd) {
        let mut depth = 0;
        while let Some(event) = self.next() {
            match event {
                Event::Start(_) => depth += 1,
                Event::End(tag) if depth == 0 && tag == end => break,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
    }

    /// リスト。項目は`core/list-item`。項目の中のリストは、その項目の中に入れる
    fn list(&mut self, start: Option<u64>) -> String {
        if !self.enter(TagEnd::List(start.is_some())) {
            return String::new();
        }
        let list = self.list_body(start);
        self.depth -= 1;
        list
    }

    fn list_body(&mut self, start: Option<u64>) -> String {
        let ordered = start.is_some();
        let mut items = Vec::new();
        while let Some(event) = self.next() {
            match event {
                Event::End(TagEnd::List(_)) => break,
                Event::Start(Tag::Item) => items.push(self.list_item()),
                _ => {}
            }
        }
        let mut attrs = serde_json::Map::new();
        if ordered {
            attrs.insert("ordered".to_string(), serde_json::json!(true));
        }
        let start_attr = match start {
            Some(n) if n != 1 => {
                attrs.insert("start".to_string(), serde_json::json!(n));
                format!(" start=\"{n}\"")
            }
            _ => String::new(),
        };
        let tag = if ordered { "ol" } else { "ul" };
        wrap_block(
            "list",
            (!attrs.is_empty()).then(|| serde_json::Value::Object(attrs)),
            &format!(
                "<{tag}{start_attr} class=\"wp-block-list\">{}</{tag}>",
                items.join("")
            ),
        )
    }

    /// リストの項目。段落が複数あれば`<br>`でつなぐ（項目の中身は文中の
    /// 要素だけ）。項目の中のリストは、続けて入れる。リストの後ろの文字は、
    /// 項目の中で順番を保てない（リストは項目の最後に置く）ので断る
    fn list_item(&mut self) -> String {
        if !self.enter(TagEnd::Item) {
            return String::new();
        }
        let item = self.list_item_body();
        self.depth -= 1;
        item
    }

    fn list_item_body(&mut self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut nested = String::new();
        // 最初の入れ子のリストの前にあった部分の数
        let mut parts_before_nested: Option<usize> = None;
        // 段落で包まれない文字（詰めたリスト）を集めてから、1つの部分として足す
        let mut loose = String::new();
        let flush = |loose: &mut String, parts: &mut Vec<String>| {
            let text = std::mem::take(loose);
            if !text.trim().is_empty() {
                parts.push(text.trim().to_string());
            }
        };
        while let Some(event) = self.events.get(self.pos).cloned() {
            match event {
                Event::End(TagEnd::Item) => {
                    self.pos += 1;
                    break;
                }
                Event::Start(Tag::Paragraph) => {
                    flush(&mut loose, &mut parts);
                    self.pos += 1;
                    parts.push(self.inline(TagEnd::Paragraph).html);
                }
                Event::Start(Tag::List(start)) => {
                    flush(&mut loose, &mut parts);
                    parts_before_nested.get_or_insert(parts.len());
                    self.pos += 1;
                    let list = self.list(start);
                    nested.push_str(&list);
                }
                Event::Start(Tag::CodeBlock(_)) => {
                    flush(&mut loose, &mut parts);
                    self.pos += 1;
                    let code = self.text_until(TagEnd::CodeBlock);
                    parts.push(format!(
                        "<code>{}</code>",
                        escape_html(code.strip_suffix('\n').unwrap_or(&code))
                    ));
                }
                // 項目の中のHTMLは、書かれたまま残す（PR #874のレビュー）
                Event::Start(Tag::HtmlBlock) => {
                    flush(&mut loose, &mut parts);
                    self.pos += 1;
                    let html = self.text_until(TagEnd::HtmlBlock);
                    self.check_raw_html(&html);
                    if !html.trim().is_empty() {
                        parts.push(html.trim().to_string());
                    }
                }
                Event::Start(tag @ (Tag::BlockQuote(_) | Tag::Heading { .. } | Tag::Table(_))) => {
                    flush(&mut loose, &mut parts);
                    self.pos += 1;
                    let text = self.plain_until(TagEnd::from(tag));
                    parts.push(escape_html(text.trim()));
                }
                _ => {
                    // 詰めたリストの文字・強調等。項目の終わりか、ブロックが
                    // 来るまでを、文中の要素として読む
                    let start = self.pos;
                    let mut end = start;
                    while let Some(event) = self.events.get(end) {
                        match event {
                            Event::End(TagEnd::Item)
                            | Event::Start(Tag::Paragraph)
                            | Event::Start(Tag::List(_))
                            | Event::Start(Tag::CodeBlock(_))
                            | Event::Start(Tag::BlockQuote(_))
                            | Event::Start(Tag::Heading { .. })
                            | Event::Start(Tag::Table(_))
                            | Event::Start(Tag::HtmlBlock) => break,
                            _ => end += 1,
                        }
                    }
                    let mut sub = Converter {
                        events: self.events[start..end].to_vec(),
                        pos: 0,
                        error: None,
                        depth: self.depth,
                        media: self.media,
                        image_urls: Vec::new(),
                    };
                    // 範囲の終わりを示す印として、段落の終わりを足す
                    sub.events.push(Event::End(TagEnd::Paragraph));
                    loose.push_str(&sub.inline(TagEnd::Paragraph).html);
                    if let Some(error) = sub.error {
                        self.fail(&error);
                    }
                    self.pos = end;
                }
            }
        }
        flush(&mut loose, &mut parts);
        if parts_before_nested.is_some_and(|before| parts.len() > before) {
            self.fail("a list item has text after its nested list; put the text before the nested list, or in a new item");
        }
        wrap_block(
            "list-item",
            None,
            &format!("<li>{}{}</li>", parts.join("<br>"), nested),
        )
    }

    /// 表。見出しの行は`<thead>`、ほかは`<tbody>`（行が無ければ出さない）。
    /// 列の寄せは、エディターと同じく`has-text-align-*`と`data-align`で表す
    fn table(&mut self, alignments: &[Alignment]) -> String {
        let mut head = Vec::new();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut in_head = false;
        while let Some(event) = self.next() {
            match event {
                Event::End(TagEnd::Table) => break,
                Event::Start(Tag::TableHead) => in_head = true,
                Event::End(TagEnd::TableHead) => in_head = false,
                Event::Start(Tag::TableRow) => rows.push(Vec::new()),
                Event::Start(Tag::TableCell) => {
                    let cell = self.inline(TagEnd::TableCell).html;
                    if in_head {
                        head.push(cell);
                    } else if let Some(row) = rows.last_mut() {
                        row.push(cell);
                    }
                }
                _ => {}
            }
        }
        let cell = |tag: &str, column: usize, html: &str| {
            let align = match alignments.get(column) {
                Some(Alignment::Left) => Some("left"),
                Some(Alignment::Center) => Some("center"),
                Some(Alignment::Right) => Some("right"),
                _ => None,
            };
            match align {
                Some(align) => format!(
                    "<{tag} class=\"has-text-align-{align}\" data-align=\"{align}\">{html}</{tag}>"
                ),
                None => format!("<{tag}>{html}</{tag}>"),
            }
        };
        let mut html = String::from("<figure class=\"wp-block-table\"><table>");
        if !head.is_empty() {
            html.push_str("<thead><tr>");
            for (column, text) in head.iter().enumerate() {
                html.push_str(&cell("th", column, text));
            }
            html.push_str("</tr></thead>");
        }
        if !rows.is_empty() {
            html.push_str("<tbody>");
            for row in &rows {
                html.push_str("<tr>");
                for (column, text) in row.iter().enumerate() {
                    html.push_str(&cell("td", column, text));
                }
                html.push_str("</tr>");
            }
            html.push_str("</tbody>");
        }
        html.push_str("</table></figure>");
        wrap_block("table", None, &html)
    }
}

fn heading_number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// 画像の`img`。属性は、エディターが保存するのと同じ順（`src`・`alt`・
/// `class`・`title`）にする
fn image_tag(src: &str, alt: &str, title: &str, class: Option<&str>) -> String {
    let mut tag = format!(
        "<img src=\"{}\" alt=\"{}\"",
        escape_html(src),
        escape_html(alt)
    );
    if let Some(class) = class {
        tag.push_str(&format!(" class=\"{}\"", escape_html(class)));
    }
    if !title.is_empty() {
        tag.push_str(&format!(" title=\"{}\"", escape_html(title)));
    }
    tag.push_str("/>");
    tag
}

/// 画像1つだけの段落は、画像のブロックにする。メディアライブラリの画像なら、
/// エディターでライブラリから選んだときと同じく、IDと大きさを付ける
/// （`{"id":N,"sizeSlug":"..."}`・`size-...`・`wp-image-N`、#875）
fn image_block(src: &str, alt: &str, title: &str, media: Option<&MediaImage>) -> String {
    match media {
        Some(media) => wrap_block(
            "image",
            Some(serde_json::json!({"id": media.id, "sizeSlug": media.size_slug})),
            &format!(
                "<figure class=\"wp-block-image size-{}\">{}</figure>",
                escape_html(&media.size_slug),
                image_tag(src, alt, title, Some(&format!("wp-image-{}", media.id)))
            ),
        ),
        None => wrap_block(
            "image",
            None,
            &format!(
                "<figure class=\"wp-block-image\">{}</figure>",
                image_tag(src, alt, title, None)
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// リストの項目の中の区切り線は、黙って落とさずに断る（#910）
    #[test]
    fn test_rule_in_a_list_item_is_refused() {
        for markdown in [
            "- a\n\n  ***\n\n  b",
            "- a\n  ***\n  b",
            "- ***",
            "1. > a\n   >\n   > ***",
        ] {
            let error = markdown_to_blocks(markdown).unwrap_err();
            assert!(error.contains("horizontal rule"), "{markdown:?}: {error}");
        }
        assert!(markdown_to_blocks("- a\n\n***\n\n- b")
            .unwrap()
            .contains("wp:separator"));
    }

    fn md(markdown: &str) -> String {
        markdown_to_blocks(markdown).unwrap()
    }

    #[test]
    fn test_paragraphs_and_inline() {
        assert_eq!(
            md("Hello *world* and **bold** `x<y` ~~old~~ [link](https://example.com/?a=1&b=2 \"T\").\nNext line"),
            "<!-- wp:paragraph -->\n<p>Hello <em>world</em> and <strong>bold</strong> <code>x&lt;y</code> <s>old</s> <a href=\"https://example.com/?a=1&amp;b=2\" title=\"T\">link</a>. Next line</p>\n<!-- /wp:paragraph -->"
        );
        assert_eq!(
            md("a  \nb\n\n<b>c</b> & d"),
            "<!-- wp:paragraph -->\n<p>a<br>b</p>\n<!-- /wp:paragraph -->\n\n<!-- wp:paragraph -->\n<p><b>c</b> &amp; d</p>\n<!-- /wp:paragraph -->"
        );
    }

    #[test]
    fn test_headings() {
        assert_eq!(
            md("## 見出し\n\n### 小見出し\n\n# 大"),
            "<!-- wp:heading -->\n<h2 class=\"wp-block-heading\">見出し</h2>\n<!-- /wp:heading -->\n\n\
             <!-- wp:heading {\"level\":3} -->\n<h3 class=\"wp-block-heading\">小見出し</h3>\n<!-- /wp:heading -->\n\n\
             <!-- wp:heading {\"level\":1} -->\n<h1 class=\"wp-block-heading\">大</h1>\n<!-- /wp:heading -->"
        );
    }

    #[test]
    fn test_lists() {
        assert_eq!(
            md("- a\n- **b**\n  - c"),
            "<!-- wp:list -->\n<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li>a</li>\n<!-- /wp:list-item --><!-- wp:list-item -->\n<li><strong>b</strong><!-- wp:list -->\n<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li>c</li>\n<!-- /wp:list-item --></ul>\n<!-- /wp:list --></li>\n<!-- /wp:list-item --></ul>\n<!-- /wp:list -->"
        );
        assert_eq!(
            md("3. x\n4. y"),
            "<!-- wp:list {\"ordered\":true,\"start\":3} -->\n<ol start=\"3\" class=\"wp-block-list\"><!-- wp:list-item -->\n<li>x</li>\n<!-- /wp:list-item --><!-- wp:list-item -->\n<li>y</li>\n<!-- /wp:list-item --></ol>\n<!-- /wp:list -->"
        );
        // 空行で離した項目（段落で包まれる）も、項目の中身は文中の要素だけ
        assert_eq!(
            md("1. one\n\n   more\n\n2. two"),
            "<!-- wp:list {\"ordered\":true} -->\n<ol class=\"wp-block-list\"><!-- wp:list-item -->\n<li>one<br>more</li>\n<!-- /wp:list-item --><!-- wp:list-item -->\n<li>two</li>\n<!-- /wp:list-item --></ol>\n<!-- /wp:list -->"
        );
    }

    #[test]
    fn test_quote_code_rule_html() {
        assert_eq!(
            md("> 引用\n>\n> 2段落目"),
            "<!-- wp:quote -->\n<blockquote class=\"wp-block-quote\"><!-- wp:paragraph -->\n<p>引用</p>\n<!-- /wp:paragraph -->\n\n<!-- wp:paragraph -->\n<p>2段落目</p>\n<!-- /wp:paragraph --></blockquote>\n<!-- /wp:quote -->"
        );
        assert_eq!(
            md("```rust\nfn main() { a < b && c }\n```\n\n---\n\n<div class=\"x\">raw</div>"),
            "<!-- wp:code -->\n<pre class=\"wp-block-code\"><code>fn main() { a &lt; b &amp;&amp; c }</code></pre>\n<!-- /wp:code -->\n\n\
             <!-- wp:separator -->\n<hr class=\"wp-block-separator has-alpha-channel-opacity\"/>\n<!-- /wp:separator -->\n\n\
             <!-- wp:html -->\n<div class=\"x\">raw</div>\n<!-- /wp:html -->"
        );
    }

    #[test]
    fn test_images_and_tables() {
        assert_eq!(
            md("![猫の写真](https://example.com/cat.jpg)"),
            "<!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"https://example.com/cat.jpg\" alt=\"猫の写真\"/></figure>\n<!-- /wp:image -->"
        );
        // 文の中の画像は、段落のまま
        assert_eq!(
            md("icon ![i](https://example.com/i.png) here"),
            "<!-- wp:paragraph -->\n<p>icon <img src=\"https://example.com/i.png\" alt=\"i\"/> here</p>\n<!-- /wp:paragraph -->"
        );
        assert_eq!(
            md("| A | B |\n|---|---|\n| 1 | **2** |"),
            "<!-- wp:table -->\n<figure class=\"wp-block-table\"><table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td><strong>2</strong></td></tr></tbody></table></figure>\n<!-- /wp:table -->"
        );
    }

    /// メディアライブラリの画像には、IDと大きさを付ける。ほかの画像・文の中の
    /// 画像は、今までと同じ（#875）
    #[test]
    fn test_images_with_media_ids() {
        let site = "https://example.com/wp-content/uploads/2026/12/cat-300x200.jpg";
        let media = MediaImages::from([(
            site.to_string(),
            MediaImage {
                id: 42,
                size_slug: "medium".to_string(),
            },
        )]);
        let markdown = format!(
            "![猫](https://example.com/wp-content/uploads/2026/12/cat-300x200.jpg \"題\")\n\n![外](https://other.example/a.png)\n\nicon ![i]({site}) here"
        );
        assert_eq!(
            markdown_to_blocks_with_media(&markdown, &media).unwrap(),
            format!(
                "<!-- wp:image {{\"id\":42,\"sizeSlug\":\"medium\"}} -->\n<figure class=\"wp-block-image size-medium\"><img src=\"{site}\" alt=\"猫\" class=\"wp-image-42\" title=\"題\"/></figure>\n<!-- /wp:image -->\n\n\
                 <!-- wp:image -->\n<figure class=\"wp-block-image\"><img src=\"https://other.example/a.png\" alt=\"外\"/></figure>\n<!-- /wp:image -->\n\n\
                 <!-- wp:paragraph -->\n<p>icon <img src=\"{site}\" alt=\"i\"/> here</p>\n<!-- /wp:paragraph -->"
            )
        );
        // 探すのは画像のブロックにする画像だけで、同じURLは1つにまとめる
        assert_eq!(
            markdown_image_urls(&format!(
                "{markdown}\n\n![again]({site})\n\n> ![q](https://example.com/q.png)"
            )),
            vec![
                site.to_string(),
                "https://other.example/a.png".to_string(),
                "https://example.com/q.png".to_string(),
            ]
        );
    }

    /// 表の列の寄せ・見出しだけの表（PR #874のレビュー）
    #[test]
    fn test_table_alignment_and_head_only() {
        assert_eq!(
            md("| A | B | C |\n|:--|:-:|--:|\n| 1 | 2 | 3 |"),
            "<!-- wp:table -->\n<figure class=\"wp-block-table\"><table><thead><tr><th class=\"has-text-align-left\" data-align=\"left\">A</th><th class=\"has-text-align-center\" data-align=\"center\">B</th><th class=\"has-text-align-right\" data-align=\"right\">C</th></tr></thead><tbody><tr><td class=\"has-text-align-left\" data-align=\"left\">1</td><td class=\"has-text-align-center\" data-align=\"center\">2</td><td class=\"has-text-align-right\" data-align=\"right\">3</td></tr></tbody></table></figure>\n<!-- /wp:table -->"
        );
        assert_eq!(
            md("| A |\n|---|"),
            "<!-- wp:table -->\n<figure class=\"wp-block-table\"><table><thead><tr><th>A</th></tr></thead></table></figure>\n<!-- /wp:table -->"
        );
    }

    /// 項目の中のHTMLは残す。入れ子のリストの後ろの文字は断る
    /// （PR #874のレビュー）
    #[test]
    fn test_list_item_html_and_text_after_nested_list() {
        assert_eq!(
            md("- a\n\n  <div>x</div>"),
            "<!-- wp:list -->\n<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li>a<br><div>x</div></li>\n<!-- /wp:list-item --></ul>\n<!-- /wp:list -->"
        );
        let error = markdown_to_blocks("- a\n  - b\n\n  after").unwrap_err();
        assert!(error.contains("text after its nested list"), "{error}");
    }

    /// 書かれたままのHTMLの、区切りに見えるコメントは断る（PR #874のレビュー）
    #[test]
    fn test_block_comments_in_raw_html_are_refused() {
        for markdown in [
            "<!-- wp:paragraph -->\n<p>x</p>\n<!-- /wp:paragraph -->",
            "text <!-- /wp:html --> more",
            "- a <!-- wp:x /-->",
        ] {
            let error = markdown_to_blocks(markdown).unwrap_err();
            assert!(
                error.contains("looks like a block comment"),
                "{markdown}: {error}"
            );
        }
        // ふつうのコメントは、そのまま
        assert!(markdown_to_blocks("<!-- note -->").is_ok());
        assert!(ContentFormat::Markdown.convert("<!-- wp:x -->").is_err());
        assert_eq!(
            ContentFormat::Html.convert("<!-- wp:x -->").unwrap(),
            "<!-- wp:x -->"
        );
    }

    /// 深すぎる入れ子は、スタックを使い切る前に断る（PR #874のレビュー）
    #[test]
    fn test_deep_nesting_is_refused() {
        for markdown in [
            ">".repeat(10_000) + " x",
            (0..10_000)
                .map(|i| format!("{}- x\n", "  ".repeat(i)))
                .collect(),
        ] {
            let error = markdown_to_blocks(&markdown).unwrap_err();
            assert!(error.contains("nested more than 64 deep"), "{error}");
        }
        // 上限までは変換する
        assert!(markdown_to_blocks(&(">".repeat(60) + " x")).is_ok());
    }

    /// 変換した本文は、ブロックとして読める（区切りがそろっている）
    #[test]
    fn test_converted_content_parses_as_blocks() {
        let content = md(
            "# T\n\ntext\n\n- a\n  1. b\n\n> q\n> - c\n\n```\n<!-- wp:x -->\n```\n\n| a |\n|---|\n| b |",
        );
        let blocks = super::super::blocks::parse_blocks(&content).unwrap();
        let names: Vec<&str> = blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "core/heading",
                "core/paragraph",
                "core/list",
                "core/quote",
                "core/code",
                "core/table"
            ]
        );
    }

    #[test]
    fn test_content_format_argument() {
        let args =
            |value: serde_json::Value| -> std::collections::HashMap<String, serde_json::Value> {
                serde_json::from_value(serde_json::json!({"content_format": value})).unwrap()
            };
        assert_eq!(
            ContentFormat::parse(&Default::default()).unwrap(),
            ContentFormat::Html
        );
        assert_eq!(
            ContentFormat::parse(&args(serde_json::json!("markdown"))).unwrap(),
            ContentFormat::Markdown
        );
        assert!(ContentFormat::parse(&args(serde_json::json!("rst"))).is_err());
        assert!(ContentFormat::parse(&args(serde_json::json!(1))).is_err());
    }
}
