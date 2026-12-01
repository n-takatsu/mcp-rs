//! WordPressのREST APIの型と、ツールの引数の型

use super::*;

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressPost {
    pub id: Option<u64>,
    pub date: Option<String>,
    pub date_gmt: Option<String>,
    pub guid: Option<WordPressGuid>,
    pub modified: Option<String>,
    pub modified_gmt: Option<String>,
    pub slug: Option<String>,
    pub status: String,
    #[serde(rename = "type")]
    pub post_type: Option<String>,
    pub link: Option<String>,
    /// タイトル。`title`に対応していない投稿タイプ（#642で使えるようにした
    /// カスタム投稿タイプ等）では応答にないため、空として読む（#684）
    #[serde(default)]
    pub title: WordPressContent,
    /// 本文。`editor`に対応していない投稿タイプでは応答にないため`None`
    /// （空の本文とは区別する。#684）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<WordPressContent>,
    pub excerpt: Option<WordPressContent>,
    pub author: Option<u64>,
    pub featured_media: Option<u64>,
    pub categories: Option<Vec<u64>>,
    pub tags: Option<Vec<u64>>,
    /// ほかの項目（独自のタクソノミーの項目等、#642）。読むだけで、書き出さない
    #[serde(flatten, default, skip_serializing)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressGuid {
    pub rendered: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WordPressContent {
    pub rendered: String,
    /// 編集用の原文（Gutenbergのブロック区切り等を含む）。WordPressは
    /// `context=edit`で取得した場合にのみ返す。`None`のときはシリアライズ
    /// しない（このフィールドを持たなかった頃と送信内容を変えないため）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    #[serde(default)]
    pub protected: bool,
}

/// 投稿・固定ページのリビジョン（#641）
#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressRevision {
    pub id: u64,
    /// リビジョンの元の投稿のID
    #[serde(default)]
    pub parent: u64,
    /// 書いた人（ユーザーのID）
    #[serde(default)]
    pub author: u64,
    #[serde(default)]
    pub date: Option<String>,
    /// タイトル・本文。WordPressは、親の投稿タイプが対応する項目だけを返す
    /// ので、`title`・`editor`に対応していない型では無い（#774）
    #[serde(default)]
    pub title: Option<WordPressContent>,
    #[serde(default)]
    pub content: Option<WordPressContent>,
    #[serde(default)]
    pub excerpt: Option<WordPressContent>,
}

/// WordPressのコメント。コメントした人のメールアドレス・IPアドレスは、
/// 管理（承認・スパム・返信）に要らないので、読まない・出さない（#639）
#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressComment {
    pub id: Option<u64>,
    pub post: u64,
    /// 返信先のコメントのID（返信でなければ0）
    #[serde(default)]
    pub parent: u64,
    /// `approved`・`hold`・`spam`・`trash`
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    pub content: HashMap<String, String>,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub link: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressMedia {
    pub id: Option<u64>,
    pub date: Option<String>,
    pub date_gmt: Option<String>,
    pub guid: Option<WordPressGuid>,
    pub modified: Option<String>,
    pub modified_gmt: Option<String>,
    pub slug: Option<String>,
    pub status: String,
    #[serde(rename = "type")]
    pub media_type: Option<String>,
    pub link: Option<String>,
    pub title: Option<WordPressContent>,
    pub author: Option<u64>,
    pub comment_status: Option<String>,
    pub ping_status: Option<String>,
    pub template: Option<String>,
    pub description: Option<WordPressContent>,
    pub caption: Option<WordPressContent>,
    pub alt_text: Option<String>,
    pub mime_type: Option<String>,
    pub media_details: Option<serde_json::Value>,
    pub post: Option<u64>,
    pub source_url: Option<String>,
}

