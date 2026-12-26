//! 記事の本文を、ブロック単位で読み・1つだけ差し替えるツール（#812）
//!
//! ブロックエディターの本文は、`<!-- wp:name {"attr":1} -->`・
//! `<!-- /wp:name -->`・`<!-- wp:name /-->`のコメントで区切られたブロックの
//! 並び。WordPressの`parse_blocks`（`WP_Block_Parser`）と同じ区切りを読み、
//! 各ブロックの本文の中の位置を覚えておく。差し替えは、その位置だけを
//! 書き換え、ほかの部分は1文字も変えない。

use super::*;

/// 本文の中の1つのブロック
#[derive(Debug)]
pub(super) struct Block {
    /// 名前空間付きの名前（`core/paragraph`等）。区切りの外の文字（クラシック
    /// エディターのHTML等）は`core/freeform`
    pub(super) name: String,
    pub(super) attrs: serde_json::Value,
    /// 本文の中の位置（区切りのコメントを含む、バイト単位）
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) inner: Vec<Block>,
}

/// 区切りのコメント1つ
pub(super) struct Delimiter {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) name: String,
    attrs: serde_json::Value,
    pub(super) closer: bool,
    pub(super) void: bool,
}

/// ブロックの名前の1つの部分（`[a-z][a-z0-9_-]*`）の長さ
fn name_part_len(s: &str) -> usize {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, c)) if c.is_ascii_lowercase() => {}
        _ => return 0,
    }
    for (i, c) in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-') {
            return i;
        }
    }
    s.len()
}

/// `<!--`と`-->`の間を、WordPressと同じ規則で区切りとして読む。区切りで
/// なければ`None`（ふつうのHTMLのコメント）
fn parse_delimiter_body(body: &str) -> Option<(String, serde_json::Value, bool, bool)> {
    // `<!--`の後には空白が要る
    if !body.starts_with(|c: char| c.is_ascii_whitespace()) {
        return None;
    }
    let body = body.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (closer, rest) = match body.strip_prefix("/wp:") {
        Some(rest) => (true, rest),
        None => (false, body.strip_prefix("wp:")?),
    };
    let first = name_part_len(rest);
    if first == 0 {
        return None;
    }
    let (name, rest) = match rest[first..].strip_prefix('/') {
        Some(after) => {
            let second = name_part_len(after);
            if second == 0 {
                return None;
            }
            (rest[..first + 1 + second].to_string(), &after[second..])
        }
        None => (format!("core/{}", &rest[..first]), &rest[first..]),
    };
    // 名前の後にも空白が要る
    if !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
        return None;
    }
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if closer {
        return rest
            .is_empty()
            .then_some((name, serde_json::json!({}), true, false));
    }
    // 名前の後が、属性（`{`）でも`/`1つでもなければ、区切りではない。後ろの
    // 空白を見る前に断る（区切りでないものが多く並ぶ本文で、同じ終わりの
    // 空白を何度も読まない、#910）
    if !(rest.is_empty() || rest.starts_with('{') || rest == "/") {
        return None;
    }
    // `/-->`で閉じる（中身の無い）ブロック。`/`の前には空白が要る
    let (rest, void) = match rest.strip_suffix('/') {
        Some("") => ("", true),
        Some(before) if before.ends_with(|c: char| c.is_ascii_whitespace()) => (
            before.trim_end_matches(|c: char| c.is_ascii_whitespace()),
            true,
        ),
        Some(_) => return None,
        None => {
            // 属性の後にも空白が要る
            if !rest.is_empty() && !rest.ends_with(|c: char| c.is_ascii_whitespace()) {
                return None;
            }
            (
                rest.trim_end_matches(|c: char| c.is_ascii_whitespace()),
                false,
            )
        }
    };
    let attrs = if rest.is_empty() {
        serde_json::json!({})
    } else if rest.starts_with('{') && rest.ends_with('}') {
        // 読めない属性は、WordPressと同じく、無いものとして扱う
        serde_json::from_str::<serde_json::Value>(rest)
            .ok()
            .filter(|attrs| attrs.is_object())
            .unwrap_or_else(|| serde_json::json!({}))
    } else {
        return None;
    };
    Some((name, attrs, false, void))
}

/// 本文の区切りのコメントを、出てくる順に集める
pub(super) fn delimiters(content: &str) -> Vec<Delimiter> {
    let mut found = Vec::new();
    let mut from = 0;
    let mut attr_ends: Option<Vec<usize>> = None;
    // 前に見つけた`-->`の位置と、それが属性の終わりになりうるか。まだ先に
    // あれば、探し直さない（#910）
    let mut close = 0;
    let mut closes_attrs = false;
    while let Some(offset) = content[from..].find("<!--") {
        let start = from + offset;
        let body_start = start + 4;
        if close < body_start {
            let Some(found) = content[body_start..].find("-->") else {
                break;
            };
            close = body_start + found;
            closes_attrs = ends_attrs(content, close);
        }
        let mut body_end = close;
        let with_attrs = looks_like_opener_with_attrs(&content[body_start..body_end]);
        let mut parsed = if with_attrs && !closes_attrs {
            None
        } else {
            parse_delimiter_body(&content[body_start..body_end])
        };
        // 属性のJSONの文字列の中の`-->`で切れたかもしれない。WordPressの
        // 正規表現では、属性は最初の「`}`・空白・（`/`）・`-->`」で終わる
        // ので、その`-->`まで延ばして読めるか試す（PR #874のレビュー）。
        // その位置は、本文を1回だけ見て集めておき、二分探索で探す
        if parsed.is_none() && with_attrs {
            let ends = attr_ends.get_or_insert_with(|| attrs_end_positions(content));
            let next = ends.partition_point(|&p| p <= body_end);
            if let Some(&candidate) = ends.get(next) {
                if let Some(found) = parse_delimiter_body(&content[body_start..candidate]) {
                    body_end = candidate;
                    parsed = Some(found);
                }
            }
        }
        let Some((name, attrs, closer, void)) = parsed else {
            // 区切りでなければ、WordPressと同じく、すぐ後ろから探し直す
            // （その`-->`までの間に、区切りが始まることがある、#910）
            from = body_start;
            continue;
        };
        let end = body_end + 3;
        found.push(Delimiter {
            start,
            end,
            name,
            attrs,
            closer,
            void,
        });
        from = end;
    }
    found
}

