//! 複数の記事の本文の文字列を、一括で置き換える（#837）
//!
//! 既定は確かめるだけ（dry-run）で、置き換える記事と、置き換える箇所の
//! 前後を返し、書き込まない。置き換えるときは、確かめたときに返した記事と
//! 版（`content_version`）を渡し、確かめた後に変わった記事は飛ばす。

use super::*;

/// 1回で置き換える記事の数の上限
pub(super) const MAX_REPLACE_POSTS: usize = 50;
/// 探す文字列の長さの上限（文字数）
const MAX_FIND_CHARS: usize = 200;
/// 置き換える文字列の長さの上限（文字数）
const MAX_REPLACE_CHARS: usize = 10_000;
/// 確かめるときに、1つの記事について返す箇所の数
const SNIPPETS_PER_POST: usize = 3;
/// 箇所の前後に添える文字数
const SNIPPET_CONTEXT_CHARS: usize = 40;
/// 置き換えた本文の大きさの上限（バイト）。短い`find`が多く出る本文を、
/// 長い`replace`で置き換えると、本文がとても大きくなる。作る前に見積もり、
/// 超える記事は置き換えない（PR #878のレビュー）
const MAX_REPLACED_BYTES: usize = 8 * 1024 * 1024;

/// 探す文字列と置き換える文字列。正規表現は使わない（行き過ぎた置き換えを
/// 防ぐため。探す文字列は、そのままの文字として探す）
pub(super) struct Replacement {
    find: String,
    replace: String,
    case_sensitive: bool,
    matcher: Regex,
}

impl Replacement {
    pub(super) fn parse(args: &HashMap<String, serde_json::Value>) -> Result<Self, McpError> {
        let invalid = |message: &str| McpError::InvalidParams(message.to_string());
        let find = match args.get("find") {
            Some(serde_json::Value::String(find)) if !find.is_empty() => find.clone(),
            None | Some(serde_json::Value::Null) => return Err(invalid("Missing find")),
            Some(_) => return Err(invalid("find must be a non-empty string")),
        };
        if find.chars().count() > MAX_FIND_CHARS {
            return Err(invalid("find must be at most 200 characters"));
        }
        if find.trim().is_empty() {
            return Err(invalid("find must contain more than spaces"));
        }
        let replace = match args.get("replace") {
            Some(serde_json::Value::String(replace)) => replace.clone(),
            None | Some(serde_json::Value::Null) => {
                return Err(invalid(
                    "Missing replace: give the new text (an empty string removes find)",
                ))
            }
            Some(_) => return Err(invalid("replace must be a string")),
        };
        if replace.chars().count() > MAX_REPLACE_CHARS {
            return Err(invalid("replace must be at most 10,000 characters"));
        }
        let case_sensitive = match args.get("case_sensitive") {
            None | Some(serde_json::Value::Null) => true,
            Some(serde_json::Value::Bool(value)) => *value,
            Some(_) => return Err(invalid("case_sensitive must be true or false")),
        };
        if case_sensitive && find == replace {
            return Err(invalid(
                "find and replace are the same, so nothing would change",
            ));
        }
        let matcher = regex::RegexBuilder::new(&regex::escape(&find))
            .case_insensitive(!case_sensitive)
            .build()
            .map_err(|e| McpError::InvalidParams(format!("find cannot be searched for: {e}")))?;
        Ok(Self {
            find,
            replace,
            case_sensitive,
            matcher,
        })
    }

    /// 確かめたときと同じ置き換えかを見分ける値。置き換えるときに渡させ、
    /// 確かめた後に探す文字列等を変えて置き換えないようにする
    pub(super) fn plan(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        // 長さを付けて、どこまでが`find`かを1通りに決める（#910）
        for text in [&self.find, &self.replace] {
            hasher.update((text.len() as u64).to_be_bytes());
            hasher.update(text.as_bytes());
        }
        hasher.update([u8::from(self.case_sensitive)]);
        let hash = hasher.finalize();
        hash[..6].iter().map(|b| format!("{b:02x}")).collect()
    }

    /// 本文を置き換える。返すのは、置き換えた本文と、置き換えた数。
    /// 置き換えた本文が大きくなりすぎるとき（`MAX_REPLACED_BYTES`）は、
    /// 作らずに`None`を返す
    pub(super) fn apply(&self, source: &str) -> (Option<String>, usize) {
        // 置き換えた本文の大きさを、一致した部分の実際の長さから求める
        // （大文字・小文字を区別しないと、一致した部分の長さは`find`と違いうる）
        let (count, matched_bytes) = self
            .matcher
            .find_iter(source)
            .fold((0usize, 0usize), |(count, bytes), m| {
                (count + 1, bytes + m.len())
            });
        if count == 0 {
            return (Some(source.to_string()), 0);
        }
        let replaced_len =
            (source.len() - matched_bytes).saturating_add(count.saturating_mul(self.replace.len()));
        if replaced_len > MAX_REPLACED_BYTES {
            return (None, count);
        }
        let replaced = self
            .matcher
            .replace_all(source, regex::NoExpand(&self.replace))
            .into_owned();
        (Some(replaced), count)
    }