/// WordPress media update parameters
#[derive(Debug, Clone, Default)]
pub struct MediaUpdateParams {
    pub title: Option<String>,
    pub alt_text: Option<String>,
    pub caption: Option<String>,
    pub description: Option<String>,
    pub post: Option<u64>, // 添付先の投稿ID
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressHealthCheck {
    pub site_accessible: bool,
    pub rest_api_available: bool,
    pub authentication_valid: bool,
    pub permissions_adequate: bool,
    /// メディアの一覧を読めたか。名前に反して、アップロードの権限
    /// （`upload_files`）は確かめていない（#759）
    pub media_upload_possible: bool,
    pub error_details: Vec<String>,
    pub site_info: Option<WordPressSiteInfo>,
    /// mcp-rs自身のログ出力先の状態（WordPressサイトとは無関係だが、
    /// 接続トラブル時の切り分けに有用なため含める）
    pub log_destination: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressSiteInfo {
    pub name: String,
    pub description: String,
    pub url: String,
    pub admin_email: Option<String>,
    pub timezone_string: Option<String>,
    pub date_format: Option<String>,
    pub time_format: Option<String>,
    pub start_of_week: Option<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressSettings {
    pub title: Option<String>,
    pub description: Option<String>,
    pub timezone: Option<String>,
    pub date_format: Option<String>,
    pub time_format: Option<String>,
    pub start_of_week: Option<u8>,
    pub language: Option<String>,
    pub use_smilies: Option<bool>,
    pub default_category: Option<u64>,
    pub default_post_format: Option<String>,
    pub posts_per_page: Option<u64>,
    pub show_on_front: Option<String>, // "posts" or "page"
    pub page_on_front: Option<u64>,    // Static front page ID
    pub page_for_posts: Option<u64>,   // Posts page ID
    pub default_ping_status: Option<String>,
    pub default_comment_status: Option<String>,
}

/// WordPress settings update parameters
#[derive(Debug, Clone, Default)]
pub struct SettingsUpdateParams {
    pub title: Option<String>,
    pub description: Option<String>,
    pub timezone: Option<String>,
    pub show_on_front: Option<String>, // "posts" or "page"
    pub page_on_front: Option<u64>,    // Static front page
    pub page_for_posts: Option<u64>,   // Blog posts page
    pub posts_per_page: Option<u64>,
    pub default_category: Option<u64>,
    pub language: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressCategory {
    pub id: Option<u64>,
    pub count: Option<u64>,
    pub description: String,
    pub link: Option<String>,
    pub name: String,
    pub slug: String,
    pub taxonomy: Option<String>,
    pub parent: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WordPressTag {
    pub id: Option<u64>,
    pub count: Option<u64>,
    pub description: String,
    pub link: Option<String>,
    pub name: String,
    pub slug: String,
    pub taxonomy: Option<String>,
}

/// WordPress post creation parameters
#[derive(Debug, Clone)]
pub struct PostCreateParams {
    pub title: String,
    pub content: String,
    pub post_type: String,    // "post" or "page"
    pub status: String,       // "publish", "draft", "private", "future"
    pub date: Option<String>, // 予約投稿用の日時 (ISO8601形式)
    pub categories: Option<Vec<u64>>,
    pub tags: Option<Vec<u64>>,
    pub featured_media_id: Option<u64>,
    pub meta: Option<HashMap<String, String>>, // SEOメタデータ等
    /// URLのスラッグ。`None`のときは送らず、WordPressがタイトルから作る
    pub slug: Option<String>,
    /// 抜粋（#759）。`None`のときは送らず、WordPressが本文から作る
    pub excerpt: Option<String>,
    /// タクソノミーの項目（#642）。キーはタクソノミーの`rest_base`
    /// （例: `product_cat`）、値は項目のID
    pub terms: Option<std::collections::BTreeMap<String, Vec<u64>>>,
}

/// WordPress post update parameters
#[derive(Debug, Clone, Default)]
pub struct PostUpdateParams {
    pub title: Option<String>,
    pub content: Option<String>,
    /// 抜粋（#774。`review_post_seo`のプロンプトが直させる）
    pub excerpt: Option<String>,
    pub status: Option<String>,
    /// 公開日時（ISO8601、サイトのタイムゾーン、#625）。未来の日時と
    /// `status: "future"`で、既存の投稿を予約投稿にする
    pub date: Option<String>,
    pub categories: Option<Vec<u64>>,
    pub tags: Option<Vec<u64>>,
    pub featured_media_id: Option<u64>,
    pub meta: Option<HashMap<String, String>>,
    /// URLのスラッグ。WordPressはタイトルを変えてもスラッグを変えない
    pub slug: Option<String>,
    /// タクソノミーの項目（#642）。`PostCreateParams::terms`と同じ。渡した
    /// タクソノミーの項目を、この一覧に置き換える
    pub terms: Option<std::collections::BTreeMap<String, Vec<u64>>>,
}

impl Default for PostCreateParams {
    fn default() -> Self {
        Self {
            title: String::new(),
            content: String::new(),
            post_type: "post".to_string(),
            // 意図しない公開を避けるため、既定は下書き
            status: "draft".to_string(),
            date: None,
            categories: None,
            tags: None,
            featured_media_id: None,
            meta: None,
            slug: None,
            excerpt: None,
            terms: None,
        }
    }
}