/// 属性の終わりになりうる`-->`の位置（`}`・1つ以上の空白・`/`（無くて
/// よい）の直後）を、出てくる順に集める
fn attrs_end_positions(content: &str) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut from = 0;
    while let Some(offset) = content[from..].find("-->") {
        let at = from + offset;
        if ends_attrs(content, at) {
            positions.push(at);
        }
        from = at + 3;
    }
    positions
}

/// `at`の`-->`が、属性の終わりになりうるか（`}`・1つ以上の空白・`/`
/// （無くてよい）の直後か）
fn ends_attrs(content: &str, at: usize) -> bool {
    let bytes = content.as_bytes();
    let mut i = at;
    if i > 0 && bytes[i - 1] == b'/' {
        i -= 1;
    }
    let spaces_end = i;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    i < spaces_end && i > 0 && bytes[i - 1] == b'}'
}

/// 属性の付いた開始の区切り（`wp:name {`）で始まるか。`{`が名前のすぐ後に
/// あるものだけ（ほかの所にある`{`は属性ではない、#910）
fn looks_like_opener_with_attrs(body: &str) -> bool {
    let body = body.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let Some(rest) = body.strip_prefix("wp:") else {
        return false;
    };
    let rest = rest.trim_start_matches(|c: char| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '/')
    });
    let attrs = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
    attrs.len() < rest.len() && attrs.starts_with('{')
}

/// ブロックの入れ子の深さの上限。これより深い本文は読まない（読むのに
/// 時間のかかる本文を断る）
pub(super) const MAX_BLOCK_DEPTH: usize = 64;

/// 本文をブロックの並びにする。区切りがそろっていなければ（閉じていない・
/// 名前の違う閉じ・開いていない閉じ）、どこが読めないかを返す。区切りの外の
/// 空白でない文字は`core/freeform`のブロックにする
pub(super) fn parse_blocks(content: &str) -> Result<Vec<Block>, String> {
    let mut top = Vec::new();
    let mut stack: Vec<Block> = Vec::new();
    let mut last_top_end = 0;
    let freeform = |top: &mut Vec<Block>, from: usize, to: usize| {
        let text = &content[from..to];
        let trimmed_start = text.len() - text.trim_start().len();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let start = from + trimmed_start;
            top.push(Block {
                name: "core/freeform".to_string(),
                attrs: serde_json::json!({}),
                start,
                end: start + trimmed.len(),
                inner: Vec::new(),
            });
        }
    };
    for delimiter in delimiters(content) {
        if stack.is_empty() {
            freeform(&mut top, last_top_end, delimiter.start);
        }
        if delimiter.closer {
            let Some(mut block) = stack.pop() else {
                return Err(format!(
                    "the closing comment of {} at byte {} has no opening comment",
                    delimiter.name, delimiter.start
                ));
            };
            if block.name != delimiter.name {
                return Err(format!(
                    "the block {} opened at byte {} is closed by {} at byte {}",
                    block.name, block.start, delimiter.name, delimiter.start
                ));
            }
            block.end = delimiter.end;
            match stack.last_mut() {
                Some(parent) => parent.inner.push(block),
                None => {
                    last_top_end = block.end;
                    top.push(block);
                }
            }
            continue;
        }
        let block = Block {
            name: delimiter.name,
            attrs: delimiter.attrs,
            start: delimiter.start,
            end: delimiter.end,
            inner: Vec::new(),
        };
        if delimiter.void {
            match stack.last_mut() {
                Some(parent) => parent.inner.push(block),
                None => {
                    last_top_end = block.end;
                    top.push(block);
                }
            }
        } else {
            if stack.len() >= MAX_BLOCK_DEPTH {
                return Err(format!(
                    "the blocks are nested more than {MAX_BLOCK_DEPTH} deep at byte {}",
                    block.start
                ));
            }
            stack.push(block);
        }
    }
    if let Some(open) = stack.last() {
        return Err(format!(
            "the block {} opened at byte {} is not closed",
            open.name, open.start
        ));
    }
    freeform(&mut top, last_top_end, content.len());
    Ok(top)
}

/// ブロックの番号（`3`・`3.2`）を、0から数える位置の並びにする
pub(super) fn parse_block_path(value: &serde_json::Value) -> Result<Vec<usize>, McpError> {
    let text = match value {
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.trim().to_string(),
        _ => {
            return Err(McpError::InvalidParams(
                "block must be a block number such as 3 or \"3.2\"".to_string(),
            ))
        }
    };
    text.split('.')
        .map(|part| {
            part.parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
                .map(|n| n - 1)
                .ok_or_else(|| {
                    McpError::InvalidParams(format!(
                        "block must be a block number such as 3 or \"3.2\" (from get_post with format 'blocks'), not '{text}'"
                    ))
                })
        })
        .collect()
}

/// 番号のブロックと、それが入っている段の深さ（一番上は1）
pub(super) fn find_block<'b>(blocks: &'b [Block], path: &[usize]) -> Option<&'b Block> {
    let (first, rest) = path.split_first()?;
    let block = blocks.get(*first)?;
    if rest.is_empty() {
        Some(block)
    } else {
        find_block(&block.inner, rest)
    }
}