    /// `replace`に`find`があるか。あれば、置き換えた記事も、また`find`を含む
    fn replace_contains_find(&self) -> bool {
        self.matcher.is_match(&self.replace)
    }

    /// 置き換える箇所の前後（最初のいくつか）
    fn snippets(&self, source: &str) -> Vec<String> {
        let one_line = |s: &str| s.replace(['\r', '\n', '\t'], " ");
        self.matcher
            .find_iter(source)
            .take(SNIPPETS_PER_POST)
            .map(|m| {
                let before = &source[..m.start()];
                let before_start = before
                    .char_indices()
                    .rev()
                    .nth(SNIPPET_CONTEXT_CHARS - 1)
                    .map_or(0, |(i, _)| i);
                let after = &source[m.end()..];
                let after_end = after
                    .char_indices()
                    .nth(SNIPPET_CONTEXT_CHARS)
                    .map_or(after.len(), |(i, _)| i);
                format!(
                    "{}{}[{} → {}]{}{}",
                    if before_start > 0 { "…" } else { "" },
                    one_line(&before[before_start..]),
                    one_line(m.as_str()),
                    one_line(&self.replace),
                    one_line(&after[..after_end]),
                    if after_end < after.len() { "…" } else { "" }
                )
            })
            .collect()
    }

    /// WordPressの検索（`search`）で、読む記事を絞る語。探す文字列を、
    /// WordPressと同じく、タブ・空白・`"`・`,`・`+`（と改行等の空白）で
    /// 分けた中の、一番長い語。WordPressは`-`で始まる語を除外に使うので、
    /// そうした語は使わない（#909）。`\`のある語も使わない（WordPressは`\`を
    /// 外してから除外の語かを見るので、`\-x`が`x`の除外になる。PR #911の
    /// レビュー）。`%`のある語も使わない（WordPressは`%20`等を外して探す。
    /// PR #911のレビュー）。使える語が無ければ絞らない。本文に
    /// 探す文字列があれば、この語もあるので、記事を取りこぼさない
    fn search_hint(&self) -> Option<String> {
        self.find
            .split(|c: char| matches!(c, '\t' | ' ' | '"' | ',' | '+') || c.is_whitespace())
            // WordPressは語の両端の`'`を外してから、除外の語かを見る
            .map(|word| word.trim_matches('\''))
            .filter(|word| {
                !word.is_empty() && !word.starts_with('-') && !word.contains(['\\', '%'])
            })
            .max_by_key(|word| word.chars().count())
            .map(str::to_string)
    }
}

/// ブロックの入れ子の深さ・名前・属性の名前を、入れ子も含めて順に並べる。
/// WordPressは、読めない属性（JSON）を無いものとして扱うので、属性の名前も
/// 比べる。深さも比べるのは、並びは同じでも親子が変わることがあるため（#910）
fn block_shapes(blocks: &[Block], depth: usize, shapes: &mut Vec<(usize, String, Vec<String>)>) {
    for block in blocks {
        let mut keys: Vec<String> = block
            .attrs
            .as_object()
            .map(|attrs| attrs.keys().cloned().collect())
            .unwrap_or_default();
        keys.sort();
        shapes.push((depth, block.name.clone(), keys));
        block_shapes(&block.inner, depth + 1, shapes);
    }
}

/// 置き換えた本文が、ブロックの区切りを壊さないか。置き換える前にブロックと
/// して読めた本文は、置き換えた後も、同じ並びのブロック（同じ名前と属性の
/// 名前）として読めること（ブロックの属性の中の文字列を置き換えて、JSONを
/// 壊すこと等を防ぐ）
fn breaks_blocks(source: &str, replaced: &str) -> bool {
    let Ok(before) = parse_blocks(source) else {
        return false;
    };
    let Ok(after) = parse_blocks(replaced) else {
        return true;
    };
    let (mut shapes_before, mut shapes_after) = (Vec::new(), Vec::new());
    block_shapes(&before, 0, &mut shapes_before);
    block_shapes(&after, 0, &mut shapes_after);
    shapes_before != shapes_after
}

