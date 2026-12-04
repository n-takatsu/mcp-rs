//! 一覧のツールの引数と、一覧の結果の文字列

use super::*;

/// `get_posts`の`status`引数（#625）。WordPressの投稿の状態の名前
/// （英小文字・`_`・`-`）か`any`を、カンマ区切りで受ける。URLに入れる
/// ので、ほかの文字は断る
pub(super) fn post_status_filter_arg(
    args: &HashMap<String, serde_json::Value>,
) -> Result<Option<String>, McpError> {
    let Some(value) = args.get("status") else {
        return Ok(None);
    };
    let Some(status) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(McpError::InvalidParams(
            "status must be a non-empty string, e.g. 'future' or 'future,draft'".to_string(),
        ));
    };
    let valid = status.split(',').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')
    });
    if !valid {
        return Err(McpError::InvalidParams(format!(
            "status '{}' is not valid: use post statuses such as 'publish', 'future', 'draft', 'pending', 'private' or 'any', separated by commas",
            status
        )));
    }
    Ok(Some(status.to_string()))
}

/// 検索・絞り込み・ページを指定したときに、1ページで返す件数の既定（#637）
pub(super) const DEFAULT_LIST_PER_PAGE: u32 = 20;

/// `get_posts`・`get_pages`の検索・絞り込み・ページ（#637）。値はURLに入れる
/// ので、`post_list_query_arg`で形を確かめてから作る
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct PostListQuery {
    /// 投稿の状態（#625）
    pub(super) status: Option<String>,
    pub(super) search: Option<String>,
    pub(super) categories: Vec<u64>,
    pub(super) tags: Vec<u64>,
    pub(super) author: Option<u64>,
    /// この日時より後（サイトのタイムゾーン、ISO8601）
    pub(super) after: Option<String>,
    /// この日時より前
    pub(super) before: Option<String>,
    /// この日時より後に更新した（#783。長く更新していない記事を探す）
    pub(super) modified_after: Option<String>,
    /// この日時より前に更新した
    pub(super) modified_before: Option<String>,
    pub(super) orderby: Option<String>,
    pub(super) order: Option<String>,
    pub(super) per_page: Option<u32>,
    pub(super) page: Option<u32>,
}

impl PostListQuery {
    /// 検索・絞り込み・ページのどれかを指定したか。指定したら、全件ではなく、
    /// そのページだけを読む。`status`だけなら、今までどおり全件（#625）
    pub(super) fn is_single_page(&self) -> bool {
        self.search.is_some()
            || !self.categories.is_empty()
            || !self.tags.is_empty()
            || self.author.is_some()
            || self.after.is_some()
            || self.before.is_some()
            || self.modified_after.is_some()
            || self.modified_before.is_some()
            || self.orderby.is_some()
            || self.order.is_some()
            || self.per_page.is_some()
            || self.page.is_some()
    }

    /// 一覧のURLに付ける問い合わせ（`per_page`・`page`を除く）。値は
    /// URLの形に符号化する
    pub(super) fn query_string(&self) -> String {
        let join = |ids: &[u64]| ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        let pairs = [
            ("status", self.status.clone()),
            ("search", self.search.clone()),
            (
                "categories",
                (!self.categories.is_empty()).then(|| join(&self.categories)),
            ),
            ("tags", (!self.tags.is_empty()).then(|| join(&self.tags))),
            ("author", self.author.map(|a| a.to_string())),
            ("after", self.after.clone()),
            ("before", self.before.clone()),
            ("modified_after", self.modified_after.clone()),
            ("modified_before", self.modified_before.clone()),
            ("orderby", self.orderby.clone()),
            ("order", self.order.clone()),
        ];
        for (key, value) in pairs {
            if let Some(value) = value {
                query.append_pair(key, &value);
            }
        }
        query.finish()
    }
}

/// 1ページだけを読んだときの、ページの情報（#637）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ListPage {
    pub(super) page: u32,
    pub(super) per_page: u32,
    pub(super) total_pages: u32,
    pub(super) total: u64,
}