fn path_label(path: &[usize]) -> String {
    path.iter()
        .map(|i| (i + 1).to_string())
        .collect::<Vec<_>>()
        .join(".")
}

/// ブロックの一覧の行（番号・名前・属性・中身の始め）
fn block_lines(content: &str, blocks: &[Block], prefix: &[usize], lines: &mut Vec<String>) {
    for (i, block) in blocks.iter().enumerate() {
        let mut path = prefix.to_vec();
        path.push(i);
        let attrs = match block.attrs.as_object() {
            Some(attrs) if !attrs.is_empty() => {
                format!(
                    " {}",
                    truncate_chars_with_ellipsis(&block.attrs.to_string(), 100)
                )
            }
            _ => String::new(),
        };
        let inner = if block.inner.is_empty() {
            String::new()
        } else {
            format!(" ({} inner blocks)", block.inner.len())
        };
        // 中のブロックの文字は、それぞれの行に出すので、このブロック自身の
        // 部分だけを見る
        let mut own = String::new();
        let mut at = block.start;
        for inner in &block.inner {
            own.push_str(&content[at..inner.start]);
            own.push(' ');
            at = inner.end;
        }
        own.push_str(&content[at..block.end]);
        let text = html_to_plain_text(&own);
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let preview = if text.is_empty() {
            String::new()
        } else {
            format!(": {}", truncate_chars_with_ellipsis(&text, 80))
        };
        lines.push(format!(
            "{}{} {}{}{}{}",
            "  ".repeat(prefix.len()),
            path_label(&path),
            block.name,
            attrs,
            inner,
            preview
        ));
        block_lines(content, &block.inner, &path, lines);
    }
}

/// `update_post_block`の`action`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockAction {
    Replace,
    InsertBefore,
    InsertAfter,
    Delete,
}

impl BlockAction {
    pub(super) fn parse(args: &HashMap<String, serde_json::Value>) -> Result<Self, McpError> {
        match args.get("action") {
            None | Some(serde_json::Value::Null) => Ok(Self::Replace),
            Some(serde_json::Value::String(action)) => match action.as_str() {
                "replace" => Ok(Self::Replace),
                "insert_before" => Ok(Self::InsertBefore),
                "insert_after" => Ok(Self::InsertAfter),
                "delete" => Ok(Self::Delete),
                other => Err(McpError::InvalidParams(format!(
                    "action must be 'replace', 'insert_before', 'insert_after' or 'delete', not '{other}'"
                ))),
            },
            Some(_) => Err(McpError::InvalidParams(
                "action must be a string".to_string(),
            )),
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Replace => "Replaced",
            Self::InsertBefore => "Inserted new blocks before",
            Self::InsertAfter => "Inserted new blocks after",
            Self::Delete => "Deleted",
        }
    }
}

/// 差し込むブロックを確かめる。区切りがそろい、区切りの外に文字が無いこと
/// （区切りの無いHTMLは、エディターでクラシックのブロックになる）
pub(super) fn check_new_blocks(content: &str) -> Result<(), McpError> {
    let blocks = parse_blocks(content)
        .map_err(|e| McpError::InvalidParams(format!("content is not valid block markup: {e}")))?;
    if blocks.is_empty() {
        return Err(McpError::InvalidParams("content has no blocks".to_string()));
    }
    if blocks.iter().any(|block| block.name == "core/freeform") {
        return Err(McpError::InvalidParams(
            "content has text outside block comments: wrap each block in <!-- wp:name --> ... <!-- /wp:name -->, or pass Markdown with content_format 'markdown'".to_string(),
        ));
    }
    Ok(())
}

/// 本文の、1つのブロックを書き換えた結果。ほかの部分は変えない
pub(super) fn splice_block(
    content: &str,
    block: &Block,
    depth: usize,
    action: BlockAction,
    new_blocks: &str,
) -> String {
    // 一番上の段のブロックの間は空行。入れ子（リストの項目等）は詰める
    let separator = if depth == 1 { "\n\n" } else { "" };
    match action {
        BlockAction::Replace => format!(
            "{}{}{}",
            &content[..block.start],
            new_blocks,
            &content[block.end..]
        ),
        BlockAction::InsertBefore => format!(
            "{}{}{}{}",
            &content[..block.start],
            new_blocks,
            separator,
            &content[block.start..]
        ),
        BlockAction::InsertAfter => format!(
            "{}{}{}{}",
            &content[..block.end],
            separator,
            new_blocks,
            &content[block.end..]
        ),
        // 入れ子のブロックは、そのブロックだけを消す。前後の空白は、親の
        // HTMLの一部かもしれない（PR #874のレビュー）
        BlockAction::Delete if depth > 1 => {
            format!("{}{}", &content[..block.start], &content[block.end..])
        }
        BlockAction::Delete => {
            // 後ろの空白（ブロックの間の空行）も消す
            let after = &content[block.end..];
            let rest = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let before = &content[..block.start];
            if before.trim_end().is_empty() {
                // 先頭のブロックなら、前の空白は残さない
                format!("{}{}", before.trim_end(), rest)
            } else {
                format!("{}{}", before, rest)
            }
        }
    }
}

/// 記事の版。`modified`は秒までしか無く、同じ秒の保存を見分けられない
/// ため、本文の原文のハッシュを足す（PR #874のレビュー）
pub(super) fn content_version(modified: Option<&str>, source: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(source.as_bytes());
    let hex: String = hash[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}#{}", modified.unwrap_or("unknown"), hex)
}