/// `replace_in_posts`の`targets`。確かめたときに返した記事のIDと版
pub(super) fn replace_targets_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<Vec<(u64, String)>, McpError> {
    let invalid = |message: String| McpError::InvalidParams(message);
    let Some(serde_json::Value::Array(values)) = args.get("targets") else {
        return Err(invalid(
            "Missing targets: pass the targets that the dry run (apply false) returned".to_string(),
        ));
    };
    if values.is_empty() || values.len() > MAX_REPLACE_POSTS {
        return Err(invalid(format!(
            "targets must list 1 to {MAX_REPLACE_POSTS} posts; replace in more posts in several calls"
        )));
    }
    let mut targets: Vec<(u64, String)> = Vec::new();
    for value in values {
        let post_id = value.get("post_id").and_then(positive_integer_id);
        let version = value
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let (Some(post_id), Some(version)) = (post_id, version) else {
            return Err(invalid(
                "each target must be {\"post_id\": <positive integer>, \"version\": \"<version from the dry run>\"}".to_string(),
            ));
        };
        if targets.iter().any(|(id, _)| *id == post_id) {
            return Err(invalid(format!("targets lists post {post_id} twice")));
        }
        targets.push((post_id, version.to_string()));
    }
    Ok(targets)
}

/// 確かめたときに見つかった記事1つ
struct Found {
    id: u64,
    title: String,
    status: String,
    version: String,
    count: usize,
    snippets: Vec<String>,
}