/// `get_posts`・`get_pages`の引数から、検索・絞り込み・ページを読む（#637）。
/// `with_taxonomies`が偽（固定ページ）なら、`categories`・`tags`を断る
pub(super) fn post_list_query_arg(
    args: &HashMap<String, serde_json::Value>,
    with_taxonomies: bool,
) -> Result<PostListQuery, McpError> {
    let invalid = |message: String| McpError::InvalidParams(message);
    let positive = |name: &str| -> Result<Option<u64>, McpError> {
        match args.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .filter(|n| *n > 0)
                .map(Some)
                .ok_or_else(|| invalid(format!("{name} must be a positive integer"))),
        }
    };
    let ids = |name: &str| -> Result<Vec<u64>, McpError> {
        let Some(value) = args.get(name) else {
            return Ok(Vec::new());
        };
        if !with_taxonomies {
            return Err(invalid(format!("pages have no {name}")));
        }
        let values = match value {
            serde_json::Value::Array(values) => values.clone(),
            other => vec![other.clone()],
        };
        if values.is_empty() || values.len() > 100 {
            return Err(invalid(format!("{name} must list 1 to 100 IDs")));
        }
        values
            .iter()
            .map(|v| {
                positive_integer_id(v)
                    .ok_or_else(|| invalid(format!("{name} must be positive integer IDs")))
            })
            .collect()
    };
    let text = |name: &str| -> Result<Option<String>, McpError> {
        match args.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| Some(s.to_string()))
                .ok_or_else(|| invalid(format!("{name} must be a non-empty string"))),
        }
    };
    // 日時（ISO8601）。日付だけなら、その日の0時にする
    let datetime = |name: &str| -> Result<Option<String>, McpError> {
        let Some(value) = text(name)? else {
            return Ok(None);
        };
        let looks_like_datetime = value.len() >= 10
            && value.len() <= 35
            && value.as_bytes()[..10].iter().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    *b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
            && value
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | ':' | 'T' | '+' | 'Z' | '.'));
        if !looks_like_datetime {
            return Err(invalid(format!(
                "{name} must be a date or date-time in ISO8601, e.g. '2026-11-01' or '2026-11-01T09:00:00'"
            )));
        }
        Ok(Some(if value.len() == 10 {
            format!("{value}T00:00:00")
        } else {
            value
        }))
    };

    let search = text("search")?;
    if search.as_ref().is_some_and(|s| s.chars().count() > 200) {
        return Err(invalid("search must be at most 200 characters".to_string()));
    }
    let orderby = text("orderby")?;
    if let Some(orderby) = &orderby {
        let mut allowed = vec![
            "date",
            "modified",
            "title",
            "id",
            "slug",
            "author",
            "relevance",
        ];
        if !with_taxonomies {
            allowed.push("menu_order");
        }
        if !allowed.contains(&orderby.as_str()) {
            return Err(invalid(format!(
                "orderby must be one of: {}",
                allowed.join(", ")
            )));
        }
        if orderby == "relevance" && search.is_none() {
            return Err(invalid("orderby 'relevance' needs search".to_string()));
        }
    }
    let order = text("order")?;
    if order.as_deref().is_some_and(|o| o != "asc" && o != "desc") {
        return Err(invalid("order must be 'asc' or 'desc'".to_string()));
    }
    let per_page = positive("per_page")?;
    if per_page.is_some_and(|n| n > 100) {
        return Err(invalid("per_page must be 1 to 100".to_string()));
    }
    let page = positive("page")?;
    if page.is_some_and(|n| n > u64::from(u32::MAX)) {
        return Err(invalid("page is too large".to_string()));
    }
    Ok(PostListQuery {
        status: post_status_filter_arg(args)?,
        search,
        categories: ids("categories")?,
        tags: ids("tags")?,
        author: positive("author")?,
        after: datetime("after")?,
        before: datetime("before")?,
        modified_after: datetime("modified_after")?,
        modified_before: datetime("modified_before")?,
        orderby,
        order,
        per_page: per_page.map(|n| n as u32),
        page: page.map(|n| n as u32),
    })
}