/// 記事の原文をブロックの並びにする。ブロックが1つも無い（クラシック
/// エディターの）記事は、ブロックの道具で扱わない
fn parse_post_blocks(
    source: &str,
    post_type: &str,
    post_id: u64,
    instead: &str,
) -> Result<Vec<Block>, McpError> {
    let blocks = parse_blocks(source).map_err(|e| {
        McpError::ExternalApi(format!(
            "the content of {post_type} {post_id} cannot be read as blocks ({e}); use {instead} instead"
        ))
    })?;
    if !blocks.iter().any(|block| block.name != "core/freeform") {
        return Err(McpError::InvalidParams(format!(
            "{post_type} {post_id} has no blocks (it was written in the classic editor or as plain HTML); use {instead} instead"
        )));
    }
    Ok(blocks)
}

/// 差し込むブロックを、入る場所に合わせる。リスト（`core/list`）の中には
/// 項目（`core/list-item`）だけが入る。Markdownのリストを1つ渡されたら、
/// その項目を差し込む。項目は、リストの外には入れない（PR #874のレビュー）
fn fit_to_parent(parent: Option<&Block>, new_blocks: &str) -> Result<String, McpError> {
    let blocks = parse_blocks(new_blocks)
        .map_err(|e| McpError::InvalidParams(format!("content is not valid block markup: {e}")))?;
    let all_items = |blocks: &[Block]| blocks.iter().all(|b| b.name == "core/list-item");
    match parent {
        Some(parent) if parent.name == "core/list" => {
            if all_items(&blocks) {
                return Ok(new_blocks.to_string());
            }
            if let [list] = blocks.as_slice() {
                if list.name == "core/list" && !list.inner.is_empty() && all_items(&list.inner) {
                    return Ok(list
                        .inner
                        .iter()
                        .map(|item| &new_blocks[item.start..item.end])
                        .collect());
                }
            }
            Err(McpError::InvalidParams(
                "this block is in a list (core/list), so content must be list items (core/list-item blocks, or a Markdown list)".to_string(),
            ))
        }
        _ if blocks.iter().any(|b| b.name == "core/list-item") => Err(McpError::InvalidParams(
            "list items (core/list-item) can only be put in a list (core/list)".to_string(),
        )),
        _ => Ok(new_blocks.to_string()),
    }
}

impl WordPressHandler {
    /// 記事を、本文の原文（`context=edit`）とともに読む（#812）
    pub(super) async fn read_post_source(
        &self,
        post_id: u64,
        post_type: &str,
    ) -> Result<(WordPressPost, String), McpError> {
        let post = self.get_post(post_id, post_type, true).await?;
        let raw = post
            .content
            .as_ref()
            .and_then(|content| content.raw.clone())
            .ok_or_else(|| {
                McpError::ExternalApi(format!(
                    "WordPress did not return the content of {post_type} {post_id} as source: the block tools need credentials with edit permission, and a post type with the editor"
                ))
            })?;
        Ok((post, raw))
    }

    /// `get_post_blocks`の結果の文（#812）
    pub(super) async fn post_blocks_text(
        &self,
        post_id: u64,
        post_type: &str,
        path: Option<Vec<usize>>,
    ) -> Result<String, McpError> {
        let (post, source) = self.read_post_source(post_id, post_type).await?;
        let blocks = parse_post_blocks(&source, post_type, post_id, "get_post and update_post")?;
        let version = content_version(post.modified.as_deref(), &source);
        if let Some(path) = path {
            let block = find_block(&blocks, &path).ok_or_else(|| {
                McpError::InvalidParams(format!(
                    "{post_type} {post_id} has no block {} (it has {} top-level blocks)",
                    path_label(&path),
                    blocks.len()
                ))
            })?;
            let attrs = match block.attrs.as_object() {
                Some(attrs) if !attrs.is_empty() => format!(" {}", block.attrs),
                _ => String::new(),
            };
            return Ok(format!(
                "Block {} of {} {} (version {}): {}{}\nSource:\n{}",
                path_label(&path),
                post_type,
                post_id,
                version,
                block.name,
                attrs,
                &source[block.start..block.end]
            ));
        }
        let mut lines = Vec::new();
        block_lines(&source, &blocks, &[], &mut lines);
        Ok(format!(
            "{} {} (version {}) has {} top-level blocks. Read one in full with block, and pass version to update_post_block:\n{}",
            post_type,
            post_id,
            version,
            blocks.len(),
            lines.join("\n")
        ))
    }

