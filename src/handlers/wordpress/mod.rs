//! WordPressのハンドラー（`WordPressHandler`）。このファイルには、ハンドラーの
//! 型・作り方・監査ログと、`McpHandler`の実装を置く。ほかは役割ごとのファイルに
//! 分けている（#858）:
//! - `dispatch`: ツールの名前から処理へ振り分ける。`tool_definitions`: ツールの定義の一覧。
//!   `tool_groups`: そのうち、設定に合わせて一覧に出すもの
//! - `client`: REST APIとのやりとり。`types`: REST APIの型とツールの引数の型
//! - `posts`・`blocks`・`terms`・`comments`・`media`・`revisions`・`settings`・
//!   `embeds`・`health`・`social_preview`・`page_speed`: 機能ごとのツールの処理
//! - `listing`・`format`・`markdown`・`slug`・`upload`・`resources`: ツールが共有する道具

use async_trait::async_trait;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tracing::{debug, info, warn};

use crate::config::WordPressConfig;
use crate::mcp::{
    InitializeParams, McpError, McpHandler, Resource, ResourceReadParams, Tool, ToolAnnotations,
    ToolCallParams,
};
use crate::security::{
    AuditCategory, AuditLevel, AuditLogEntry, AuditLogger, RateLimiter, SecureCredentials,
};

mod abilities;
mod blocks;
mod client;
mod comments;
mod consolidated;
mod copy;
mod debug_log;
mod discovery;
mod dispatch;
mod embeds;
mod external_links;
mod format;
mod health;
mod html_markdown;
mod image_prep;
mod listing;
mod markdown;
mod media;
mod menus;
mod page_speed;
mod patterns;
mod post_structure;
mod posts;
mod replace;
mod resources;
mod rest;
mod revisions;
mod settings;
mod site_ops;
mod slug;
mod social_preview;
mod terms;
#[cfg(test)]
mod test_support;
mod tool_definitions;
mod tool_groups;
mod types;
mod upload;

use self::abilities::*;
use self::blocks::*;
use self::client::*;
use self::comments::*;
pub(crate) use self::consolidated::deprecated_tools_in;
use self::consolidated::*;
pub(crate) use self::copy::CopyOptions;
pub use self::copy::{copy_tool_definition, COPY_TOOL_NAME};
use self::discovery::*;
use self::format::*;
use self::health::*;
use self::html_markdown::*;
use self::image_prep::*;
use self::listing::*;
use self::markdown::*;
use self::menus::*;
pub use self::page_speed::{load_page_speed_key, PageSpeed};
pub(crate) use self::posts::CUSTOM_POST_TYPES_NOTE;
use self::posts::*;
use self::replace::*;
use self::resources::*;
pub(crate) use self::rest::REST_NAMESPACES_NOTE;
use self::rest::*;
use self::revisions::*;
use self::site_ops::*;
use self::slug::*;
use self::terms::*;
#[cfg(test)]
use self::test_support::*;
use self::tool_definitions::*;
pub(crate) use self::tool_groups::{OfferedTools, WHERE_TO_SET};
pub use self::types::*;
use self::upload::*;

/// `call_tool`の全ツール呼び出し共通のレート制限キー。
/// `WordPressHandler`は1インスタンスにつき1つのWordPressサイトに
/// 対応するため、クライアント単位ではなくハンドラ（サイト接続）単位で
/// 制限する。
const RATE_LIMIT_CLIENT_ID: &str = "wordpress-tool-calls";

/// ツールの性質のヒント（annotations、#417）を、ツール名の命名規則
/// （`is_mutating_tool`と同じ）から決める。クライアントは、これを見て実行前に
/// 確認するか等を決める。
/// - 変更しないツール（`get_*`等）: 読み取り専用
/// - `create_*`・`upload_*`: 新しく作る。既存のものは変えないが、繰り返すと
///   その分作られる。`create_menu_item`だけは、`position`を渡すと、ほかの
///   項目の順も書き換える（#910）
/// - `update_*`・`set_*`・`delete_*`・`restore_*`: 既存のものを上書き・削除する。同じ引数で
///   繰り返しても、追加の影響は無い
///
/// どのツールも、設定したWordPressサイトとだけやり取りする（開かれた世界では
/// ない）。ただし`measure_page_speed`は、Google PageSpeed Insightsに送る（#838）。
/// `check_external_links`は、記事のリンク先のサイトに送る（#895）
fn wordpress_tool_annotations(name: &str) -> ToolAnnotations {
    let base = ToolAnnotations {
        open_world_hint: Some(OPEN_WORLD_TOOLS.contains(&name)),
        ..Default::default()
    };
    if !is_mutating_tool(name) {
        return ToolAnnotations {
            read_only_hint: Some(true),
            ..base
        };
    }
    let creates =
        name.starts_with("create_") || name.starts_with("upload_") || name.starts_with("copy_");
    // ブロックの差し込みは、同じ呼び出しを繰り返すと2つ入る。版の確かめは、
    // 前の保存が終わったかどうかを見分けられない（PR #874のレビュー）
    // 一括の置き換えも、繰り返すと、置き換えた文字列をさらに置き換えうる
    // abilityの実行は、作成するもの等、繰り返すと結果が変わるものもある
    // （PR #886のレビュー）
    let idempotent = !creates
        && name != "update_post_block"
        && name != "replace_in_posts"
        && name != "run_ability"
        && name != "run_rest_request";
    ToolAnnotations {
        read_only_hint: Some(false),
        destructive_hint: Some(!creates || name == "create_menu_item"),
        idempotent_hint: Some(idempotent),
        ..base
    }
}

/// 設定したWordPressサイトの外にも送るツール
const OPEN_WORLD_TOOLS: &[&str] = &["measure_page_speed", "check_external_links"];

/// 変更系ツールのツール名接頭辞。本ファイルのツール命名規則
/// （`create_*`/`update_*`/`delete_*`/`upload_*`/`set_*`/`restore_*`/`replace_*`）に合わせており、
/// 新規ツール追加時も個別対応なしに自動的に監査ログ対象へ含まれる。
const MUTATING_TOOL_PREFIXES: &[&str] = &[
    "create_", "update_", "delete_", "upload_", "set_", "restore_", "replace_", "run_",
    // サイトの間で記事を写す（#813。複数のサイトのときだけ）
    "copy_",
];