/// 一覧の結果の文（#637）。1ページだけを読んだときは、ページと総件数を添える
pub(super) fn list_result_text(
    kind: &str,
    items: &[WordPressPost],
    page: Option<ListPage>,
) -> String {
    let summary = serde_json::to_string_pretty(&summarize_posts(items))
        .unwrap_or_else(|_| format!("Failed to serialize {kind}"));
    match page {
        None => format!("Found {} {}:\n{}", items.len(), kind, summary),
        Some(page) => format!(
            "Found {} {} (page {} of {}, {} per page; {} in total):\n{}",
            items.len(),
            kind,
            page.page,
            page.total_pages.max(1),
            page.per_page,
            page.total,
            summary
        ),
    }
}

/// 投稿/固定ページの一覧を、各項目の要点（id・title・status・date・
/// modified・link・slug・抜粋）のみを含む簡潔なJSON配列にまとめる。
/// 本文全体を含めないのは出力サイズを抑えるため；抜粋は文字境界を
/// 跨がないよう安全に切り詰める。
pub(super) fn summarize_posts(posts: &[WordPressPost]) -> Vec<serde_json::Value> {
    posts
        .iter()
        .map(|post| {
            let excerpt = post
                .excerpt
                .as_ref()
                .map(|e| truncate_chars_with_ellipsis(&html_to_plain_text(&e.rendered), 200))
                .unwrap_or_default();

            serde_json::json!({
                "id": post.id,
                "title": post.title.rendered,
                "status": post.status,
                "date": post.date,
                "modified": post.modified,
                "link": post.link,
                "slug": post.slug.as_deref().map(decode_slug_for_display),
                "excerpt": excerpt,
            })
        })
        .collect()
}

/// メディア一覧を、各項目の要点（id・title・mime_type・source_url・
/// alt_text・date）のみを含む簡潔なJSON配列にまとめる。
pub(super) fn summarize_media(media_items: &[WordPressMedia]) -> Vec<serde_json::Value> {
    media_items
        .iter()
        .map(|media| {
            serde_json::json!({
                "id": media.id,
                "title": media.title.as_ref().map(|t| t.rendered.as_str()),
                "mime_type": media.mime_type,
                "source_url": media.source_url,
                "alt_text": media.alt_text,
                "date": media.date,
            })
        })
        .collect()
}