    /// ブロックを1つ差し替える・足す・消す（#812）。読んだ時点から記事が
    /// 変わっていたら（版が違う）、書き換えない。確かめてから保存するまでの
    /// 間の保存は防げない（WordPressのREST APIに、版を条件にした保存が無い）
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn update_post_block(
        &self,
        post_id: u64,
        post_type: &str,
        path: &[usize],
        action: BlockAction,
        new_blocks: Option<&str>,
        expected_version: &str,
    ) -> Result<String, McpError> {
        let (post, source) = self.read_post_source(post_id, post_type).await?;
        let version = content_version(post.modified.as_deref(), &source);
        if version != expected_version.trim() {
            return Err(McpError::InvalidParams(format!(
                "{post_type} {post_id} was changed after it was read (version is now {version}, not {}): read it again with get_post (format 'blocks'), then update the block",
                expected_version.trim()
            )));
        }
        let blocks = parse_post_blocks(&source, post_type, post_id, "update_post")?;
        let block = find_block(&blocks, path).ok_or_else(|| {
            McpError::InvalidParams(format!(
                "{post_type} {post_id} has no block {} (it has {} top-level blocks)",
                path_label(path),
                blocks.len()
            ))
        })?;
        let new_blocks = match new_blocks {
            Some(new_blocks) => {
                let parent = path
                    .split_last()
                    .and_then(|(_, parent)| find_block(&blocks, parent));
                fit_to_parent(parent, new_blocks)?
            }
            None => String::new(),
        };
        let updated = splice_block(&source, block, path.len(), action, &new_blocks);
        // 書き換えた本文も、ブロックとして読めること
        parse_blocks(&updated).map_err(|e| {
            McpError::InvalidParams(format!(
                "the content would not be valid block markup after this change ({e}); nothing was changed"
            ))
        })?;

        let endpoint = self.post_type_endpoint(post_type).await?;
        // 更新の応答は、WordPressが編集用（原文を含む）で返す
        let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);
        let mut request = self
            .client
            .post(&url)
            .json(&serde_json::json!({"content": updated}));
        if let (Some(username), Some(password)) = (&self.username, &self.password) {
            request = request.basic_auth(username, Some(password));
        }
        info!(
            "Updating block {} of WordPress {} {}",
            path_label(path),
            post_type,
            post_id
        );
        // 再送しない。再送を待つ間にほかの人が保存した内容を、読んだ時点の
        // 内容で上書きしないように（PR #874のレビュー）
        let saved: WordPressPost = self.execute_request_once(request).await?;
        let saved_source = saved.content.as_ref().and_then(|c| c.raw.as_deref());
        // WordPressが保存の時に本文を直した（権限の無いHTMLを除く等）なら、
        // そう伝える
        let note = match saved_source {
            Some(saved_source) if saved_source != updated => {
                " WordPress changed the content when saving it (for example, it removed HTML that this account may not use), so the saved content differs from what was sent; check it with get_post (format 'blocks')."
            }
            _ => "",
        };
        let new_version =
            content_version(saved.modified.as_deref(), saved_source.unwrap_or(&updated));
        // ブロックの数は、保存された原文から数える（#910）。原文が無いか、
        // 読めなければ、数を書かない
        let count = match saved_source.map(parse_blocks) {
            Some(Ok(blocks)) => format!("It now has {} top-level blocks, and its", blocks.len()),
            _ => "Its".to_string(),
        };
        Ok(format!(
            "{} block {} of {} {} ({}). Status: {}. {} version is {}: pass it to the next update_post_block. Block numbers after this block may have changed, so read them again with get_post (format 'blocks').{}",
            action.done(),
            path_label(path),
            post_type,
            post_id,
            block.name,
            saved.status,
            count,
            new_version,
            note
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTENT: &str = "<!-- wp:paragraph -->\n<p>一つ目</p>\n<!-- /wp:paragraph -->\n\n<!-- wp:heading {\"level\":3} -->\n<h3 class=\"wp-block-heading\">見出し</h3>\n<!-- /wp:heading -->\n\n<!-- wp:list -->\n<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li>a</li>\n<!-- /wp:list-item --><!-- wp:list-item -->\n<li>b</li>\n<!-- /wp:list-item --></ul>\n<!-- /wp:list -->\n\n<!-- wp:separator /-->\n\n<!-- wp:my-plugin/box {\"color\":\"red\"} -->\n<div>箱</div>\n<!-- /wp:my-plugin/box -->";

    #[test]
    fn test_parse_blocks_like_wordpress() {
        let blocks = parse_blocks(CONTENT).unwrap();
        let names: Vec<&str> = blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "core/paragraph",
                "core/heading",
                "core/list",
                "core/separator",
                "my-plugin/box"
            ]
        );
        assert_eq!(blocks[1].attrs, serde_json::json!({"level": 3}));
        assert_eq!(blocks[2].inner.len(), 2);
        assert_eq!(blocks[2].inner[1].name, "core/list-item");
        assert_eq!(
            &CONTENT[blocks[2].inner[1].start..blocks[2].inner[1].end],
            "<!-- wp:list-item -->\n<li>b</li>\n<!-- /wp:list-item -->"
        );
        assert_eq!(
            &CONTENT[blocks[3].start..blocks[3].end],
            "<!-- wp:separator /-->"
        );
        assert_eq!(blocks[4].attrs, serde_json::json!({"color": "red"}));
    }

    /// 区切りでない`<!--`の後ろの区切りも読む（#910）
    #[test]
    fn test_delimiters_after_a_failed_candidate() {
        let names = |content: &str| -> Vec<String> {
            delimiters(content).into_iter().map(|d| d.name).collect()
        };
        assert_eq!(
            names("<script>const s = \"<!--\";</script><!-- wp:paragraph --><p>a</p><!-- /wp:paragraph -->"),
            ["core/paragraph", "core/paragraph"]
        );
        assert_eq!(
            names("<!-- wp:x bad{ <!-- wp:separator /-->"),
            ["core/separator"]
        );
        assert!(names("<!-- wp:x bad{\"a\":1} -->").is_empty());
        // 属性の中の`-->`・`<!--`は、今までどおり属性の一部
        assert_eq!(
            names(r#"<!-- wp:a {"t":"x --> <!-- wp:b /-->"} /--><!-- wp:c /-->"#),
            ["core/a", "core/c"]
        );
    }

    /// 区切りでないものが多く並んでも、読む時間は長さに比例する（#910）
    #[test]
    fn test_delimiters_do_not_rescan_the_same_text() {
        const COUNT: usize = 200_000;
        let spaces = " ".repeat(COUNT);
        for opener in [
            "<!--",
            "<!-- wp:x ",
            "<!-- wp:x bad{ ",
            "<!-- wp:x / ",
            "<!-- wp:x { ",
        ] {
            for tail in [format!("{spaces}-->"), format!("}}{spaces}-->")] {
                let content = format!("{}{tail}", opener.repeat(COUNT));
                let started = std::time::Instant::now();
                delimiters(&content);
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(20),
                    "{opener}"
                );
            }
        }
    }