/// ツール名が変更系（WordPress側の状態を変更する）かどうかを判定する。
fn is_mutating_tool(name: &str) -> bool {
    MUTATING_TOOL_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// v0.33.0で一覧から外し、v0.34.0でなくしたツール（#795・#876・#914）の、
/// 名前・代わりのツール・使い方の違い。呼ばれたときのエラーと`mcp-rs check`で、
/// 代わりのツールを知らせるためだけに残す（読み替えては動かさない）
const REMOVED_TOOLS: &[(&str, &str, &str)] = &[
    ("create_advanced_post", "create_post", ""),
    ("create_post_with_categories_tags", "create_post", ""),
    (
        "create_post_with_featured_image",
        "create_post",
        "featured_media_id",
    ),
    (
        "create_post_with_embeds",
        "create_post",
        "youtube_urls and social_urls",
    ),
    ("update_post_categories_tags", "update_post", ""),
    ("get_categories", "get_terms", "taxonomy 'category'"),
    ("get_tags", "get_terms", "taxonomy 'post_tag'"),
    ("create_category", "create_term", "taxonomy 'category'"),
    ("create_tag", "create_term", "taxonomy 'post_tag'"),
    (
        "update_category",
        "update_term",
        "taxonomy 'category' and term_id in place of category_id",
    ),
    (
        "update_tag",
        "update_term",
        "taxonomy 'post_tag' and term_id in place of tag_id",
    ),
    (
        "delete_category",
        "delete_item",
        "type 'term', taxonomy 'category' and id in place of category_id",
    ),
    (
        "delete_tag",
        "delete_item",
        "type 'term', taxonomy 'post_tag' and id in place of tag_id",
    ),
    ("get_pages", "get_posts", "post_type 'page'"),
    ("get_all_content", "get_posts", "post_type 'all'"),
    (
        "set_front_page_to_posts",
        "update_settings",
        "show_on_front 'posts' and page_for_posts in place of posts_page_id",
    ),
];

/// なくしたツールの名前なら、代わりのツールの使い方（#914）
pub(super) fn removed_tool_usage(name: &str) -> Option<String> {
    REMOVED_TOOLS
        .iter()
        .find(|(old, _, _)| *old == name)
        .map(|(_, current, with)| {
            let with = if with.is_empty() {
                String::new()
            } else {
                format!(", with {with}")
            };
            format!("It was removed in mcp-rs v0.34.0. Use {current} instead{with}")
        })
}

/// APIキー・トークンの`tools`の項目のうち、なくしたツール（#914）を指すものと、
/// 代わりのツール。`*`のある項目は、代わりのツールをその`tools`のどの項目も
/// 許していないときだけ返す（`get_*`等は、今のツールにも合うので直さなくてよい）
pub(crate) fn removed_tools_in(items: &[String]) -> Vec<(String, Vec<&'static str>)> {
    use crate::mcp::{glob_match, READ_ONLY_PRESET};
    let allowed = |current: &str| {
        items.iter().map(|item| item.trim()).any(|item| {
            (item == READ_ONLY_PRESET && !is_mutating_tool(current)) || glob_match(item, current)
        })
    };
    items
        .iter()
        .map(|item| item.trim())
        .filter_map(|item| {
            let mut currents: Vec<&'static str> = REMOVED_TOOLS
                .iter()
                .filter(|(old, current, _)| {
                    *old == item
                        || (item.contains('*') && glob_match(item, old) && !allowed(current))
                })
                .map(|(_, current, _)| *current)
                .collect();
            currents.sort_unstable();
            currents.dedup();
            (!currents.is_empty()).then(|| (item.to_string(), currents))
        })
        .collect()
}

/// ツールが操作の対象のIDに使う引数のキー（監査ログ用。#755）。対象の
/// IDを持たないツール（作成・一覧等）は`None`。`get_comments`の`post_id`は
/// 絞り込み、`create_comment`の`post_id`は作るコメントの関連先で、操作の
/// 対象ではないので記録しない（PR #757のレビュー）
fn target_id_key(tool_name: &str) -> Option<&'static str> {
    Some(match tool_name {
        "get_post"
        | "update_post"
        | "delete_post"
        | "set_featured_image"
        | "get_revisions"
        | "get_revision"
        | "compare_revisions"
        | "get_post_blocks"
        | "update_post_block"
        | "restore_revision"
        | "check_social_preview"
        | "check_post_structure"
        // 外部リンクの確かめ（#895）。記事を1つ選んだときだけ
        | "check_external_links"
        // Markdownの書き出し（#814）
        | "get_post_markdown"
        // まとめたツール（#926）。`get_media`・`get_menus`は、1つを選んだときだけ
        | "check_post" => "post_id",
        "get_media" | "get_media_item" | "update_media" | "delete_media" => "media_id",
        // 種類は、`delete_item_type`が別に記録する
        "delete_item" => "id",
        // abilityの名前（#885）
        "get_ability_result" | "run_ability" => "name",
        // 汎用のRESTツールの経路（#788）
        "get_rest_data" | "run_rest_request" => "path",
        // 再利用ブロック・登録されたパターン（#786）
        "get_reusable_blocks" => "block_id",
        "get_block_patterns" => "name",
        // メニュー（#786）
        "get_menus" | "get_menu_items" | "create_menu_item" => "menu_id",
        "update_menu_item" | "delete_menu_item" => "item_id",
        "update_term" | "delete_term" => "term_id",
        "update_comment" | "delete_comment" => "comment_id",
        "set_front_page" => "page_id",
        _ => return None,
    })
}

/// 引数から対象リソースのIDを取り出す（監査ログの補助情報用）。ツールが
/// 実際に使うキー（`target_id_key`）だけを見る。決まった順のキー（`id`が
/// 先）で探すと、知らない引数`id`を渡されたとき、操作したものと違うIDを
/// 記録してしまうため（#755）。無ければ`None`（例: 新規作成系ツールは
/// 呼び出し時点では対象IDを持たない）。
fn extract_target_id(
    tool_name: &str,
    arguments: &Option<HashMap<String, serde_json::Value>>,
) -> Option<String> {
    let arguments = arguments.as_ref()?;
    let mut key = target_id_key(tool_name)?;
    // 最新の投稿を表示する設定では、投稿の一覧のページを変える（#910）。
    // `0`は、その割り当てを外す
    if tool_name == "set_front_page"
        && arguments.get("show").and_then(|v| v.as_str()) == Some("posts")
    {
        key = "posts_page_id";
        if arguments.get(key).and_then(|v| v.as_u64()) == Some(0) {
            return Some("0".to_string());
        }
    }
    let value = arguments.get(key).filter(|value| !value.is_null())?;
    // 汎用のRESTツールの経路は、確かめる前に記録するので、経路の形のもの
    // だけを残す。URLの資格情報等を、監査ログに書かない（PR #887のレビュー）
    if key == "path" {
        return Some(loggable_rest_path(value));
    }
    // 確かめる前の値なので、対象の形のものだけを残す。ほかの値（誤って渡した
    // 資格情報等でありうる）は、監査ログに書かない（PR #889のレビュー、#910）
    let target = match key {
        // abilityの名前・パターンの名前
        "name" => value
            .as_str()
            .map(str::trim)
            .filter(|name| match tool_name {
                "get_block_patterns" => is_loggable_pattern_name(name),
                _ => is_ability_name(name),
            })
            .map(str::to_string),
        // ほかは、どれも数値のID
        _ => positive_integer_id(value).map(|id| id.to_string()),
    };
    Some(target.unwrap_or_else(|| NOT_A_TARGET.to_string()))
}

/// 監査ログに残してよいパターンの名前（`twentytwentyfive/cta`等）か
fn is_loggable_pattern_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.contains("//")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

/// 対象の形をしていない値の、監査ログでの書き方
const NOT_A_TARGET: &str = "(not a target)";

/// 一括の処理を、要求の期限の前に止めたときの文（#916）
const STOPPED_BEFORE_LIMIT: &str =
    "Stopped before the time limit of the request (response_timeout_seconds in the HTTP settings).";

/// 1つの項目の途中で、要求の期限の前に待つのをやめたときの文（#916）
const STOPPED_WAITING: &str = "stopped waiting for WordPress before the time limit of the request";

#[derive(Clone)]
pub struct WordPressHandler {
    client: Client,
    /// 汎用のRESTツールのクライアント（#788）。リダイレクトを追わない。
    /// 許した名前空間の経路が、許していない経路やほかのサイトへ転送して、
    /// 資格情報付きで送られないように（PR #887のレビュー）
    rest_client: Client,
    base_url: String,
    /// セキュア認証情報（新しい暗号化対応）
    secure_credentials: Option<SecureCredentials>,
    /// 後方互換性のための平文認証情報
    username: Option<String>,
    password: Option<String>,
    rate_limiter: Arc<RateLimiter>,
    audit_logger: Arc<AuditLogger>,
    /// `upload_media`の`file_path`で読み込みを許可するフォルダ（起動時に
    /// 正規化済み）。空なら`file_path`は使えない。
    upload_allowed_dirs: Arc<Vec<PathBuf>>,
    /// `file_path`を断るエラーに、許可フォルダの一覧を出すか（#819）。stdioの
    /// ときだけ出す。HTTP・WebSocketでは、サーバーのフォルダ構成を、つないで
    /// きた相手に見せることになるので出さない（既定は出さない）
    show_upload_dirs: bool,
    /// `post`・`page`のほかに使ってよいカスタム投稿タイプ（#642）
    allowed_post_types: Arc<Vec<String>>,
    /// `run_ability`で実行してよい、読むだけでないability（#885）
    allowed_abilities: Arc<Vec<String>>,
    /// 汎用のRESTツールで使ってよい名前空間とメソッド（#788）
    rest_namespaces: Arc<Vec<AllowedRestNamespace>>,
    /// 一覧に出すツール（#949）
    offered_tools: OfferedTools,
    /// `get_debug_log`で読む`debug.log`の場所（#839）。無ければ、ツールを出さない
    debug_log: Option<PathBuf>,
    /// メニューを変える操作を、1つずつにする（#786。PR #890のレビュー）。
    /// 一覧を読んでから順を書き換えるまでに、ほかの要求が同じメニューを
    /// 変えると、古い一覧で計算した順で上書きする
    menu_lock: Arc<tokio::sync::Mutex<()>>,
    /// カスタム投稿タイプのREST APIの場所（`rest_base`）。サイトに1回だけ聞く
    type_endpoints: Arc<tokio::sync::Mutex<HashMap<String, String>>>,
    /// ページの表示の速さを測るツール（#838）の設定。すべてのサイトで共有する
    page_speed: Arc<PageSpeed>,
}

// Debugトレイトでパスワードを露出しないようにカスタム実装
// （SecureCredentialsのDebug実装と同じ方針）
impl std::fmt::Debug for WordPressHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WordPressHandler")
            .field("client", &self.client)
            .field("base_url", &self.base_url)
            .field("secure_credentials", &self.secure_credentials)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("rate_limiter", &self.rate_limiter)
            .field("audit_logger", &self.audit_logger)
            .field("upload_allowed_dirs", &self.upload_allowed_dirs)
            .field("show_upload_dirs", &self.show_upload_dirs)
            .field("page_speed", &self.page_speed)
            .finish()
    }
}