/// メディアにaltが無いか（空か空白だけ。#783）
pub(super) fn media_has_no_alt(media: &WordPressMedia) -> bool {
    media
        .alt_text
        .as_deref()
        .is_none_or(|alt| alt.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_summarize_posts_includes_expected_fields_and_safe_excerpt() {
        let long_excerpt = "あ".repeat(300);
        let posts = vec![WordPressPost {
            id: Some(328),
            date: Some("2026-01-01".to_string()),
            date_gmt: None,
            guid: None,
            modified: Some("2026-03-01T10:00:00".to_string()),
            modified_gmt: None,
            slug: Some("%e3%83%86%e3%82%b9%e3%83%88".to_string()), // "テスト"
            status: "publish".to_string(),
            post_type: None,
            link: Some("https://example.com/test".to_string()),
            title: WordPressContent {
                rendered: "Test Post".to_string(),
                raw: None,
                protected: false,
            },
            content: Some(WordPressContent {
                rendered: "full content".to_string(),
                raw: None,
                protected: false,
            }),
            excerpt: Some(WordPressContent {
                rendered: long_excerpt,
                raw: None,
                protected: false,
            }),
            author: None,
            featured_media: None,
            categories: None,
            tags: None,
            extra: Default::default(),
        }];

        let summary = summarize_posts(&posts);
        assert_eq!(summary.len(), 1);
        let item = &summary[0];
        assert_eq!(item["id"], 328);
        assert_eq!(item["title"], "Test Post");
        assert_eq!(item["status"], "publish");
        // 長く更新していない記事を探せるように、更新日も返す（#783）
        assert_eq!(item["modified"], "2026-03-01T10:00:00");
        assert_eq!(item["link"], "https://example.com/test");
        assert_eq!(item["slug"], "テスト");
        assert!(item["excerpt"].as_str().unwrap().ends_with('…'));
    }

    /// `missing_alt`は、画像だけを読み、altの空のものを返す（#783）
    #[tokio::test]
    async fn test_get_media_missing_alt() {
        let media = |id: u64, alt: &str| {
            let mut media = sample_media_json(id);
            media["alt_text"] = serde_json::json!(alt);
            media
        };
        // 画像だけの一覧（media_type=image）にしか応えない
        let base_url = spawn_routing_server(vec![(
            "/wp-json/wp/v2/media?media_type=image&",
            "200 OK",
            serde_json::json!([media(1, "A cat"), media(2, ""), media(3, "  ")]).to_string(),
        )])
        .await;
        let handler = handler_for_local_server(base_url);
        let result = call_tool_with(
            &handler,
            "get_media",
            serde_json::json!({"missing_alt": true}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Found 2 images without alt text"),
            "{text}"
        );
        assert!(
            text.contains("\"id\": 2") && text.contains("\"id\": 3"),
            "{text}"
        );
        assert!(!text.contains("\"id\": 1"), "{text}");
        assert!(text.contains("update_media"), "{text}");

        let refused = invalid_params_message(
            call_tool_with(
                &handler,
                "get_media",
                serde_json::json!({"missing_alt": "yes"}),
            )
            .await,
        );
        assert!(
            refused.contains("missing_alt must be true or false"),
            "{refused}"
        );
    }

    #[test]
    fn test_summarize_media_includes_expected_fields() {
        let media = vec![WordPressMedia {
            id: Some(42),
            date: Some("2026-01-01".to_string()),
            date_gmt: None,
            guid: None,
            modified: None,
            modified_gmt: None,
            slug: None,
            status: "inherit".to_string(),
            media_type: None,
            link: None,
            title: Some(WordPressContent {
                rendered: "Test Image".to_string(),
                raw: None,
                protected: false,
            }),
            author: None,
            comment_status: None,
            ping_status: None,
            template: None,
            description: None,
            caption: None,
            alt_text: Some("A test image".to_string()),
            mime_type: Some("image/png".to_string()),
            media_details: None,
            post: None,
            source_url: Some("https://example.com/test.png".to_string()),
        }];

        let summary = summarize_media(&media);
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0]["id"], 42);
        assert_eq!(summary[0]["title"], "Test Image");
        assert_eq!(summary[0]["mime_type"], "image/png");
        assert_eq!(summary[0]["source_url"], "https://example.com/test.png");
        assert_eq!(summary[0]["alt_text"], "A test image");
    }

    #[test]
    fn test_post_status_filter_arg() {
        let args = |value: serde_json::Value| -> HashMap<String, serde_json::Value> {
            [("status".to_string(), value)].into_iter().collect()
        };
        assert_eq!(post_status_filter_arg(&HashMap::new()).unwrap(), None);
        for ok in ["future", "future,draft", "any", " publish "] {
            assert_eq!(
                post_status_filter_arg(&args(serde_json::json!(ok))).unwrap(),
                Some(ok.trim().to_string())
            );
        }
        // URLに入る値なので、状態の名前以外は断る
        for bad in [
            serde_json::json!("future&per_page=1"),
            serde_json::json!("future,"),
            serde_json::json!("Future"),
            serde_json::json!(""),
            serde_json::json!(3),
        ] {
            assert!(
                matches!(
                    post_status_filter_arg(&args(bad.clone())),
                    Err(McpError::InvalidParams(_))
                ),
                "{}",
                bad
            );
        }
    }

    #[test]
    fn test_post_list_query_arg() {
        // 何も無ければ、今までどおり全件
        let query = post_list_query_arg(&HashMap::new(), true).unwrap();
        assert_eq!(query, PostListQuery::default());
        assert!(!query.is_single_page());
        // statusだけも、全件（#625）
        let query =
            post_list_query_arg(&list_args(serde_json::json!({"status": "future"})), true).unwrap();
        assert!(!query.is_single_page());

        let query = post_list_query_arg(
            &list_args(serde_json::json!({
                "search": " hello world ",
                "categories": [3, 4],
                "tags": 7,
                "author": 2,
                "after": "2026-11-01",
                "before": "2026-11-30T23:59:59",
                "orderby": "relevance",
                "order": "asc",
                "per_page": 5,
                "page": 2
            })),
            true,
        )
        .unwrap();
        assert!(query.is_single_page());
        assert_eq!(query.search.as_deref(), Some("hello world"));
        assert_eq!(query.categories, vec![3, 4]);
        assert_eq!(query.tags, vec![7]);
        assert_eq!(query.after.as_deref(), Some("2026-11-01T00:00:00"));
        assert_eq!(query.before.as_deref(), Some("2026-11-30T23:59:59"));
        assert_eq!((query.per_page, query.page), (Some(5), Some(2)));

        // 長く更新していない記事を探す（#783）。1ページだけを読み、更新日で送る
        let query = post_list_query_arg(
            &list_args(serde_json::json!({"modified_before": "2025-12-01"})),
            true,
        )
        .unwrap();
        assert!(query.is_single_page());
        assert_eq!(
            query.query_string(),
            "modified_before=2025-12-01T00%3A00%3A00"
        );
        let query = post_list_query_arg(
            &list_args(serde_json::json!({"modified_after": "2026-01-01T09:00:00"})),
            true,
        )
        .unwrap();
        assert_eq!(query.modified_after.as_deref(), Some("2026-01-01T09:00:00"));

        for (bad, why) in [
            (
                serde_json::json!({"modified_before": "a year ago"}),
                "ISO8601",
            ),
            (serde_json::json!({"categories": [0]}), "positive integer"),
            (serde_json::json!({"categories": []}), "1 to 100"),
            (serde_json::json!({"author": -1}), "positive integer"),
            (serde_json::json!({"after": "last week"}), "ISO8601"),
            (serde_json::json!({"after": "2026-11-01&x=1"}), "ISO8601"),
            (serde_json::json!({"orderby": "rand"}), "orderby must be"),
            (serde_json::json!({"orderby": "relevance"}), "needs search"),
            (serde_json::json!({"order": "up"}), "'asc' or 'desc'"),
            (serde_json::json!({"per_page": 101}), "1 to 100"),
            (serde_json::json!({"page": 0}), "positive integer"),
            (serde_json::json!({"search": ""}), "non-empty"),
            (
                serde_json::json!({"search": "x".repeat(201)}),
                "200 characters",
            ),
        ] {
            match post_list_query_arg(&list_args(bad.clone()), true) {
                Err(McpError::InvalidParams(msg)) => assert!(msg.contains(why), "{bad}: {msg}"),
                other => panic!("{bad}: {other:?}"),
            }
        }
        // 固定ページには、カテゴリー・タグが無い。menu_orderで並べられる
        assert!(post_list_query_arg(&list_args(serde_json::json!({"tags": [1]})), false).is_err());
        assert!(post_list_query_arg(
            &list_args(serde_json::json!({"orderby": "menu_order"})),
            false
        )
        .is_ok());
        assert!(post_list_query_arg(
            &list_args(serde_json::json!({"orderby": "menu_order"})),
            true
        )
        .is_err());
    }

    #[test]
    fn test_post_list_query_string_is_encoded() {
        let query = PostListQuery {
            status: Some("publish".to_string()),
            search: Some("Rust & MCP 日本語".to_string()),
            categories: vec![3, 4],
            after: Some("2026-11-01T00:00:00+09:00".to_string()),
            ..Default::default()
        };
        let encoded = query.query_string();
        assert_eq!(
            encoded,
            "status=publish&search=Rust+%26+MCP+%E6%97%A5%E6%9C%AC%E8%AA%9E&categories=3%2C4&after=2026-11-01T00%3A00%3A00%2B09%3A00"
        );
        assert_eq!(PostListQuery::default().query_string(), "");
    }

    #[test]
    fn test_list_result_text() {
        assert!(list_result_text("posts", &[], None).starts_with("Found 0 posts:"));
        let page = ListPage {
            page: 2,
            per_page: 5,
            total_pages: 3,
            total: 12,
        };
        assert!(list_result_text("posts", &[], Some(page))
            .starts_with("Found 0 posts (page 2 of 3, 5 per page; 12 in total):"));
    }
}