    /// 区切りでないコメント、区切りの外の文字、そろわない区切り
    #[test]
    fn test_parse_blocks_edge_cases() {
        // 空白の無いもの・大文字の名前は、区切りではない
        let blocks =
            parse_blocks("<!--wp:paragraph --><!-- wp:Para --><!-- wp:paragraph-->").unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].name, "core/freeform");
        // ふつうのHTMLのコメントは、ブロックの中身
        let blocks =
            parse_blocks("<p>前</p>\n\n<!-- wp:html -->\n<!-- note -->\n<!-- /wp:html -->\n")
                .unwrap();
        assert_eq!(
            blocks.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["core/freeform", "core/html"]
        );
        assert_eq!(blocks[0].end, "<p>前</p>".len());
        // 読めない属性は、無いものとして扱う
        let blocks = parse_blocks("<!-- wp:x {bad} /-->").unwrap();
        assert_eq!(blocks[0].attrs, serde_json::json!({}));
        // 属性の文字列の中の`-->`で、区切りを切らない（PR #874のレビュー）
        let content = "<!-- wp:x {\"a\":\"1-->2\"} -->\n<p>x</p>\n<!-- /wp:x -->";
        let blocks = parse_blocks(content).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].attrs, serde_json::json!({"a": "1-->2"}));
        assert_eq!(blocks[0].end, content.len());
        // `-->`がいくつあっても読む（PR #874のレビュー）
        let many = format!(
            "<!-- wp:x {{\"a\":\"{}\"}} -->
<p>x</p>
<!-- /wp:x -->",
            "-->".repeat(40)
        );
        let blocks = parse_blocks(&many).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].attrs["a"], "-->".repeat(40));
        // `/-->`で閉じるブロックも
        let void = "<!-- wp:x {\"a\":\"-->\"} /-->";
        let blocks = parse_blocks(void).unwrap();
        assert_eq!((blocks.len(), blocks[0].end), (1, void.len()));
        // 深すぎる入れ子は読まない
        let deep = format!(
            "{}{}",
            "<!-- wp:group -->".repeat(MAX_BLOCK_DEPTH + 1),
            "<!-- /wp:group -->".repeat(MAX_BLOCK_DEPTH + 1)
        );
        assert!(parse_blocks(&deep)
            .unwrap_err()
            .contains("nested more than"));
        for (content, message) in [
            ("<!-- wp:a -->x", "core/a opened at byte 0 is not closed"),
            ("x<!-- /wp:a -->", "closing comment of core/a at byte 1"),
            ("<!-- wp:a --><!-- /wp:b -->", "is closed by core/b"),
        ] {
            let error = parse_blocks(content).unwrap_err();
            assert!(error.contains(message), "{content}: {error}");
        }
    }

    #[test]
    fn test_block_path_and_splice() {
        assert_eq!(parse_block_path(&serde_json::json!(3)).unwrap(), vec![2]);
        assert_eq!(
            parse_block_path(&serde_json::json!("3.2")).unwrap(),
            vec![2, 1]
        );
        for bad in [
            serde_json::json!("0"),
            serde_json::json!("a"),
            serde_json::json!(true),
        ] {
            assert!(parse_block_path(&bad).is_err(), "{bad}");
        }

        let blocks = parse_blocks(CONTENT).unwrap();
        let new = "<!-- wp:paragraph -->\n<p>新</p>\n<!-- /wp:paragraph -->";
        let replaced = splice_block(CONTENT, &blocks[0], 1, BlockAction::Replace, new);
        assert!(replaced.starts_with(&format!("{new}\n\n<!-- wp:heading")));
        // ほかの部分は変えない
        assert_eq!(&replaced[new.len()..], &CONTENT[blocks[0].end..]);

        let inserted = splice_block(CONTENT, &blocks[1], 1, BlockAction::InsertAfter, new);
        assert!(inserted.contains(&format!(
            "<!-- /wp:heading -->\n\n{new}\n\n<!-- wp:list -->"
        )));

        let item = "<!-- wp:list-item -->\n<li>new</li>\n<!-- /wp:list-item -->";
        let inserted = splice_block(
            CONTENT,
            &blocks[2].inner[0],
            2,
            BlockAction::InsertBefore,
            item,
        );
        assert!(inserted.contains(&format!(
            "<ul class=\"wp-block-list\">{item}<!-- wp:list-item -->\n<li>a</li>"
        )));
        assert_eq!(parse_blocks(&inserted).unwrap()[2].inner.len(), 3);

        // 入れ子のブロックは、そのブロックだけを消す
        let deleted = splice_block(CONTENT, &blocks[2].inner[0], 2, BlockAction::Delete, "");
        assert!(deleted.contains("<ul class=\"wp-block-list\"><!-- wp:list-item -->\n<li>b</li>"));

        let deleted = splice_block(CONTENT, &blocks[0], 1, BlockAction::Delete, "");
        assert!(deleted.starts_with("<!-- wp:heading"));
        let deleted = splice_block(CONTENT, &blocks[3], 1, BlockAction::Delete, "");
        assert!(deleted.contains("<!-- /wp:list -->\n\n<!-- wp:my-plugin/box"));
        assert_eq!(parse_blocks(&deleted).unwrap().len(), 4);

        assert!(check_new_blocks(new).is_ok());
        assert!(check_new_blocks("<p>x</p>").is_err());
        assert!(check_new_blocks("<!-- wp:paragraph --><p>x</p>").is_err());
        assert!(check_new_blocks(" ").is_err());
    }

    fn post_with_content(raw: &str, modified: &str) -> String {
        serde_json::json!({
            "id": 7,
            "status": "publish",
            "type": "post",
            "modified": modified,
            "title": {"raw": "題", "rendered": "題"},
            "content": {"raw": raw, "rendered": ""}
        })
        .to_string()
    }

    fn version_of(raw: &str, modified: &str) -> String {
        content_version(Some(modified), raw)
    }

    #[tokio::test]
    async fn test_get_post_blocks_lists_and_reads_one() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts/7",
            "200 OK",
            post_with_content(CONTENT, "2026-11-20T10:00:00"),
        )])
        .await;
        let version = version_of(CONTENT, "2026-11-20T10:00:00");
        assert!(version.starts_with("2026-11-20T10:00:00#"), "{version}");
        assert_eq!(version.len(), "2026-11-20T10:00:00#".len() + 12);
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "blocks", "post_id": 7}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert_eq!(
            text,
            format!("post 7 (version {version}) has 5 top-level blocks. Read one in full with block, and pass version to update_post_block:\n\
             1 core/paragraph: 一つ目\n\
             2 core/heading {{\"level\":3}}: 見出し\n\
             3 core/list (2 inner blocks)\n\
             \x20 3.1 core/list-item: a\n\
             \x20 3.2 core/list-item: b\n\
             4 core/separator\n\
             5 my-plugin/box {{\"color\":\"red\"}}: 箱")
        );
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "blocks", "post_id": 7, "block": "3.2"}),
        )
        .await
        .unwrap();
        assert_eq!(
            tool_text(&result),
            format!("Block 3.2 of post 7 (version {version}): core/list-item\nSource:\n<!-- wp:list-item -->\n<li>b</li>\n<!-- /wp:list-item -->")
        );
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "blocks", "post_id": 7, "block": 9}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "post 7 has no block 9 (it has 5 top-level blocks)"),
            "{:?}",
            result
        );
    }

    /// クラシックエディターの記事・原文の無い記事は、ブロックの道具で扱わない
    #[tokio::test]
    async fn test_get_post_blocks_refuses_classic_and_rendered_content() {
        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts/7",
            "200 OK",
            post_with_content("<p>classic</p>", "2026-11-20T10:00:00"),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "blocks", "post_id": 7}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("has no blocks (it was written in the classic editor")),
            "{:?}",
            result
        );

        let base = spawn_routing_server(vec![(
            "/wp-json/wp/v2/posts/7",
            "200 OK",
            post_json_with("publish", "2026-11-20T10:00:00"),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "get_post",
            serde_json::json!({"format": "blocks", "post_id": 7}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::ExternalApi(ref msg)) if msg.contains("need credentials with edit permission")),
            "{:?}",
            result
        );
    }

    /// 差し替え: 読んだ時点の`modified`と同じときだけ、1つのブロックだけを
    /// 書き換えて送る。Markdownも受ける
    #[tokio::test]
    async fn test_update_post_block_sends_only_the_changed_block() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_with_content(CONTENT, "2026-11-20T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post_block",
            serde_json::json!({
                "post_id": 7,
                "block": 2,
                "content": "## 新しい見出し",
                "content_format": "markdown",
                "version": version_of(CONTENT, "2026-11-20T10:00:00")
            }),
        )
        .await
        .unwrap();
        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 2, "{:?}", bodies);
        let sent: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        let blocks = parse_blocks(CONTENT).unwrap();
        let expected = format!(
            "{}<!-- wp:heading -->\n<h2 class=\"wp-block-heading\">新しい見出し</h2>\n<!-- /wp:heading -->{}",
            &CONTENT[..blocks[1].start],
            &CONTENT[blocks[1].end..]
        );
        assert_eq!(sent, serde_json::json!({"content": expected}));
        // 試しのサーバーは、送った本文と違う本文を返すので、WordPressが
        // 直したと伝える
        let text = tool_text(&result);
        assert!(
            text.starts_with(&format!("Replaced block 2 of post 7 (core/heading). Status: publish. It now has 5 top-level blocks, and its version is {}", version_of(CONTENT, "2026-11-20T10:00:00"))),
            "{text}"
        );
        assert!(
            text.ends_with("check it with get_post (format 'blocks')."),
            "{text}"
        );
    }

    /// ブロックの数は、送った本文ではなく、保存された本文から数える（#910）
    #[tokio::test]
    async fn test_update_post_block_counts_the_saved_blocks() {
        let (base_url, _) =
            spawn_body_capturing_server(post_with_content(CONTENT, "2026-11-20T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        // 消したブロックが、保存された本文には残っている（応答は5個のまま）
        let result = call_tool_with(
            &handler,
            "update_post_block",
            serde_json::json!({
                "post_id": 7,
                "block": 1,
                "action": "delete",
                "version": version_of(CONTENT, "2026-11-20T10:00:00")
            }),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(text.contains("It now has 5 top-level blocks"), "{text}");
    }

    /// 読んだ後に変わっていたら、書き換えない
    #[tokio::test]
    async fn test_update_post_block_refuses_when_changed() {
        let (base_url, captured) =
            spawn_body_capturing_server(post_with_content(CONTENT, "2026-11-21T08:00:00")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post_block",
            serde_json::json!({
                "post_id": 7,
                "block": 1,
                "action": "delete",
                "version": version_of(CONTENT, "2026-11-20T10:00:00")
            }),
        )
        .await;
        let now = version_of(CONTENT, "2026-11-21T08:00:00");
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(&format!("was changed after it was read (version is now {now}, not "))),
            "{:?}",
            result
        );
        assert_eq!(captured.lock().await.len(), 1);

        // 同じ秒に本文だけが変わっても、版が違う（PR #874のレビュー）
        assert_ne!(
            version_of(CONTENT, "2026-11-20T10:00:00"),
            version_of(&format!("{CONTENT} "), "2026-11-20T10:00:00")
        );
    }

    /// クラシックエディターの記事は、書き換えない。リストの中には項目だけを
    /// 入れる。429でも再送しない（PR #874のレビュー）
    #[tokio::test]
    async fn test_update_post_block_refuses_classic_posts_and_wrong_blocks() {
        let classic = "<p>classic</p>";
        let (base_url, captured) =
            spawn_body_capturing_server(post_with_content(classic, "2026-11-20T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "update_post_block",
            serde_json::json!({
                "post_id": 7,
                "block": 1,
                "content": "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->",
                "version": version_of(classic, "2026-11-20T10:00:00")
            }),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains("has no blocks (it was written in the classic editor")),
            "{:?}",
            result
        );
        assert_eq!(captured.lock().await.len(), 1);

        let (base_url, captured) =
            spawn_body_capturing_server(post_with_content(CONTENT, "2026-11-20T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        let version = version_of(CONTENT, "2026-11-20T10:00:00");
        for (block, content, message) in [
            ("3.1", "## 見出し", "content must be list items"),
            ("1", "- a", ""),
            (
                "1",
                "<!-- wp:list-item --><li>a</li><!-- /wp:list-item -->",
                "can only be put in a list",
            ),
        ] {
            let result = call_tool_with(
                &handler,
                "update_post_block",
                serde_json::json!({
                    "post_id": 7,
                    "block": block,
                    "content": content,
                    "content_format": if content.starts_with('<') { "html" } else { "markdown" },
                    "version": version
                }),
            )
            .await;
            if message.is_empty() {
                assert!(result.is_ok(), "{block}: {result:?}");
            } else {
                assert!(
                    matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                    "{block}: {result:?}"
                );
            }
        }

        // Markdownのリストを1つ渡すと、その項目を差し込む
        let (base_url, captured_list) =
            spawn_body_capturing_server(post_with_content(CONTENT, "2026-11-20T10:00:00")).await;
        let handler = handler_for_local_server(base_url);
        call_tool_with(
            &handler,
            "update_post_block",
            serde_json::json!({
                "post_id": 7,
                "block": "3.2",
                "action": "insert_after",
                "content": "- c",
                "content_format": "markdown",
                "version": version
            }),
        )
        .await
        .unwrap();
        let bodies = captured_list.lock().await;
        let sent: serde_json::Value = serde_json::from_str(&bodies[1]).unwrap();
        let sent = sent["content"].as_str().unwrap();
        assert!(
            sent.contains("<li>b</li>\n<!-- /wp:list-item --><!-- wp:list-item -->\n<li>c</li>\n<!-- /wp:list-item --></ul>"),
            "{sent}"
        );
        assert_eq!(parse_blocks(sent).unwrap()[2].inner.len(), 3);
        drop(bodies);
        drop(captured);
    }

    /// `create_post`・`update_post`は、Markdownの本文をブロックに変換して
    /// 送る（#835）
    #[tokio::test]
    async fn test_create_and_update_post_accept_markdown() {
        for (tool, args) in [
            (
                "create_post",
                serde_json::json!({"title": "題", "content": "## 見出し\n\n本文", "content_format": "markdown"}),
            ),
            (
                "update_post",
                serde_json::json!({"post_id": 7, "content": "## 見出し\n\n本文", "content_format": "markdown"}),
            ),
        ] {
            let (base_url, captured) =
                spawn_body_capturing_server(post_with_content("", "2026-11-20T10:00:00")).await;
            let handler = handler_for_local_server(base_url);
            call_tool_with(&handler, tool, args).await.unwrap();
            let bodies = captured.lock().await;
            let sent = bodies
                .iter()
                .filter_map(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                .find(|body| body.get("content").is_some())
                .unwrap_or_else(|| panic!("{tool}: {bodies:?}"));
            assert_eq!(
                sent["content"],
                "<!-- wp:heading -->\n<h2 class=\"wp-block-heading\">見出し</h2>\n<!-- /wp:heading -->\n\n<!-- wp:paragraph -->\n<p>本文</p>\n<!-- /wp:paragraph -->",
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn test_block_tools_check_arguments_and_marks() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        for (name, args, message) in [
            (
                "get_post",
                serde_json::json!({"format": "blocks"}),
                "Missing post_id",
            ),
            (
                "get_post",
                serde_json::json!({"format": "blocks", "post_id": 7, "block": "x"}),
                "block must be a block number",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "version": "m"}),
                "Missing block",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "block": 1}),
                "Missing version",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "block": 1, "version": "m"}),
                "Missing content",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "block": 1, "version": "m", "action": "move"}),
                "action must be",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "block": 1, "version": "m", "content": "<p>x</p>"}),
                "text outside block comments",
            ),
            (
                "update_post_block",
                serde_json::json!({"post_id": 7, "block": 1, "version": "m", "content": "<!-- wp:x -->", "content_format": "markdown"}),
                "cannot be converted to blocks",
            ),
        ] {
            let result = call_tool_with(&handler, name, args.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{name} {args}: {:?}",
                result
            );
        }
        assert_eq!(
            wordpress_tool_annotations("get_post_blocks").read_only_hint,
            Some(true)
        );
        let update = wordpress_tool_annotations("update_post_block");
        assert_eq!(update.read_only_hint, Some(false));
        assert_eq!(update.destructive_hint, Some(true));
        assert_eq!(update.idempotent_hint, Some(false));
        let args: HashMap<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({"post_id": 7, "block": 1})).unwrap();
        for name in ["get_post_blocks", "update_post_block"] {
            assert_eq!(
                extract_target_id(name, &Some(args.clone())),
                Some("7".to_string())
            );
        }
    }
}