/// 引数`key`の、正の整数のIDを読む（#639）
fn positive_id_arg(
    args: &HashMap<String, serde_json::Value>,
    key: &str,
) -> Result<Option<u64>, McpError> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or_else(|| McpError::InvalidParams(format!("{key} must be a positive integer"))),
    }
}

impl WordPressHandler {
    pub fn new(config: WordPressConfig) -> Self {
        // 後方互換性のために一時的に残す - try_new()の使用を推奨
        Self::try_new(config).unwrap_or_else(|e| {
            panic!("WordPressHandler initialization failed: {}", e);
        })
    }

    /// 安全なコンストラクタ - エラーハンドリング付き
    /// ツール呼び出しを記録する監査ログを差し替える。本体は、プラグイン等と
    /// 同じ監査ログ（設定の`[audit]`で書き込み先を決めたもの）を渡す（#416）。
    /// 既定はメモリにだけ残す監査ログ。
    pub fn with_audit_logger(mut self, audit_logger: Arc<AuditLogger>) -> Self {
        self.audit_logger = audit_logger;
        self
    }

    /// `upload_media`の`file_path`を断るエラーに、許可フォルダの一覧を出す
    /// （#819。既定は出さない）。stdioで動くときだけ`true`にする。
    /// HTTP・WebSocketでは、サーバーのフォルダ構成を、つないできた相手に
    /// 見せることになる
    pub fn with_upload_dirs_in_errors(mut self, show: bool) -> Self {
        self.show_upload_dirs = show;
        self
    }

    /// ページの表示の速さを測るツール（#838）の設定を差し替える。本体は、
    /// `[pagespeed]`から作り、すべてのサイトで共有するものを渡す（既定は
    /// APIキー無し）
    pub fn with_page_speed(mut self, page_speed: Arc<PageSpeed>) -> Self {
        self.page_speed = page_speed;
        self
    }

    pub fn try_new(config: WordPressConfig) -> Result<Self, String> {
        // URLにユーザー名・パスワード（`https://user:pass@…`）を書くと、状態の
        // 表示・エラーにそのまま出るので断る（#746。`mcp-rs init`と同じ）。
        // エラーには、URLを出さない
        // 読めないURLも断る（読めないと、ユーザー名・パスワードがあるか確かめ
        // られないため。PR #747のレビュー）
        match url::Url::parse(config.url.trim()) {
            Ok(url) if !url.username().is_empty() || url.password().is_some() => {
                return Err(
                    "handlers.wordpress.url must not contain a user name or password (https://user:pass@...): write the site address only, and put the credentials in username and password (or keyring)"
                        .to_string(),
                );
            }
            // REST APIのパス（`/wp-json/wp/v2/...`）はURLの後ろに付けるので、
            // `?lang=ja`・`#...`があると、パスが問い合わせ・フラグメントの一部に
            // なり、REST APIに届かない（#759）。`/blog`等のサブディレクトリはよい
            Ok(url) if url.query().is_some() || url.fragment().is_some() => {
                return Err(
                    "handlers.wordpress.url must not contain a query (?...) or fragment (#...): write the site address only, such as https://example.com or https://example.com/blog"
                        .to_string(),
                );
            }
            Ok(_) => {}
            Err(e) => {
                return Err(format!(
                    "handlers.wordpress.url is not a valid URL ({e}): write the site address, such as https://example.com"
                ));
            }
        }
        // URL検証 - HTTPS強制。手元の機械の使い捨てのサイト（`wp-env`等）だけは
        // `http://`を許す（#839。送るものが機械の外に出ない）
        let local = crate::security::keyring_store::is_local_http_url(&config.url);
        if !config.url.starts_with("https://") && !local {
            return Err(format!(
                "Insecure URL detected: {}. Only HTTPS connections are allowed for security reasons (http:// only for a site on this machine: localhost, 127.0.0.1 or [::1]).",
                config.url
            ));
        }

        // タイムアウト設定付きのHTTPクライアントを作成
        let timeout_secs = config.timeout_seconds.unwrap_or(30);
        let builder = || {
            let builder = Client::builder()
                .timeout(Duration::from_secs(timeout_secs)) // 設定可能なタイムアウト
                .connect_timeout(Duration::from_secs(10)) // 接続タイムアウト: 10秒
                .user_agent("mcp-rs/1.0") // User-Agentを設定
                .https_only(!local) // HTTPS強制（手元の機械のサイトを除く）
                .min_tls_version(reqwest::tls::Version::TLS_1_2); // TLS 1.2以上を要求
                                                                  // 手元の機械のサイトには、プロキシ（環境変数の`HTTP_PROXY`等）を
                                                                  // 通さない。通すと、資格情報が`http://`のまま機械の外へ出る
                                                                  // （PR #925のレビュー）
            if local {
                builder.no_proxy()
            } else {
                builder
            }
        };
        // 手元の機械のサイトからは、機械の外へ転送されない（資格情報を
        // `http://`で外へ送らない。#839）
        let redirect = if local {
            reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 10
                    && crate::security::keyring_store::is_loopback_url(attempt.url())
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            })
        } else {
            reqwest::redirect::Policy::default()
        };
        let client = builder()
            .redirect(redirect)
            .build()
            .map_err(|e| format!("HTTP client build failed: {}", e))?;
        let rest_client = builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("HTTP client build failed: {}", e))?;

        // レート制限設定
        let rate_limit_config = config.rate_limit.clone().unwrap_or_default();
        let rate_limiter = Arc::new(RateLimiter::new(rate_limit_config));

        // 監査ログ（RateLimiterと同様、サイト接続単位でハンドラが保持する）
        let audit_logger = Arc::new(AuditLogger::with_defaults());

        // セキュア認証情報の作成
        let secure_credentials = Some(config.create_secure_credentials());

        let upload_allowed_dirs =
            canonicalize_upload_dirs(config.upload_allowed_dirs.as_deref().unwrap_or_default())?;
        if !upload_allowed_dirs.is_empty() {
            info!(
                "upload_media file_path is enabled for: {:?}",
                upload_allowed_dirs
            );
        }

        let allowed_post_types = config.post_types.clone().unwrap_or_default();
        for post_type in &allowed_post_types {
            if !is_slug(post_type) || matches!(post_type.as_str(), "post" | "page") {
                return Err(format!(
                    "post_types: '{post_type}' is not a custom post type name (lowercase letters, digits, '_' and '-'; post and page are always allowed)"
                ));
            }
        }

        let allowed_abilities = config.abilities.clone().unwrap_or_default();
        for pattern in &allowed_abilities {
            check_ability_pattern(pattern)?;
        }
        let rest_namespaces =
            check_rest_namespaces(config.rest_namespaces.as_deref().unwrap_or_default())?;
        let offered_tools = OfferedTools::from_config(&config)?;
        let debug_log = debug_log::check_debug_log_path(config.debug_log.as_deref())?;

        Ok(Self {
            client,
            rest_client,
            base_url: config.url.clone(),
            secure_credentials,
            username: Some(config.username),
            password: Some(config.password),
            rate_limiter,
            audit_logger,
            upload_allowed_dirs: Arc::new(upload_allowed_dirs),
            show_upload_dirs: false,
            allowed_post_types: Arc::new(allowed_post_types),
            allowed_abilities: Arc::new(allowed_abilities),
            rest_namespaces: Arc::new(rest_namespaces),
            offered_tools,
            debug_log,
            menu_lock: Default::default(),
            type_endpoints: Default::default(),
            page_speed: Default::default(),
        })
    }

    /// ツール呼び出しの結果を監査ログに記録する。成功/失敗どちらも記録する
    /// （インシデント調査では失敗した変更の試みも重要なため）。読み取りの
    /// ツールも記録する（#55。誰が何を読んだかも分かるように）。呼び出し元と
    /// 所要時間も記録する。引数（投稿の本文等）は記録しない。
    async fn audit_tool_call(
        &self,
        tool_name: &str,
        target_id: Option<&str>,
        target_type: Option<&str>,
        result: &Result<serde_json::Value, McpError>,
        started: std::time::Instant,
    ) {
        // `Ok`でも、結果が`isError: true`なら失敗として記録する（#759。
        // 例: サイトが503を返した`wordpress_health_check`）
        let success = result
            .as_ref()
            .is_ok_and(|value| value.get("isError") != Some(&serde_json::Value::Bool(true)));
        let level = if success {
            AuditLevel::Info
        } else {
            AuditLevel::Error
        };
        let message = format!(
            "WordPress tool call: {} - {}",
            tool_name,
            if success { "SUCCESS" } else { "FAILURE" }
        );

        let mut entry = AuditLogEntry::new(level, AuditCategory::DataAccess, message)
            .with_action(self.base_url.clone(), tool_name.to_string())
            .with_result(if success { "SUCCESS" } else { "FAILURE" }.to_string());

        if let Some(target_id) = target_id {
            entry = entry.add_metadata("target_id".to_string(), target_id.to_string());
        }
        // `delete_item`の`type`（#926）。IDだけでは、何を消したか分からない
        if let Some(target_type) = target_type {
            entry = entry.add_metadata("target_type".to_string(), target_type.to_string());
        }
        if let Err(e) = result {
            entry = entry.add_metadata("error".to_string(), e.audit_text());
        }
        let entry = crate::mcp::audit_tool_call_context(entry, started);

        if let Err(e) = self.audit_logger.log(entry).await {
            warn!("Failed to write audit log entry for {}: {}", tool_name, e);
        }
    }
}