impl WordPressHandler {
    /// 確かめるだけ（dry-run）。書き込まない
    pub(super) async fn replace_in_posts_preview(
        &self,
        replacement: &Replacement,
        post_type: &str,
        mut query: PostListQuery,
    ) -> Result<String, McpError> {
        let endpoint = self.post_type_endpoint(post_type).await?;
        query.search = replacement.search_hint();
        let query_string = query.query_string();
        let separator = if query_string.is_empty() { "" } else { "&" };
        let (items, _total) = self
            .fetch_all_pages::<serde_json::Value>(|page| {
                format!(
                    "{}/wp-json/wp/v2/{}?context=edit&{}{}per_page=100&page={}",
                    self.base_url, endpoint, query_string, separator, page
                )
            })
            .await?;

        let mut found: Vec<Found> = Vec::new();
        let mut unsafe_posts: Vec<u64> = Vec::new();
        let mut too_large: Vec<u64> = Vec::new();
        // 返す上限（MAX_REPLACE_POSTS）を超えた記事は、数だけを数え、題・
        // 箇所を持たない（PR #878のレビュー）
        let (mut more_posts, mut more_places) = (0usize, 0usize);
        for item in &items {
            let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let source = item
                .get("content")
                .and_then(|c| c.get("raw"))
                .and_then(|r| r.as_str())
                .ok_or_else(|| {
                    McpError::ExternalApi(format!(
                        "WordPress did not return the content of {post_type} {id} as source: replace_in_posts needs credentials with edit permission"
                    ))
                })?;
            let (replaced, count) = replacement.apply(source);
            if count == 0 {
                continue;
            }
            let Some(replaced) = replaced else {
                too_large.push(id);
                continue;
            };
            if breaks_blocks(source, &replaced) {
                unsafe_posts.push(id);
                continue;
            }
            if found.len() >= MAX_REPLACE_POSTS {
                more_posts += 1;
                more_places += count;
                continue;
            }
            // 題は原文（`raw`）で。無ければ表示用（`rendered`）
            let title = ["raw", "rendered"]
                .iter()
                .find_map(|key| item.get("title")?.get(key)?.as_str())
                .unwrap_or("")
                .to_string();
            found.push(Found {
                id,
                title,
                status: item
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                version: content_version(item.get("modified").and_then(|v| v.as_str()), source),
                count,
                snippets: replacement.snippets(source),
            });
        }

        let case = if replacement.case_sensitive {
            "case-sensitive"
        } else {
            "ignoring case"
        };
        let mut text = format!(
            "Dry run, nothing was changed. '{}' → '{}' ({}) is in the content of {} of the {} {} checked ({} places).",
            replacement.find,
            replacement.replace,
            case,
            found.len() + more_posts,
            items.len(),
            endpoint,
            found.iter().map(|f| f.count).sum::<usize>() + more_places
        );
        let ids = |ids: &[u64]| {
            ids.iter()
                .map(|id| format!("ID {id}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !unsafe_posts.is_empty() {
            text.push_str(&format!(
                "\nNot replaceable, because the change would break the editor blocks (for example, text inside a block's settings): {}. Change them one by one with get_post (format 'blocks') and update_post_block.",
                ids(&unsafe_posts)
            ));
        }
        if !too_large.is_empty() {
            text.push_str(&format!(
                "\nNot replaceable, because the content would become larger than 8 MB: {}.",
                ids(&too_large)
            ));
        }
        if found.is_empty() {
            return Ok(text);
        }
        for f in &found {
            text.push_str(&format!(
                "\n\nID {}: {} ({}, {} places)",
                f.id,
                truncate_chars_with_ellipsis(&f.title, 100),
                f.status,
                f.count
            ));
            for snippet in &f.snippets {
                text.push_str(&format!("\n  {snippet}"));
            }
            if f.count > f.snippets.len() {
                text.push_str(&format!("\n  ... and {} more", f.count - f.snippets.len()));
            }
        }
        if more_posts > 0 {
            text.push_str(&format!(
                "\n\nOnly the first {MAX_REPLACE_POSTS} of {} posts are listed, and one call replaces in at most {MAX_REPLACE_POSTS}. Replace in these first, then run the dry run again for the rest.",
                found.len() + more_posts
            ));
        }
        // replaceにfindがあると、置き換えた記事も、次の確かめでまた出る。
        // そのまま置き換えると、置き換えが重なる（PR #878のレビュー）
        if replacement.replace_contains_find() {
            text.push_str("\n\nNote: replace contains find, so the posts stay listed after they are replaced. Do not apply a post twice: replacing it again would replace the new text again. Narrow the next dry run (for example with after or before) to the posts not yet replaced.");
        }
        let targets: Vec<serde_json::Value> = found
            .iter()
            .map(|f| serde_json::json!({"post_id": f.id, "version": f.version}))
            .collect();
        text.push_str(&format!(
            "\n\nTo replace, check the places above with the user, then call replace_in_posts again with the same find, replace, case_sensitive and post_type, apply true, plan \"{}\", and targets (remove any post that should not be changed):\n{}",
            replacement.plan(),
            serde_json::Value::Array(targets)
        ));
        Ok(text)
    }

    /// 置き換える。確かめた後に変わった記事は飛ばす。記事ごとに保存する
    /// ので、途中で失敗しても、それまでの記事は置き換わっている。返す
    /// `bool`は、保存に失敗した（保存したか分からない）記事があったか（#909）。
    /// 要求の期限が近づいたら、残りの記事を始めずに止め、それも`true`にする
    /// （#916）
    pub(super) async fn replace_in_posts_apply(
        &self,
        replacement: &Replacement,
        post_type: &str,
        plan: &str,
        targets: &[(u64, String)],
    ) -> Result<(String, bool), McpError> {
        if plan.trim() != replacement.plan() {
            return Err(McpError::InvalidParams(
                "plan does not match find, replace and case_sensitive: pass the same values as in the dry run, or run the dry run again".to_string(),
            ));
        }
        // 型の情報を読む間に期限が来たら、どの記事も始めない（PR #918の
        // レビュー）
        let (endpoint, mut not_tried) =
            match crate::mcp::before_deadline(self.post_type_endpoint(post_type)).await {
                Ok(endpoint) => (endpoint?, &[][..]),
                Err(_) => (String::new(), targets),
            };
        let mut changed: Vec<String> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();
        // 保存の応答が得られなかった記事。WordPressが保存したかは分からない
        let mut unknown: Vec<String> = Vec::new();
        let mut places = 0;
        for (index, (post_id, expected_version)) in targets.iter().enumerate() {
            // 期限の前に止めて、始めなかった記事（#916）
            if !not_tried.is_empty() {
                break;
            }
            if crate::mcp::deadline_is_near() {
                not_tried = &targets[index..];
                break;
            }
            let Ok(read) =
                crate::mcp::before_deadline(self.read_post_source(*post_id, post_type)).await
            else {
                // 読む途中で止めた。まだ何も変えていない
                not_tried = &targets[index..];
                break;
            };
            let (post, source) = match read {
                Ok(read) => read,
                Err(e) => {
                    skipped.push(format!("ID {post_id}: could not be read ({e})"));
                    continue;
                }
            };
            let version = content_version(post.modified.as_deref(), &source);
            if &version != expected_version {
                skipped.push(format!(
                    "ID {post_id}: changed after the dry run (run the dry run again)"
                ));
                continue;
            }
            let (replaced, count) = replacement.apply(&source);
            if count == 0 {
                skipped.push(format!("ID {post_id}: does not contain find"));
                continue;
            }
            let Some(replaced) = replaced else {
                skipped.push(format!(
                    "ID {post_id}: the content would become larger than 8 MB"
                ));
                continue;
            };
            if breaks_blocks(&source, &replaced) {
                skipped.push(format!(
                    "ID {post_id}: the change would break the editor blocks"
                ));
                continue;
            }
            let url = format!("{}/wp-json/wp/v2/{}/{}", self.base_url, endpoint, post_id);
            let mut request = self
                .client
                .post(&url)
                .json(&serde_json::json!({"content": replaced}));
            if let (Some(username), Some(password)) = (&self.username, &self.password) {
                request = request.basic_auth(username, Some(password));
            }
            info!(
                "Replacing text in WordPress {} {} ({} places)",
                post_type, post_id, count
            );
            // 再送しない。再送を待つ間にほかの人が保存した内容を、確かめた
            // 時点の内容で上書きしないように（update_post_blockと同じ）
            let Ok(saved) =
                crate::mcp::before_deadline(self.execute_request_once::<WordPressPost>(request))
                    .await
            else {
                unknown.push(format!("ID {post_id}: {STOPPED_WAITING}"));
                not_tried = &targets[index + 1..];
                break;
            };
            match saved {
                Ok(saved) => {
                    places += count;
                    let adjusted = saved
                        .content
                        .as_ref()
                        .and_then(|c| c.raw.as_deref())
                        .is_some_and(|raw| raw != replaced);
                    changed.push(format!(
                        "ID {post_id} ({count} places){}",
                        if adjusted {
                            "; WordPress changed the content when saving it, check it with get_post"
                        } else {
                            ""
                        }
                    ));
                }
                Err(e) => unknown.push(format!("ID {post_id}: {e}")),
            }
        }
        let mut text = format!(
            "Replaced '{}' with '{}' in {} of {} posts ({} places).",
            replacement.find,
            replacement.replace,
            changed.len(),
            targets.len(),
            places
        );
        if !changed.is_empty() {
            text.push_str(&format!("\nChanged: {}", changed.join(", ")));
            text.push_str("\nTo undo a post, restore its previous revision with get_revisions and restore_revision (if revisions are kept for this post type).");
        }
        if !skipped.is_empty() {
            text.push_str(&format!("\nNot changed:\n{}", skipped.join("\n")));
        }
        // 失敗した保存を「変えていない」に入れない。WordPressが保存したかも
        // しれない（PR #878のレビュー）
        if !unknown.is_empty() {
            text.push_str(&format!(
                "\nSaving failed, so these may or may not have been changed; check them with get_post before trying again:\n{}",
                unknown.join("\n")
            ));
        }
        if !not_tried.is_empty() {
            let rest: Vec<serde_json::Value> = not_tried
                .iter()
                .map(|(id, version)| serde_json::json!({"post_id": id, "version": version}))
                .collect();
            text.push_str(&format!(
                "\n{STOPPED_BEFORE_LIMIT} Not tried: {} posts. To go on, call replace_in_posts again with the same arguments and these targets:\n{}",
                not_tried.len(),
                serde_json::Value::Array(rest)
            ));
        }
        Ok((text, !unknown.is_empty() || !not_tried.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 並びが同じでも、親子が変わる置き換えは断る（#910）
    #[test]
    fn test_breaks_blocks_when_nesting_changes() {
        let source = "<!-- wp:group --><p>a</p><!-- /wp:group --><!-- wp:separator /--><i>x</i>";
        let replaced = "<!-- wp:group --><p>a</p><!-- wp:separator /--><!-- /wp:group --><i>x</i>";
        assert!(breaks_blocks(source, replaced));
        assert!(!breaks_blocks(source, &source.replace("<p>a", "<p>b")));
    }

    /// `find`と`replace`の境目が違えば、`plan`も違う（#910）
    #[test]
    fn test_plan_separates_find_and_replace() {
        let plan = |find: &str, replace: &str| {
            let args: HashMap<String, serde_json::Value> =
                serde_json::from_value(serde_json::json!({"find": find, "replace": replace}))
                    .unwrap();
            Replacement::parse(&args).unwrap().plan()
        };
        assert_ne!(plan("a", "b\0c"), plan("a\0b", "c"));
        assert_eq!(plan("a", "b"), plan("a", "b"));
    }
    use crate::config::RateLimitConfig;

    fn args(value: serde_json::Value) -> HashMap<String, serde_json::Value> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn test_replacement_is_literal_and_checks_arguments() {
        let r = Replacement::parse(&args(serde_json::json!({"find": "a.b", "replace": "$1x"})))
            .unwrap();
        // 正規表現として読まない。置き換える文字列の$も、そのまま
        assert_eq!(r.apply("a.b aXb A.B"), (Some("$1x aXb A.B".to_string()), 1));
        let r = Replacement::parse(&args(
            serde_json::json!({"find": "a.b", "replace": "c", "case_sensitive": false}),
        ))
        .unwrap();
        assert_eq!(r.apply("a.b A.B"), (Some("c c".to_string()), 2));
        // 置き換えた本文が大きくなりすぎるときは、作らない
        let r = Replacement::parse(&args(
            serde_json::json!({"find": "a", "replace": "b".repeat(10_000)}),
        ))
        .unwrap();
        assert_eq!(r.apply(&"a".repeat(1_000)), (None, 1_000));
        // 一致した部分の長さを引いて見積もる。同じ長さの置き換えは、本文が
        // 上限の半分を超えていても作る
        let r =
            Replacement::parse(&args(serde_json::json!({"find": "a", "replace": "b"}))).unwrap();
        let source = "a".repeat(MAX_REPLACED_BYTES / 2 + 1);
        assert_eq!(
            r.apply(&source).0.map(|s| s.len()),
            Some(MAX_REPLACED_BYTES / 2 + 1)
        );
        let r =
            Replacement::parse(&args(serde_json::json!({"find": "a", "replace": "bb"}))).unwrap();
        assert!(r.apply(&"a".repeat(MAX_REPLACED_BYTES / 2)).0.is_some());
        assert!(r.apply(&"a".repeat(MAX_REPLACED_BYTES / 2 + 1)).0.is_none());
        let r = Replacement::parse(&args(
            serde_json::json!({"find": "a", "replace": "b".repeat(10_000)}),
        ))
        .unwrap();
        assert!(r.apply(&"a".repeat(100)).0.is_some());
        // replaceにfindがあるか（大文字・小文字の区別も合わせる）
        assert!(!r.replace_contains_find());
        for (find, replace, case_sensitive, expected) in [
            ("x", "xx", true, true),
            ("x", "X", false, true),
            ("x", "aXb", true, false),
        ] {
            let r = Replacement::parse(&args(serde_json::json!({
                "find": find, "replace": replace, "case_sensitive": case_sensitive
            })))
            .unwrap();
            assert_eq!(r.replace_contains_find(), expected, "{find} {replace}");
        }
        assert_ne!(
            r.plan(),
            Replacement::parse(&args(serde_json::json!({"find": "a.b", "replace": "c"})))
                .unwrap()
                .plan()
        );
        for (value, message) in [
            (serde_json::json!({"replace": "x"}), "Missing find"),
            (serde_json::json!({"find": "", "replace": "x"}), "non-empty"),
            (
                serde_json::json!({"find": "  ", "replace": "x"}),
                "more than spaces",
            ),
            (serde_json::json!({"find": "a"}), "Missing replace"),
            (serde_json::json!({"find": "a", "replace": "a"}), "the same"),
            (
                serde_json::json!({"find": "a", "replace": "b", "case_sensitive": "no"}),
                "case_sensitive",
            ),
            (
                serde_json::json!({"find": "あ".repeat(201), "replace": "b"}),
                "at most 200",
            ),
        ] {
            let err = Replacement::parse(&args(value.clone())).err().unwrap();
            assert!(err.to_string().contains(message), "{value}: {err}");
        }
    }

    #[test]
    fn test_snippets_and_search_hint() {
        let r = Replacement::parse(&args(
            serde_json::json!({"find": "old shop", "replace": "new shop"}),
        ))
        .unwrap();
        let source = format!("{}old shop\nです", "あ".repeat(50));
        assert_eq!(
            r.snippets(&source),
            vec![format!("…{}[old shop → new shop] です", "あ".repeat(40))]
        );
        assert_eq!(r.search_hint().as_deref(), Some("shop"));
        let r = Replacement::parse(&args(
            serde_json::json!({"find": "-x \"-y\"", "replace": "z"}),
        ))
        .unwrap();
        assert_eq!(r.search_hint(), None);
        // WordPressと同じく`,`・`+`でも分け、除外の語（`-`で始まる）は
        // 選ばない（#909）
        for (find, hint) in [
            ("alpha,-betagamma", Some("alpha")),
            ("ab+-longerword", Some("ab")),
            ("-only", None),
            ("'-quoted' ab", Some("ab")),
            ("x\t\"quoted words\"", Some("quoted")),
            // `\`のある語は使わない（PR #911のレビュー）
            ("\"\\-needle\"", None),
            ("ab \\-needlelong", Some("ab")),
            ("ab foo%20barbaz", Some("ab")),
        ] {
            let r = Replacement::parse(&args(serde_json::json!({"find": find, "replace": "z"})))
                .unwrap();
            assert_eq!(r.search_hint().as_deref(), hint, "{find}");
        }
    }

    #[test]
    fn test_breaks_blocks() {
        let source = "<!-- wp:image {\"url\":\"https://old.example/a.png\"} -->\n<figure><img src=\"https://old.example/a.png\"/></figure>\n<!-- /wp:image -->";
        assert!(!breaks_blocks(
            source,
            &source.replace("old.example", "new.example")
        ));
        // 属性のJSONを壊す
        assert!(breaks_blocks(
            source,
            &source.replace("old.example", "a\"b")
        ));
        // ブロックの区切りを変える
        assert!(breaks_blocks(source, &source.replace("wp:image", "wp:x")));
        // ブロックの無い本文は、そのまま
        assert!(!breaks_blocks("<p>old</p>", "<p>new</p>"));
    }

    #[test]
    fn test_replace_targets_arg() {
        let ok = replace_targets_arg(&args(serde_json::json!({
            "targets": [{"post_id": 1, "version": "v1"}, {"post_id": 2, "version": " v2 "}]
        })))
        .unwrap();
        assert_eq!(ok, vec![(1, "v1".to_string()), (2, "v2".to_string())]);
        let many: Vec<serde_json::Value> = (1..=51)
            .map(|id| serde_json::json!({"post_id": id, "version": "v"}))
            .collect();
        for (value, message) in [
            (serde_json::json!({}), "Missing targets"),
            (serde_json::json!({"targets": []}), "1 to 50"),
            (serde_json::json!({"targets": many}), "1 to 50"),
            (
                serde_json::json!({"targets": [{"post_id": 1}]}),
                "each target",
            ),
            (
                serde_json::json!({"targets": [{"post_id": 0, "version": "v"}]}),
                "each target",
            ),
            (
                serde_json::json!({"targets": [{"post_id": 1, "version": "v"}, {"post_id": 1, "version": "w"}]}),
                "twice",
            ),
        ] {
            let err = replace_targets_arg(&args(value.clone())).unwrap_err();
            assert!(err.to_string().contains(message), "{value}: {err}");
        }
    }

    fn post_with(id: u64, raw: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "slug": format!("p{id}"),
            "status": "publish",
            "type": "post",
            "modified": "2026-12-01T10:00:00",
            "title": {"raw": format!("記事{id}"), "rendered": format!("記事{id}")},
            "content": {"raw": raw, "rendered": raw}
        })
    }

    const BODY: &str =
        "<!-- wp:paragraph -->\n<p>See old.example and OLD.example.</p>\n<!-- /wp:paragraph -->";

    /// 確かめるだけでは書き込まず、置き換えるときは、確かめた記事だけを
    /// 置き換える。確かめた後に変わった記事は飛ばす
    #[tokio::test]
    async fn test_replace_in_posts_dry_run_then_apply() {
        let list = serde_json::json!([post_with(1, BODY), post_with(2, "<p>nothing</p>")]);
        let (base, captured) = spawn_routing_capturing_server(vec![
            ("/wp-json/wp/v2/posts?", list.to_string()),
            ("/wp-json/wp/v2/posts/1", post_with(1, BODY).to_string()),
            (
                "/wp-json/wp/v2/posts/2",
                post_with(2, "<p>old.example</p>").to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "replace_in_posts",
            serde_json::json!({"find": "old.example", "replace": "new.example", "case_sensitive": false, "status": "any"}),
        )
        .await
        .unwrap();
        let text = tool_text(&result).to_string();
        assert!(
            text.starts_with("Dry run, nothing was changed. 'old.example' → 'new.example' (ignoring case) is in the content of 1 of the 2 posts checked (2 places)."),
            "{text}"
        );
        assert!(
            text.contains("<p>See [old.example → new.example] and OLD.example.</p>"),
            "{text}"
        );
        assert!(
            text.contains("<p>See old.example and [OLD.example → new.example].</p>"),
            "{text}"
        );
        assert!(text.contains("ID 1: 記事1 (publish, 2 places)"), "{text}");
        let version = content_version(Some("2026-12-01T10:00:00"), BODY);
        assert!(
            text.contains(&format!("[{{\"post_id\":1,\"version\":\"{version}\"}}]")),
            "{text}"
        );
        {
            let requests = captured.lock().await;
            assert_eq!(requests.len(), 1, "{requests:?}");
            assert!(requests[0].0.starts_with("GET /wp-json/wp/v2/posts?context=edit&status=any&search=old.example&per_page=100&page=1"), "{requests:?}");
        }
        let plan = Replacement::parse(&args(serde_json::json!({"find": "old.example", "replace": "new.example", "case_sensitive": false})))
            .unwrap()
            .plan();
        assert!(text.contains(&format!("plan \"{plan}\"")), "{text}");

        captured.lock().await.clear();
        let result = call_tool_with(
            &handler,
            "replace_in_posts",
            serde_json::json!({
                "find": "old.example", "replace": "new.example", "case_sensitive": false,
                "apply": true, "plan": plan,
                "targets": [{"post_id": 1, "version": version}, {"post_id": 2, "version": "old"}]
            }),
        )
        .await
        .unwrap();
        // 飛ばした記事があっても、保存に失敗していなければエラーにしない
        assert_eq!(result["isError"], false);
        let text = tool_text(&result);
        assert!(text.starts_with("Replaced 'old.example' with 'new.example' in 1 of 2 posts (2 places).\nChanged: ID 1 (2 places)"), "{text}");
        assert!(text.contains("ID 2: changed after the dry run"), "{text}");
        let requests = captured.lock().await;
        let posts: Vec<_> = requests
            .iter()
            .filter(|(r, _)| r.starts_with("POST"))
            .collect();
        assert_eq!(posts.len(), 1, "{requests:?}");
        assert_eq!(posts[0].0, "POST /wp-json/wp/v2/posts/1");
        let sent: serde_json::Value = serde_json::from_str(&posts[0].1).unwrap();
        assert_eq!(
            sent,
            serde_json::json!({"content": "<!-- wp:paragraph -->\n<p>See new.example and new.example.</p>\n<!-- /wp:paragraph -->"})
        );
    }

    /// 要求の期限が近ければ、残りの記事を始めずに止め、続けるための`targets`を
    /// 返す（#916）
    #[tokio::test]
    async fn test_replace_in_posts_stops_before_the_deadline() {
        let (base, captured) = spawn_routing_capturing_server(Vec::new()).await;
        let replacement = Replacement::parse(&args(
            serde_json::json!({"find": "old.example", "replace": "new.example"}),
        ))
        .unwrap();
        let targets = [(1, "v1".to_string()), (2, "v2".to_string())];
        let (text, is_error) = crate::mcp::with_call_deadline(
            Duration::ZERO,
            handler_for_local_server(base).replace_in_posts_apply(
                &replacement,
                "post",
                &replacement.plan(),
                &targets,
            ),
        )
        .await
        .unwrap();
        assert!(is_error);
        assert!(
            text.starts_with("Replaced 'old.example' with 'new.example' in 0 of 2 posts"),
            "{text}"
        );
        assert!(
            text.ends_with(&format!(
                "{STOPPED_BEFORE_LIMIT} Not tried: 2 posts. To go on, call replace_in_posts again with the same arguments and these targets:\n[{{\"post_id\":1,\"version\":\"v1\"}},{{\"post_id\":2,\"version\":\"v2\"}}]"
            )),
            "{text}"
        );
        assert!(!captured
            .lock()
            .await
            .iter()
            .any(|(request, _)| request.contains("/posts/")));

        // 型の情報を読む間に期限が来た: どの記事も始めない（PR #918のレビュー）
        let (base, count) = spawn_silent_server().await;
        let (text, is_error) = crate::mcp::with_call_deadline(
            Duration::from_secs(1),
            handler_with_timeout(base, Duration::from_secs(30)).replace_in_posts_apply(
                &replacement,
                "product",
                &replacement.plan(),
                &targets,
            ),
        )
        .await
        .unwrap();
        assert!(is_error);
        assert!(text.contains("Not tried: 2 posts."), "{text}");
        assert_eq!(request_count(&count), 1);
    }

    /// 保存に失敗した記事があれば、`isError`にする（監査ログにも失敗として
    /// 残す。#909）
    #[tokio::test]
    async fn test_replace_in_posts_save_failure_is_an_error() {
        let (base, _, lines) = spawn_sequence_server(vec![
            ("200 OK", post_with(1, BODY).to_string()),
            ("500 Internal Server Error", "{}".to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let version = content_version(Some("2026-12-01T10:00:00"), BODY);
        let plan = Replacement::parse(&args(
            serde_json::json!({"find": "old.example", "replace": "new.example"}),
        ))
        .unwrap()
        .plan();
        let result = call_tool_with(
            &handler,
            "replace_in_posts",
            serde_json::json!({
                "find": "old.example", "replace": "new.example",
                "apply": true, "plan": plan,
                "targets": [{"post_id": 1, "version": version}]
            }),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true, "{result}");
        let text = tool_text(&result);
        assert!(
            text.contains("Saving failed, so these may or may not have been changed; check them with get_post before trying again:\nID 1:"),
            "{text}"
        );
        // 再送しない
        let lines = lines.lock().unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    #[tokio::test]
    async fn test_replace_in_posts_checks_plan_and_arguments() {
        let (base, captured) = spawn_routing_capturing_server(vec![(
            "/wp-json/wp/v2/posts/1",
            post_with(1, BODY).to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base);
        let target = serde_json::json!([{"post_id": 1, "version": "v"}]);
        for (value, message) in [
            (
                serde_json::json!({"find": "a", "replace": "b", "apply": true, "plan": "000000000000", "targets": target}),
                "plan does not match",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "apply": true, "targets": target}),
                "Missing plan",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "apply": true, "plan": "x", "targets": target, "status": "any"}),
                "status is used only in the dry run",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "targets": target}),
                "targets is used only with apply true",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "apply": "yes"}),
                "apply must be",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "post_type": "all"}),
                "one post type",
            ),
            (
                serde_json::json!({"find": "a", "replace": "b", "post_type": "page", "tags": [1]}),
                "pages have no tags",
            ),
        ] {
            let result = call_tool_with(&handler, "replace_in_posts", value.clone()).await;
            assert!(
                matches!(result, Err(McpError::InvalidParams(ref msg)) if msg.contains(message)),
                "{value}: {result:?}"
            );
        }
        assert!(captured
            .lock()
            .await
            .iter()
            .all(|(r, _)| !r.starts_with("POST")));
    }

    /// 書き換えるツールとして示し、監査ログの対象にする
    #[tokio::test]
    async fn test_replace_in_posts_is_marked_as_changing_posts() {
        let tools = rate_limited_handler(RateLimitConfig::default())
            .list_tools()
            .await
            .unwrap();
        let tool = tools.iter().find(|t| t.name == "replace_in_posts").unwrap();
        let annotations = tool.annotations.as_ref().unwrap();
        assert_eq!(annotations.read_only_hint, Some(false));
        assert_eq!(annotations.destructive_hint, Some(true));
        assert_eq!(annotations.idempotent_hint, Some(false));
        assert!(is_mutating_tool("replace_in_posts"));
    }
}