#[async_trait]
impl McpHandler for WordPressHandler {
    async fn initialize(&self, params: InitializeParams) -> Result<serde_json::Value, McpError> {
        info!("WordPress MCP Handler initialized");
        Ok(serde_json::json!({
            "protocolVersion": crate::mcp::negotiate_protocol_version(&params.protocol_version),
            "capabilities": {
                "tools": {
                    "listChanged": false
                },
                "resources": {
                    "subscribe": false,
                    "listChanged": false
                }
            },
            "serverInfo": {
                "name": "mcp-rs-wordpress",
                "version": "0.1.0"
            }
        }))
    }

    async fn list_tools(&self) -> Result<Vec<Tool>, McpError> {
        let mut tools = tool_definitions();
        tools.retain(|tool| self.offered_tools.why_hidden(&tool.name).is_none());
        // `debug_log`を設定したサイトだけ（#839）
        if self.debug_log.is_some() {
            tools.push(debug_log::debug_log_tool_definition());
        }
        Ok(tools
            .into_iter()
            .map(|tool| {
                let mut tool = Tool {
                    annotations: Some(wordpress_tool_annotations(&tool.name)),
                    ..tool
                };
                with_allowed_post_types(&mut tool, &self.allowed_post_types);
                with_allowed_rest_namespaces(&mut tool, &self.rest_namespaces);
                tool
            })
            .collect())
    }

    async fn call_tool(&self, params: ToolCallParams) -> Result<serde_json::Value, McpError> {
        let started = std::time::Instant::now();
        let tool_name = params.name.clone();
        let target_id = extract_target_id(&params.name, &params.arguments);
        let target_type = (params.name == "delete_item")
            .then(|| delete_item_type(&params.arguments))
            .flatten();

        if let Err(e) = self
            .rate_limiter
            .check_rate_limit(RATE_LIMIT_CLIENT_ID)
            .await
        {
            warn!("WordPress tool call rate limited: {}", e);
            let result = Err(McpError::Other(format!("Rate limit exceeded: {}", e)));
            self.audit_tool_call(
                &tool_name,
                target_id.as_deref(),
                target_type,
                &result,
                started,
            )
            .await;
            return result;
        }

        let result = self.dispatch_tool(params).await;
        self.audit_tool_call(
            &tool_name,
            target_id.as_deref(),
            target_type,
            &result,
            started,
        )
        .await;
        result
    }

    async fn status(&self) -> Option<String> {
        let hidden = self.offered_tools.hidden_groups();
        let note = if hidden.is_empty() {
            String::new()
        } else {
            format!(
                " (tool groups not offered: {}; to use one, add it to tool_groups in the mcp-rs config)",
                hidden.join(", ")
            )
        };
        Some(format!("WordPress site {}{note}", self.base_url))
    }

    fn renamed_tool(&self, name: &str) -> Option<String> {
        current_tool_name(name).map(str::to_string)
    }

    /// なくしたツールの代わりのツールと、一覧に出していないツールを出すための
    /// 設定（#949）
    fn removed_tool(&self, name: &str) -> Option<String> {
        let current = REMOVED_TOOLS
            .iter()
            .find(|(old, _, _)| *old == name)
            .map_or(name, |(_, current, _)| current);
        match (
            removed_tool_usage(name),
            self.offered_tools.why_hidden(current),
        ) {
            (Some(usage), Some(hidden)) => Some(format!("{usage}. {hidden}")),
            (usage, hidden) => usage.or(hidden),
        }
    }

    /// 各リソースは、同じデータを読めるツールと同じ扱いにする（#538）。
    /// `wordpress://posts`は投稿の本文まで返すので、要約だけを返す
    /// `get_posts`ではなく、本文を返す`get_post`に対応させる
    fn prompts(&self) -> Vec<crate::mcp::PromptSpec> {
        crate::handlers::prompts::wordpress_prompts()
    }

    async fn get_prompt(
        &self,
        name: &str,
        arguments: &HashMap<String, String>,
    ) -> Result<serde_json::Value, McpError> {
        crate::handlers::prompts::wordpress_prompt(name, arguments)
    }

    fn resource_tool(&self, uri: &str) -> Option<String> {
        let tool = match uri {
            "wordpress://posts" => "get_post",
            "wordpress://comments" => "get_comments",
            // カテゴリー・タグのツールは、`get_terms`にまとめた（#876）
            "wordpress://categories" | "wordpress://tags" => "get_terms",
            // テンプレート（#644）。テンプレートの文字列と、作ったURIの両方
            _ => match resource_template_target(uri)? {
                (ResourceKind::Post | ResourceKind::Page, _) => "get_post",
                // 1つのメディアを読むツールは、`get_media`にまとめた（#926）
                (ResourceKind::Media, _) => "get_media",
            },
        };
        Some(tool.to_string())
    }

    async fn list_resource_templates(&self) -> Result<Vec<crate::mcp::ResourceTemplate>, McpError> {
        let template = |uri: &str, name: &str, description: &str| crate::mcp::ResourceTemplate {
            uri_template: uri.to_string(),
            name: name.to_string(),
            description: Some(description.to_string()),
            mime_type: Some("application/json".to_string()),
        };
        Ok(vec![
            template(
                "wordpress://post/{id}",
                "WordPress Post",
                "One post by ID, with its editable source when the credentials allow",
            ),
            template(
                "wordpress://page/{id}",
                "WordPress Page",
                "One page by ID, with its editable source when the credentials allow",
            ),
            template(
                "wordpress://media/{id}",
                "WordPress Media Item",
                "One media item by ID: URL, type, title, alt text and caption",
            ),
        ])
    }

    async fn list_resources(&self) -> Result<Vec<Resource>, McpError> {
        Ok(vec![
            Resource {
                uri: "wordpress://posts".to_string(),
                name: "WordPress Posts".to_string(),
                description: Some("All WordPress posts".to_string()),
                mime_type: Some("application/json".to_string()),
            },
            Resource {
                uri: "wordpress://comments".to_string(),
                name: "WordPress Comments".to_string(),
                description: Some("All WordPress comments".to_string()),
                mime_type: Some("application/json".to_string()),
            },
            Resource {
                uri: "wordpress://categories".to_string(),
                name: "WordPress Categories".to_string(),
                description: Some("All WordPress categories".to_string()),
                mime_type: Some("application/json".to_string()),
            },
            Resource {
                uri: "wordpress://tags".to_string(),
                name: "WordPress Tags".to_string(),
                description: Some("All WordPress tags".to_string()),
                mime_type: Some("application/json".to_string()),
            },
        ])
    }

    async fn read_resource(
        &self,
        params: ResourceReadParams,
    ) -> Result<serde_json::Value, McpError> {
        // ツールの呼び出しと同じレート制限を通す（#538）。`wordpress://posts`
        // 等は全ページを取得するので、1回の読み取りでも重い
        if let Err(e) = self
            .rate_limiter
            .check_rate_limit(RATE_LIMIT_CLIENT_ID)
            .await
        {
            warn!("WordPress resource read rate limited: {}", e);
            return Err(McpError::Other(format!("Rate limit exceeded: {}", e)));
        }
        match params.uri.as_str() {
            "wordpress://posts" => {
                let posts = self.get_posts(None).await?;
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": params.uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&posts)?
                    }]
                }))
            }
            "wordpress://comments" => {
                let comments = self.get_comments(None, None).await?;
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": params.uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&comments)?
                    }]
                }))
            }
            "wordpress://categories" => {
                let categories = self.get_categories().await?;
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": params.uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&categories)?
                    }]
                }))
            }
            "wordpress://tags" => {
                let tags = self.get_tags().await?;
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": params.uri,
                        "mimeType": "application/json",
                        "text": serde_json::to_string_pretty(&tags)?
                    }]
                }))
            }
            uri => match resource_template_target(uri) {
                Some((kind, ResourceId::Id(id))) => {
                    let text = match kind {
                        ResourceKind::Post | ResourceKind::Page => {
                            let post_type = if kind == ResourceKind::Page {
                                "page"
                            } else {
                                "post"
                            };
                            let post = self
                                .get_post(id, post_type, true)
                                .await
                                .map_err(|e| not_found_as_resource(e, uri))?;
                            serde_json::to_string_pretty(&post)?
                        }
                        ResourceKind::Media => {
                            let media = self
                                .get_media_item(id)
                                .await
                                .map_err(|e| not_found_as_resource(e, uri))?;
                            serde_json::to_string_pretty(&media)?
                        }
                    };
                    Ok(serde_json::json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": text
                        }]
                    }))
                }
                _ => Err(McpError::ResourceNotFound(params.uri)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RateLimitConfig;

    #[test]
    fn test_https_enforcement() {
        // HTTP URLは拒否される
        let insecure_config = WordPressConfig {
            url: "http://example.com".to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            enabled: Some(true),
            timeout_seconds: Some(30),
            rate_limit: Some(RateLimitConfig::default()),
            encrypted_credentials: None,
            keyring: None,
            upload_allowed_dirs: None,
            post_types: None,
            abilities: None,
            rest_namespaces: None,
            tool_groups: Some(vec!["all".to_string()]),
            debug_log: None,
            default_site: None,
            sites: Default::default(),
        };

        let result = WordPressHandler::try_new(insecure_config);
        assert!(result.is_err());
        let error_msg = result.unwrap_err();
        assert!(error_msg.contains("Insecure URL detected"));
        assert!(error_msg.contains("Only HTTPS connections are allowed"));
    }

    /// URLのユーザー名・パスワードは断り、エラーにも出さない（#746）
    #[test]
    fn test_url_with_credentials_is_refused() {
        for url in [
            "https://alice:secret-pass@example.com",
            "https://alice@example.com",
            "http://alice:secret-pass@example.com",
            // 読めないURL（PR #747のレビュー）
            "https://alice:secret-pass@exa mple.com",
            "https://alice:secret-pass@",
        ] {
            let config = WordPressConfig {
                url: url.to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                enabled: Some(true),
                timeout_seconds: Some(30),
                rate_limit: Some(RateLimitConfig::default()),
                encrypted_credentials: None,
                keyring: None,
                upload_allowed_dirs: None,
                post_types: None,
                abilities: None,
                rest_namespaces: None,
                tool_groups: Some(vec!["all".to_string()]),
                debug_log: None,
                default_site: None,
                sites: Default::default(),
            };
            let error = WordPressHandler::try_new(config).err().unwrap();
            assert!(
                error.contains("must not contain a user name or password")
                    || error.contains("is not a valid URL"),
                "{error}"
            );
            assert!(
                !error.contains("secret-pass") && !error.contains("alice"),
                "{error}"
            );
        }
    }

    #[test]
    fn test_https_allowed() {
        // HTTPS URLは許可される
        let secure_config = WordPressConfig {
            url: "https://secure.example.com".to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            enabled: Some(true),
            timeout_seconds: Some(30),
            rate_limit: Some(RateLimitConfig::default()),
            encrypted_credentials: None,
            keyring: None,
            upload_allowed_dirs: None,
            post_types: None,
            abilities: None,
            rest_namespaces: None,
            tool_groups: Some(vec!["all".to_string()]),
            debug_log: None,
            default_site: None,
            sites: Default::default(),
        };

        let result = WordPressHandler::try_new(secure_config);
        assert!(result.is_ok());
    }

    #[test]
    fn test_handler_debug_redacts_password() {
        let config = WordPressConfig {
            url: "https://secure.example.com".to_string(),
            username: "wp-user".to_string(),
            password: "super-secret-plaintext".to_string(),
            enabled: Some(true),
            timeout_seconds: Some(30),
            rate_limit: Some(RateLimitConfig::default()),
            encrypted_credentials: None,
            keyring: None,
            upload_allowed_dirs: None,
            post_types: None,
            abilities: None,
            rest_namespaces: None,
            tool_groups: Some(vec!["all".to_string()]),
            debug_log: None,
            default_site: None,
            sites: Default::default(),
        };
        let handler = WordPressHandler::try_new(config).unwrap();

        let debug_output = format!("{:?}", handler);
        assert!(!debug_output.contains("super-secret-plaintext"));
        assert!(debug_output.contains("[REDACTED]"));
        // パスワード以外のフィールドは引き続き見えること
        assert!(debug_output.contains("wp-user"));
    }

    #[test]
    fn test_malformed_urls_rejected() {
        let bad_urls = vec!["ftp://example.com", "ws://example.com", "", "not-a-url"];

        for url in bad_urls {
            let config = WordPressConfig {
                url: url.to_string(),
                username: "test".to_string(),
                password: "test".to_string(),
                enabled: Some(true),
                timeout_seconds: Some(30),
                rate_limit: Some(RateLimitConfig::default()),
                encrypted_credentials: None,
                keyring: None,
                upload_allowed_dirs: None,
                post_types: None,
                abilities: None,
                rest_namespaces: None,
                tool_groups: Some(vec!["all".to_string()]),
                debug_log: None,
                default_site: None,
                sites: Default::default(),
            };

            let result = WordPressHandler::try_new(config);
            assert!(result.is_err(), "URL {} should be rejected", url);
        }
    }

    #[tokio::test]
    async fn test_call_tool_rejects_when_rate_limit_exhausted() {
        // burst_size: 0はトークンバケットが常に空であることを意味し、
        // 最初のcheck_rate_limit呼び出しが（ネットワークI/Oより前に）
        // 即座に失敗する。
        let handler = rate_limited_handler(RateLimitConfig {
            requests_per_second: 1,
            burst_size: 0,
            enabled: true,
        });

        let result = handler
            .call_tool(ToolCallParams {
                name: "get_posts".to_string(),
                arguments: None,
            })
            .await;

        assert!(
            matches!(result, Err(McpError::Other(ref msg)) if msg.contains("Rate limit exceeded")),
            "expected a rate-limit error, got: {:?}",
            result
        );
    }

    /// リソースの読み取りも、ツールと同じレート制限を通る（#538）
    #[tokio::test]
    async fn test_read_resource_rejects_when_rate_limit_exhausted() {
        let handler = rate_limited_handler(RateLimitConfig {
            requests_per_second: 1,
            burst_size: 0,
            enabled: true,
        });

        let result = handler
            .read_resource(ResourceReadParams {
                uri: "wordpress://posts".to_string(),
            })
            .await;

        assert!(
            matches!(result, Err(McpError::Other(ref msg)) if msg.contains("Rate limit exceeded")),
            "expected a rate-limit error, got: {:?}",
            result
        );
    }

    #[tokio::test]
    async fn test_call_tool_audits_mutating_tool_rejected_by_rate_limit() {
        // レート制限で拒否された変更系ツール呼び出しも、WordPress側の
        // エラーによる失敗と同様に監査ログに残す必要がある（インシデント
        // 調査では「誰がdelete_postを乱打して制限にかかったか」も重要な
        // 情報のため）。
        let handler = rate_limited_handler(RateLimitConfig {
            requests_per_second: 1,
            burst_size: 0,
            enabled: true,
        });

        let result = handler
            .call_tool(ToolCallParams {
                name: "delete_post".to_string(),
                arguments: None,
            })
            .await;
        assert!(
            matches!(result, Err(McpError::Other(ref msg)) if msg.contains("Rate limit exceeded"))
        );

        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, AuditLevel::Error);
        assert_eq!(entries[0].result, Some("FAILURE".to_string()));
        assert_eq!(entries[0].action, Some("delete_post".to_string()));
        assert!(entries[0]
            .metadata
            .get("error")
            .is_some_and(|e| e.contains("Rate limit exceeded")));
    }

    #[tokio::test]
    async fn test_call_tool_rate_limit_runs_before_tool_dispatch() {
        // レート制限チェックはツール名のmatchより前に実行されるため、
        // 存在しないツール名でもToolNotFoundではなくレート制限エラーに
        // なる。
        let handler = rate_limited_handler(RateLimitConfig {
            requests_per_second: 1,
            burst_size: 0,
            enabled: true,
        });

        let result = handler
            .call_tool(ToolCallParams {
                name: "nonexistent_tool".to_string(),
                arguments: None,
            })
            .await;

        assert!(
            matches!(result, Err(McpError::Other(ref msg)) if msg.contains("Rate limit exceeded"))
        );
    }

    #[tokio::test]
    async fn test_call_tool_passes_rate_limit_when_within_burst() {
        // バースト許容量内であればレート制限チェック自体は通過し、
        // 実際のツールディスパッチ（この場合は未知のツール名なので
        // ToolNotFound）まで到達することを確認する。
        let handler = rate_limited_handler(RateLimitConfig::default());

        let result = handler
            .call_tool(ToolCallParams {
                name: "nonexistent_tool".to_string(),
                arguments: None,
            })
            .await;

        assert!(matches!(result, Err(McpError::ToolNotFound(_))));
    }

    #[test]
    fn test_is_mutating_tool_detects_known_prefixes() {
        for name in [
            "create_post",
            "update_post",
            "delete_post",
            "upload_media",
            "update_media",
            "delete_media",
            "update_comments",
            "update_settings",
        ] {
            assert!(is_mutating_tool(name), "{} should be mutating", name);
        }

        for name in [
            "check_site",
            "get_posts",
            "get_terms",
            "get_comments",
            "get_settings",
        ] {
            assert!(!is_mutating_tool(name), "{} should not be mutating", name);
        }
    }

    /// なくしたツール（#914）は、一覧に無く、呼ばれたら`ToolNotFound`で断る
    /// （WordPressに何も送らない）。代わりのツールは一覧にある
    #[tokio::test]
    async fn test_removed_tools_are_refused() {
        let (base, captured) = spawn_body_capturing_server("{}".to_string()).await;
        let handler = handler_for_local_server(base);
        let tools = handler.list_tools().await.unwrap();
        assert_eq!(REMOVED_TOOLS.len(), 16);
        for (old, current, _) in REMOVED_TOOLS {
            assert!(tools.iter().all(|t| t.name != *old), "{old}");
            assert!(tools.iter().any(|t| t.name == *current), "{current}");
            let result = call_tool_with(
                &handler,
                old,
                serde_json::json!({"title": "t", "content": "c", "name": "n", "post_id": 7}),
            )
            .await;
            assert!(
                matches!(result, Err(McpError::ToolNotFound(ref name)) if name == old),
                "{old}: {result:?}"
            );
        }
        assert!(captured.lock().await.is_empty());
        assert_eq!(
            handler.removed_tool("update_tag").unwrap(),
            "It was removed in mcp-rs v0.34.0. Use update_term instead, with taxonomy 'post_tag' and term_id in place of tag_id"
        );
        assert_eq!(
            handler.removed_tool("create_advanced_post").unwrap(),
            "It was removed in mcp-rs v0.34.0. Use create_post instead"
        );
        assert!(handler.removed_tool("create_post").is_none());
        assert!(handler.removed_tool("nonexistent_tool").is_none());
    }

    /// `tools`に残ったなくしたツールの名前を見つける。`*`のある項目は、代わりの
    /// ツールを許していないときだけ
    #[test]
    fn test_removed_tools_in_tool_limits() {
        let find = |items: &[&str]| {
            removed_tools_in(&items.iter().map(|i| i.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(
            find(&["get_posts", " get_tags ", "get_terms"]),
            vec![("get_tags".to_string(), vec!["get_terms"])]
        );
        for items in [
            &["*"][..],
            &["get_*", "create_*", "update_*", "delete_*", "set_*"][..],
            &["@read_only", "get_categor*"][..],
            &["@read_only", "fs__*", "create_post"][..],
            &[][..],
        ] {
            assert!(find(items).is_empty(), "{items:?}");
        }
        assert_eq!(
            find(&["*_tag", "@read_only"]),
            vec![(
                "*_tag".to_string(),
                vec!["create_term", "delete_item", "update_term"]
            )]
        );
        assert_eq!(
            find(&["create_post_*"]),
            vec![("create_post_*".to_string(), vec!["create_post"])]
        );
    }

    /// ツールの説明は、AIのクライアントがツールを選ぶ材料（#676）。どの
    /// ツールにも、名前（title）と、何をするか・いつ使うか・何を返すかを
    /// 書いた説明があり、引数にも説明がある。説明は英語で書き、ほかの
    /// ツールの名前は、実在するものだけを挙げる
    #[tokio::test]
    async fn test_every_tool_is_described() {
        let handler = handler_with_all_tools();
        let tools = handler.list_tools().await.unwrap();
        let names: std::collections::HashSet<&str> =
            tools.iter().map(|t| t.name.as_str()).collect();
        // ツールの名前と同じ形の、ツールではない言葉（設定の項目）
        let not_tools = ["upload_allowed_dirs"];
        for tool in &tools {
            let name = &tool.name;
            let title = tool.title.as_deref().unwrap_or_default();
            assert!(
                !title.is_empty() && title.len() <= 60,
                "{name}: title {title:?}"
            );
            let description = &tool.description;
            assert!(description.len() >= 140, "{name}: description too short");
            assert!(description.ends_with('.'), "{name}: {description}");
            assert!(description.is_ascii(), "{name}: {description}");
            for word in description.split(|c: char| !(c.is_ascii_lowercase() || c == '_')) {
                let looks_like_a_tool = [
                    "get_", "create_", "update_", "delete_", "set_", "restore_", "upload_",
                ]
                .iter()
                .any(|prefix| word.starts_with(prefix));
                if looks_like_a_tool && !not_tools.contains(&word) {
                    assert!(names.contains(word), "{name}: mentions unknown tool {word}");
                }
            }
            let properties = tool.input_schema["properties"].as_object().unwrap();
            for (argument, schema) in properties {
                let text = schema["description"].as_str().unwrap_or_default();
                assert!(!text.is_empty(), "{name}.{argument}: no description");
                assert!(text.is_ascii(), "{name}.{argument}: {text}");
            }
        }
    }

    #[tokio::test]
    async fn test_every_tool_has_annotations() {
        let handler = handler_with_all_tools();
        let tools = handler.list_tools().await.unwrap();
        let annotations = |name: &str| {
            tools
                .iter()
                .find(|t| t.name == name)
                .and_then(|t| t.annotations.clone())
                .unwrap_or_else(|| panic!("{} has no annotations", name))
        };
        for tool in &tools {
            let a = annotations(&tool.name);
            // Google PageSpeed Insights（#838）・リンク先のサイト（#895）に送る
            // ツールだけ、開かれた世界
            assert_eq!(
                a.open_world_hint,
                Some(matches!(
                    tool.name.as_str(),
                    "measure_page_speed" | "check_external_links"
                )),
                "{}",
                tool.name
            );
            assert_eq!(
                a.read_only_hint,
                Some(!is_mutating_tool(&tool.name)),
                "{}",
                tool.name
            );
        }

        let get = annotations("get_posts");
        assert_eq!(get.destructive_hint, None);

        let create = annotations("create_post");
        assert_eq!(create.destructive_hint, Some(false));
        assert_eq!(create.idempotent_hint, Some(false));
        assert_eq!(annotations("upload_media").destructive_hint, Some(false));
        // 繰り返すと結果が変わるabilityもある（PR #886のレビュー）
        assert_eq!(annotations("run_ability").idempotent_hint, Some(false));
        assert_eq!(annotations("run_rest_request").idempotent_hint, Some(false));
        assert_eq!(annotations("get_rest_data").read_only_hint, Some(true));
        // サイト内検索・一覧は読むだけ。再利用ブロックの作成は、繰り返すと
        // 2つできる（#786）
        for name in [
            "search_site",
            "get_site_info",
            "get_reusable_blocks",
            "get_block_patterns",
        ] {
            assert_eq!(annotations(name).read_only_hint, Some(true), "{name}");
        }
        assert_eq!(
            annotations("create_reusable_block").destructive_hint,
            Some(false)
        );
        assert_eq!(
            annotations("create_reusable_block").idempotent_hint,
            Some(false)
        );
        // メニュー（#786）。項目の作成は繰り返すと2つでき、削除は戻せない
        assert_eq!(annotations("get_menus").read_only_hint, Some(true));
        assert_eq!(annotations("create_menu_item").idempotent_hint, Some(false));
        assert_eq!(annotations("update_menu_item").destructive_hint, Some(true));

        for name in [
            "update_post",
            "delete_item",
            "update_comments",
            "update_settings",
        ] {
            let a = annotations(name);
            assert_eq!(a.destructive_hint, Some(true), "{}", name);
            assert_eq!(a.idempotent_hint, Some(true), "{}", name);
        }
    }

    #[test]
    fn test_extract_target_id_uses_the_key_of_the_tool() {
        let args = |value: serde_json::Value| -> Option<HashMap<String, serde_json::Value>> {
            Some(serde_json::from_value(value).unwrap())
        };
        assert_eq!(
            extract_target_id("delete_post", &args(serde_json::json!({"post_id": 42}))),
            Some("42".to_string())
        );
        // 知らない引数`id`ではなく、操作に使う`post_id`を記録する（#755）
        assert_eq!(
            extract_target_id(
                "delete_post",
                &args(serde_json::json!({"post_id": 42, "id": 7}))
            ),
            Some("42".to_string())
        );
        // 対象に使わないキー（set_featured_imageのmedia_id）も記録しない
        assert_eq!(
            extract_target_id(
                "set_featured_image",
                &args(serde_json::json!({"media_id": 7, "post_id": 3}))
            ),
            Some("3".to_string())
        );
        assert_eq!(
            extract_target_id("delete_media", &args(serde_json::json!({"media_id": 7}))),
            Some("7".to_string())
        );
        // まとめたツール（#926）
        assert_eq!(
            extract_target_id(
                "delete_item",
                &args(serde_json::json!({"type": "post", "id": 42, "post_id": 7}))
            ),
            Some("42".to_string())
        );
        assert_eq!(
            extract_target_id("get_media", &args(serde_json::json!({"media_id": 7}))),
            Some("7".to_string())
        );
        assert_eq!(
            extract_target_id("get_media", &args(serde_json::json!({"unused": true}))),
            None
        );
        assert_eq!(
            extract_target_id("get_menus", &args(serde_json::json!({"menu_id": 3}))),
            Some("3".to_string())
        );
        assert_eq!(
            extract_target_id(
                "check_post",
                &args(serde_json::json!({"post_id": 5, "check": "structure"}))
            ),
            Some("5".to_string())
        );
        // set_front_pageが使うキー
        assert_eq!(
            extract_target_id("set_front_page", &args(serde_json::json!({"page_id": 99}))),
            Some("99".to_string())
        );
        // 最新の投稿を表示するときは、投稿の一覧のページ（#910）
        for (value, expected) in [
            (
                serde_json::json!({"show": "posts", "posts_page_id": 5}),
                Some("5"),
            ),
            (
                serde_json::json!({"show": "posts", "posts_page_id": 0}),
                Some("0"),
            ),
            (serde_json::json!({"show": "posts"}), None),
            (
                serde_json::json!({"show": "page", "page_id": 9, "posts_page_id": 5}),
                Some("9"),
            ),
        ] {
            assert_eq!(
                extract_target_id("set_front_page", &args(value.clone())).as_deref(),
                expected,
                "{value}"
            );
        }
        // 確かめていない文字列は残さない（#910）
        for (tool, value) in [
            ("get_post", serde_json::json!({"post_id": "secret"})),
            ("get_revisions", serde_json::json!({"post_id": "secret"})),
            (
                "delete_item",
                serde_json::json!({"type": "media", "id": -1}),
            ),
            ("update_term", serde_json::json!({"term_id": "secret"})),
            ("update_comment", serde_json::json!({"comment_id": 1.5})),
            (
                "run_ability",
                serde_json::json!({"name": "https://user:secret@example.com/x"}),
            ),
            (
                "get_block_patterns",
                serde_json::json!({"name": "https://user:secret@example.com/x"}),
            ),
            (
                "get_block_patterns",
                serde_json::json!({"name": "https://example.com/secret"}),
            ),
        ] {
            assert_eq!(
                extract_target_id(tool, &args(value.clone())).as_deref(),
                Some(NOT_A_TARGET),
                "{tool} {value}"
            );
        }
        for (tool, name) in [
            ("run_ability", "yoast-seo/update-post"),
            ("get_block_patterns", "twentytwentyfive/cta"),
        ] {
            assert_eq!(
                extract_target_id(tool, &args(serde_json::json!({"name": name}))).as_deref(),
                Some(name)
            );
        }
        // 再利用ブロックのIDは正の整数だけ。オブジェクト・配列の中身は
        // 書かない（PR #889のレビュー）
        assert_eq!(
            extract_target_id(
                "get_reusable_blocks",
                &args(serde_json::json!({"block_id": 41}))
            ),
            Some("41".to_string())
        );
        for value in [
            serde_json::json!({"block_id": "secret"}),
            serde_json::json!({"block_id": {"password": "secret"}}),
        ] {
            assert_eq!(
                extract_target_id("get_reusable_blocks", &args(value)),
                Some("(not a target)".to_string())
            );
        }
        // `get_post_markdown`の記事のIDも、正の整数だけ（PR #896のレビュー）
        assert_eq!(
            extract_target_id(
                "get_post_markdown",
                &args(serde_json::json!({"post_id": 12}))
            ),
            Some("12".to_string())
        );
        assert_eq!(
            extract_target_id(
                "get_post_markdown",
                &args(serde_json::json!({"post_id": "secret"}))
            ),
            Some("(not a target)".to_string())
        );
        assert_eq!(
            extract_target_id(
                "get_block_patterns",
                &args(serde_json::json!({"name": {"password": "secret"}}))
            ),
            Some("(not a target)".to_string())
        );
        assert_eq!(
            extract_target_id("delete_post", &args(serde_json::json!({"post_id": [1, 2]}))),
            Some("(not a target)".to_string())
        );
        // 対象のIDを持たないツール・知らないツールは記録しない
        assert_eq!(
            extract_target_id("create_post", &args(serde_json::json!({"id": 7}))),
            None
        );
        assert_eq!(
            extract_target_id("no_such_tool", &args(serde_json::json!({"post_id": 7}))),
            None
        );
        assert_eq!(extract_target_id("delete_post", &None), None);
        assert_eq!(
            extract_target_id("delete_post", &Some(HashMap::new())),
            None
        );
    }

    /// 対象のIDを必須の引数に持つツールは、どれも`target_id_key`がその
    /// キーを返す（ツールを足したときの記録漏れを防ぐ。#755）
    /// WordPressのエラーの形でない応答の本文は、呼び出し元には返すが、監査
    /// ログには残さない（#910）
    #[tokio::test]
    async fn test_raw_response_body_is_not_audited() {
        let (base_url, _) =
            spawn_fixed_response_server("403 Forbidden", "<p>blocked: secret</p>".to_string())
                .await;
        let handler = handler_for_local_server(base_url);
        let error = call_tool_with(
            &handler,
            "delete_item",
            serde_json::json!({"type": "post", "id": 7}),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("secret"), "{error}");
        let entries = handler.audit_logger.get_all_entries().await;
        let logged = &entries.last().unwrap().metadata["error"];
        assert!(logged.contains("403"), "{logged}");
        assert!(logged.contains("response body not recorded"), "{logged}");
        assert!(!logged.contains("secret"), "{logged}");

        // WordPressのエラーの文は、今までどおり残す
        let error = McpError::ExternalApi(format_wp_error(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"code":"rest_post_invalid_id","message":"Invalid post ID."}"#,
        ));
        assert!(error
            .audit_text()
            .contains("Invalid post ID. (rest_post_invalid_id)"));

        // 解析のエラーの文にある応答の値も残さない（PR #944のレビュー）
        let error = client::parse_success_body::<crate::handlers::wordpress::types::WordPressPost>(
            br#"{"id":"secret","status":"publish"}"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("secret"), "{error}");
        let logged = error.audit_text();
        assert!(logged.contains("could not be parsed"), "{logged}");
        assert!(logged.contains("response body not recorded"), "{logged}");
        assert!(!logged.contains("secret"), "{logged}");
        // カテゴリー・タグの項目と、設定の応答も同じ（PR #946のレビュー）
        let error = terms::term_item::<types::WordPressCategory>(serde_json::json!({
            "id": "secret"
        }))
        .unwrap_err();
        assert!(error.to_string().contains("secret"), "{error}");
        assert!(!error.audit_text().contains("secret"));
        let error = McpError::from(
            serde_json::from_value::<types::WordPressSettings>(serde_json::json!({
                "posts_per_page": "secret"
            }))
            .unwrap_err(),
        );
        assert!(error.to_string().contains("secret"), "{error}");
        let logged = error.audit_text();
        assert!(logged.contains("Serialization error"), "{logged}");
        assert!(!logged.contains("secret"), "{logged}");
    }

    #[tokio::test]
    async fn test_target_id_key_covers_every_tool_with_a_target() {
        const TARGET_KEYS: &[&str] = &[
            "post_id",
            "media_id",
            "term_id",
            "comment_id",
            "page_id",
            "posts_page_id",
            "menu_id",
            "item_id",
        ];
        let handler = handler_with_all_tools();
        for tool in handler.list_tools().await.unwrap() {
            let required: Vec<&str> = tool.input_schema["required"]
                .as_array()
                .map(|keys| keys.iter().filter_map(|k| k.as_str()).collect())
                .unwrap_or_default();
            // 一覧・作成で、`post_id`が絞り込み・関連先のツールは除く
            let not_a_target = ["get_comments", "create_comment"].contains(&tool.name.as_str());
            if !not_a_target && required.iter().any(|key| TARGET_KEYS.contains(key)) {
                let key = target_id_key(&tool.name)
                    .unwrap_or_else(|| panic!("{} has no target id key", tool.name));
                assert!(required.contains(&key), "{}: {key}", tool.name);
            }
            // 対象のキーは、ツールの引数にある
            if let Some(key) = target_id_key(&tool.name) {
                assert!(
                    tool.input_schema["properties"].get(key).is_some(),
                    "{}: {key}",
                    tool.name
                );
            }
        }
    }

    #[tokio::test]
    async fn test_call_tool_audits_mutating_tool_including_on_failure() {
        // "delete_"接頭辞を持つツール名はmutatingと判定されるため、
        // 存在しないツール名でcatch-allのToolNotFoundになる場合でも
        // （ネットワークI/Oなしで）監査ログに失敗エントリが記録される
        // ことを確認する。
        let handler = rate_limited_handler(RateLimitConfig::default());
        let mut args = HashMap::new();
        args.insert("post_id".to_string(), serde_json::json!(7));

        let result = handler
            .call_tool(ToolCallParams {
                name: "delete_fake_thing_for_test".to_string(),
                arguments: Some(args),
            })
            .await;
        assert!(matches!(result, Err(McpError::ToolNotFound(_))));

        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, AuditLevel::Error);
        assert_eq!(entries[0].result, Some("FAILURE".to_string()));
        assert_eq!(
            entries[0].action,
            Some("delete_fake_thing_for_test".to_string())
        );
        // 知らないツールは、操作の対象が分からないので記録しない（#755）
        assert_eq!(entries[0].metadata.get("target_id"), None);
        assert!(entries[0].metadata.contains_key("error"));

        // 送る前に断った呼び出しも、操作に使うキーのIDで記録する。余分な
        // `id`は使わない（#755）
        let result = call_tool_with(
            &handler,
            "update_post",
            serde_json::json!({"post_id": 42, "id": 7, "tags": [7.5]}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(_))),
            "{result:?}"
        );
        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].action, Some("update_post".to_string()));
        assert_eq!(entries[1].result, Some("FAILURE".to_string()));
        assert_eq!(
            entries[1].metadata.get("target_id"),
            Some(&"42".to_string())
        );
    }

    /// 読み取りのツールも、呼び出し元・所要時間と一緒に記録する（#55）
    #[tokio::test]
    async fn test_call_tool_audits_read_tools_with_caller() {
        let handler = rate_limited_handler(RateLimitConfig::default());
        let call = || {
            handler.call_tool(ToolCallParams {
                name: "get_fake_thing_for_test".to_string(),
                arguments: None,
            })
        };

        let caller = crate::mcp::Caller::new("api_key:reader", crate::mcp::ToolAccess::All)
            .with_subject(Some("user-1".to_string()))
            .with_ip_address(Some("192.0.2.1".to_string()));
        let result = crate::mcp::with_caller(caller, call()).await;
        assert!(matches!(result, Err(McpError::ToolNotFound(_))));
        // 呼び出し元が分からない（STDIO等）場合は`local`
        let _ = call().await;

        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].user_id.as_deref(), Some("api_key:reader"));
        assert_eq!(
            entries[0].metadata.get("subject").map(String::as_str),
            Some("user-1")
        );
        assert!(entries[0].metadata.contains_key("duration_ms"));
        assert_eq!(entries[0].ip_address.as_deref(), Some("192.0.2.1"));
        assert_eq!(entries[0].result.as_deref(), Some("FAILURE"));
        assert_eq!(
            entries[0].action.as_deref(),
            Some("get_fake_thing_for_test")
        );
        assert_eq!(entries[1].user_id.as_deref(), Some("local"));
        assert!(!entries[1].metadata.contains_key("subject"));
    }

    #[tokio::test]
    async fn test_call_tool_audits_upload_rejected_by_validation() {
        // アーム内の`?`で返る検証エラー（MIME偽装の試み等）も監査ログに
        // 残ること
        let handler = rate_limited_handler(RateLimitConfig::default());
        use base64::{engine::general_purpose, Engine as _};
        let mut args = HashMap::new();
        args.insert(
            "file_data".to_string(),
            serde_json::json!(general_purpose::STANDARD.encode(b"<script>x</script>")),
        );
        args.insert("filename".to_string(), serde_json::json!("x.html"));
        args.insert("mime_type".to_string(), serde_json::json!("image/png"));

        let result = handler
            .call_tool(ToolCallParams {
                name: "upload_media".to_string(),
                arguments: Some(args),
            })
            .await;
        assert!(matches!(result, Err(McpError::InvalidParams(_))));

        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].action, Some("upload_media".to_string()));
        assert_eq!(entries[0].result, Some("FAILURE".to_string()));
    }

    /// ツールの`post_type`には、許した型だけを見せる
    #[tokio::test]
    async fn test_tools_list_only_allowed_post_types() {
        let handler = handler_for_local_server("http://127.0.0.1:9".to_string());
        let tools = handler.list_tools().await.unwrap();
        let enum_of = |name: &str| {
            tools.iter().find(|t| t.name == name).unwrap().input_schema["properties"]["post_type"]
                ["enum"]
                .clone()
        };
        assert_eq!(
            enum_of("get_post"),
            serde_json::json!(["post", "page", "product"])
        );
        assert_eq!(
            enum_of("update_post"),
            serde_json::json!(["post", "page", "product"])
        );
        assert_eq!(
            enum_of("get_posts"),
            serde_json::json!(["post", "page", "all", "product"])
        );

        // 許していなければ、post・page（get_postsはallも）だけ
        let plain = rate_limited_handler(RateLimitConfig::default());
        let tools = plain.list_tools().await.unwrap();
        let get_posts = tools.iter().find(|t| t.name == "get_posts").unwrap();
        assert_eq!(
            get_posts.input_schema["properties"]["post_type"]["enum"],
            serde_json::json!(["post", "page", "all"])
        );
        let get_post = tools.iter().find(|t| t.name == "get_post").unwrap();
        assert_eq!(
            get_post.input_schema["properties"]["post_type"]["enum"],
            serde_json::json!(["post", "page"])
        );
    }

    #[test]
    fn test_try_new_rejects_bad_post_types() {
        for post_type in ["Product", "page", "a/b"] {
            let config: WordPressConfig = toml::from_str(&format!(
                "url = \"https://example.com\"\nenabled = true\nusername = \"u\"\npassword = \"p\"\npost_types = [\"{post_type}\"]\n"
            ))
            .unwrap();
            let err = WordPressHandler::try_new(config).unwrap_err();
            assert!(
                err.contains("is not a custom post type name"),
                "{post_type}: {err}"
            );
        }
    }

    /// 実行してよいabilityの名前の誤りは、起動の時に断る（#885）
    #[test]
    fn test_try_new_rejects_bad_abilities() {
        let config = |pattern: &str| -> WordPressConfig {
            toml::from_str(&format!(
                "url = \"https://example.com\"\nenabled = true\nusername = \"u\"\npassword = \"p\"\nabilities = [\"{pattern}\"]\n"
            ))
            .unwrap()
        };
        for pattern in ["*", "yoast-seo", "Yoast/x"] {
            let err = WordPressHandler::try_new(config(pattern)).unwrap_err();
            assert!(err.contains("is not an ability name"), "{pattern}: {err}");
        }
        assert!(WordPressHandler::try_new(config("yoast-seo/*")).is_ok());
    }

    // ---- #644: リソースのテンプレート ----

    /// サイトのURLの問い合わせ・フラグメントは断る。サブディレクトリはよい
    /// （#759。REST APIのパスが問い合わせの一部になるため）
    #[test]
    fn test_try_new_rejects_query_and_fragment_in_url() {
        let config = |url: &str| WordPressConfig {
            url: url.to_string(),
            username: "test".to_string(),
            password: "test".to_string(),
            enabled: Some(true),
            timeout_seconds: Some(30),
            rate_limit: Some(RateLimitConfig::default()),
            encrypted_credentials: None,
            keyring: None,
            upload_allowed_dirs: None,
            post_types: None,
            abilities: None,
            rest_namespaces: None,
            tool_groups: Some(vec!["all".to_string()]),
            debug_log: None,
            default_site: None,
            sites: Default::default(),
        };
        for url in [
            "https://example.com/blog?lang=ja",
            "https://example.com/?",
            "https://example.com/blog#top",
        ] {
            let err = WordPressHandler::try_new(config(url)).unwrap_err();
            assert!(err.contains("query"), "{url}: {err}");
        }
        let handler = WordPressHandler::try_new(config("https://example.com/blog")).unwrap();
        assert_eq!(handler.base_url, "https://example.com/blog");
    }

    /// `isError: true`の結果は、`Ok`でも監査ログに失敗として残す（#759）
    #[tokio::test]
    async fn test_call_tool_audits_is_error_result_as_failure() {
        let base = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/categories",
                "200 OK\r\nX-WP-Total: 0\r\nX-WP-TotalPages: 1",
                "[]".to_string(),
            ),
            ("/wp-json/", "503 Service Unavailable", "{}".to_string()),
        ])
        .await;
        let handler = handler_for_local_server(base);
        let result = call_tool_with(
            &handler,
            "check_site",
            serde_json::json!({"check": "connection"}),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], true);
        let result = call_tool_with(
            &handler,
            "get_terms",
            serde_json::json!({"taxonomy": "category"}),
        )
        .await
        .unwrap();
        assert_eq!(result["isError"], false);

        let entries = handler.audit_logger.get_all_entries().await;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].result, Some("FAILURE".to_string()));
        assert_eq!(entries[0].level, AuditLevel::Error);
        assert_eq!(entries[1].result, Some("SUCCESS".to_string()));
    }
}
