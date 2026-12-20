//! 公開の前に、SNSで共有されたときの見え方を確かめる（#836）
//!
//! SNSは、ページのOGP（`og:title`・`og:description`・`og:image`）を読んで、
//! タイトル・説明・画像のカードを出す。WordPress本体はOGPを出さず、テーマか
//! SEOプラグインが出す。ここでは、Yoast SEOの値（`yoast_head_json`）があれば
//! それを、無ければ、それらが普通に使う記事のタイトル・抜粋・アイキャッチを
//! 組み立てて返し、足りないものを警告する。ページは取りに行かない（下書きは
//! ログインしないと見られない）

use super::*;

/// SNSが勧める画像の大きさ（px）。Facebook・Xの大きなカードの目安
const RECOMMENDED_IMAGE_SIZE: (u64, u64) = (1200, 630);

/// SNSで共有されたときに出る値
#[derive(Debug, Default, PartialEq)]
struct SocialPreview {
    /// 値をどこから取ったか
    source: &'static str,
    title: String,
    description: String,
    image: Option<PreviewImage>,
}

/// SNSに出る画像
#[derive(Debug, PartialEq)]
struct PreviewImage {
    /// 画像のURL。読めなかったときは、メディアのIDの説明
    url: String,
    /// （幅, 高さ）。分からなければ`None`
    size: Option<(u64, u64)>,
}

/// 値の両端の空白を除き、続く空白（改行を含む）を1つにまとめる
fn squeeze_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 幅と高さ。どちらかが無いか0なら`None`
fn image_size(
    width: Option<&serde_json::Value>,
    height: Option<&serde_json::Value>,
) -> Option<(u64, u64)> {
    let width = width?.as_u64().filter(|w| *w > 0)?;
    let height = height?.as_u64().filter(|h| *h > 0)?;
    Some((width, height))
}

/// Yoast SEOが出す値（`yoast_head_json`）。Yoast SEOが無ければ`None`
fn yoast_preview(post: &WordPressPost) -> Option<SocialPreview> {
    let head = post.extra.get("yoast_head_json")?.as_object()?;
    let text = |key: &str| {
        head.get(key)
            .and_then(|value| value.as_str())
            .map(squeeze_whitespace)
            .unwrap_or_default()
    };
    // `og_*`が無ければ、Yoast SEOはページのタイトル・説明を使う
    let or = |first: String, second: &str| {
        if first.is_empty() {
            text(second)
        } else {
            first
        }
    };
    let image = head
        .get("og_image")
        .and_then(|images| images.as_array())
        .and_then(|images| images.first())
        .and_then(|image| {
            let url = image.get("url")?.as_str()?.to_string();
            Some(PreviewImage {
                size: image_size(image.get("width"), image.get("height")),
                url,
            })
        });
    Some(SocialPreview {
        source: "Yoast SEO (yoast_head_json)",
        title: or(text("og_title"), "title"),
        description: or(text("og_description"), "description"),
        image,
    })
}

/// 記事の値から組み立てる（テーマ・SEOプラグインが普通に使う値）。
/// 画像は`featured_image`（アイキャッチの、読めたメディア）から
fn post_preview(post: &WordPressPost, featured_image: Option<PreviewImage>) -> SocialPreview {
    // `html_to_plain_text`は`&amp;`等を戻さないので、文字参照も戻す（#909）
    let plain = |html: &str| {
        squeeze_whitespace(&super::post_structure::decode_entities(
            &html_to_plain_text(html),
        ))
    };
    SocialPreview {
        source: "the post's title, excerpt and featured image",
        title: plain(&post.title.rendered),
        description: post
            .excerpt
            .as_ref()
            .map(|excerpt| plain(&excerpt.rendered))
            .unwrap_or_default(),
        image: featured_image,
    }
}

/// メディアの画像（URLと大きさ）
fn media_image(media: &WordPressMedia) -> Option<PreviewImage> {
    let url = media.source_url.clone().filter(|url| !url.is_empty())?;
    let details = media.media_details.as_ref();
    Some(PreviewImage {
        size: image_size(
            details.and_then(|d| d.get("width")),
            details.and_then(|d| d.get("height")),
        ),
        url,
    })
}

/// 足りないもの・よくないものの警告。`has_featured_image`は、記事に
/// アイキャッチがあるか。SNSに出る画像とは別に見る（Yoast SEOは、
/// アイキャッチが無くても既定の画像を出せる。PR #882のレビュー）
fn preview_warnings(preview: &SocialPreview, has_featured_image: bool) -> Vec<String> {
    let mut warnings = Vec::new();
    if preview.title.is_empty() {
        warnings.push("The title is empty.".to_string());
    }
    if preview.description.is_empty() {
        warnings.push(
            "The description is empty: write an excerpt (excerpt in update_post). Without one, social media show no description or take text from the page.".to_string(),
        );
    }
    let (min_width, min_height) = RECOMMENDED_IMAGE_SIZE;
    if preview.image.is_some() && !has_featured_image {
        warnings.push(
            "The post has no featured image: the image above may be a default one (such as the SEO plugin's), the same for every post without one. To show an image for this post, set a featured image (set_featured_image, or featured_media_id in update_post).".to_string(),
        );
    }
    match &preview.image {
        None => warnings.push(
            "There is no image: set a featured image (set_featured_image, or featured_media_id in update_post). Without one, social media show no image, a small one, or one they pick from the page.".to_string(),
        ),
        Some(PreviewImage { size: None, .. }) => warnings.push(format!(
            "The size of the image is unknown: check that it is at least {min_width}x{min_height}."
        )),
        Some(PreviewImage {
            size: Some((width, height)),
            ..
        }) => {
            if *width < min_width || *height < min_height {
                warnings.push(format!(
                    "The image is {width}x{height}, smaller than {min_width}x{min_height}: social media may show it small or blurred."
                ));
            }
            if height > width {
                warnings.push(
                    "The image is taller than it is wide: social media crop it to about 1.91:1, so its top and bottom are cut off.".to_string(),
                );
            }
        }
    }
    warnings
}

/// 結果の文
fn social_preview_text(post: &WordPressPost, post_type: &str, preview: &SocialPreview) -> String {
    let or_empty = |text: &str| {
        if text.is_empty() {
            "(empty)".to_string()
        } else {
            format!("{text} ({} characters)", text.chars().count())
        }
    };
    let image = match &preview.image {
        None => "none".to_string(),
        Some(PreviewImage {
            url,
            size: Some((width, height)),
        }) => format!("{url} ({width}x{height})"),
        Some(PreviewImage { url, size: None }) => format!("{url} (size unknown)"),
    };
    let warnings = preview_warnings(preview, post.featured_media.is_some_and(|id| id > 0));
    let warnings = if warnings.is_empty() {
        "Warnings: none".to_string()
    } else {
        format!(
            "Warnings:\n{}",
            warnings
                .iter()
                .map(|warning| format!("- {warning}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    format!(
        "Social preview of {post_type} {} (Status: {}), from {}:\nTitle: {}\nDescription: {}\nImage: {}\n{}{}\nNote: WordPress itself does not output these tags (OGP); the theme or an SEO plugin does, and may use other values or a default image. After publishing, check the page with each service's own preview or debugging tool.",
        display_opt_id(post.id),
        post.status,
        preview.source,
        or_empty(&preview.title),
        or_empty(&preview.description),
        image,
        post_view_label(post)
            .map(|label| format!("{label}\n"))
            .unwrap_or_default(),
        warnings,
    )
}

impl WordPressHandler {
    /// `check_social_preview`（#836）。投稿を読み、SNSに出る値と警告を返す
    pub(super) async fn check_social_preview(
        &self,
        post_id: u64,
        post_type: &str,
    ) -> Result<String, McpError> {
        let post = self.get_post(post_id, post_type, false).await?;
        let preview = match yoast_preview(&post) {
            Some(preview) => preview,
            None => {
                let featured_image = match post.featured_media {
                    Some(media_id) if media_id > 0 => match self.get_media_item(media_id).await {
                        Ok(media) => media_image(&media),
                        // 読めなくても、画像が付いていることは伝える
                        Err(e) => {
                            warn!(
                                "Failed to read featured media {} for check_social_preview: {}",
                                media_id, e
                            );
                            Some(PreviewImage {
                                url: format!("media ID {media_id} (could not be read)"),
                                size: None,
                            })
                        }
                    },
                    _ => None,
                };
                post_preview(&post, featured_image)
            }
        };
        Ok(social_preview_text(&post, post_type, &preview))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post_json(extra: serde_json::Value) -> serde_json::Value {
        let mut post = serde_json::json!({
            "id": 7,
            "status": "draft",
            "type": "post",
            "link": "https://example.com/?p=7",
            "title": {"rendered": "Rust&#8217;s MCP"},
            "excerpt": {"rendered": "<p>Build an\n MCP server.</p>\n"},
            "featured_media": 0
        });
        for (key, value) in extra.as_object().unwrap() {
            post[key] = value.clone();
        }
        post
    }

    fn post(extra: serde_json::Value) -> WordPressPost {
        serde_json::from_value(post_json(extra)).unwrap()
    }

    fn image(width: u64, height: u64) -> Option<PreviewImage> {
        Some(PreviewImage {
            url: "https://example.com/a.jpg".to_string(),
            size: Some((width, height)),
        })
    }

    #[test]
    fn test_post_preview_uses_title_excerpt_and_image() {
        let preview = post_preview(&post(serde_json::json!({})), image(1200, 630));
        assert_eq!(preview.title, "Rust\u{2019}s MCP");
        assert_eq!(preview.description, "Build an MCP server.");
        assert!(preview_warnings(&preview, true).is_empty());
        // `&amp;`も文字に戻す（#909）
        let preview = post_preview(
            &post(serde_json::json!({
                "title": {"rendered": "Q&amp;A"},
                "excerpt": {"rendered": "<p>Tips &amp; tricks</p>"}
            })),
            None,
        );
        assert_eq!(preview.title, "Q&A");
        assert_eq!(preview.description, "Tips & tricks");
    }

    #[test]
    fn test_yoast_values_are_used_when_present() {
        let post = post(serde_json::json!({"yoast_head_json": {
            "title": "Page title",
            "description": "Page description",
            "og_title": "OG title",
            "og_image": [{"url": "https://example.com/og.png", "width": 1200, "height": 675}]
        }}));
        let preview = yoast_preview(&post).unwrap();
        assert_eq!(preview.title, "OG title");
        // `og_description`が無ければ、ページの説明
        assert_eq!(preview.description, "Page description");
        assert_eq!(
            preview.image,
            Some(PreviewImage {
                url: "https://example.com/og.png".to_string(),
                size: Some((1200, 675))
            })
        );
        assert!(yoast_preview(&super::tests::post(serde_json::json!({}))).is_none());
    }

    #[test]
    fn test_warnings() {
        let warnings = |preview: SocialPreview| preview_warnings(&preview, true).join("\n");
        let empty = warnings(SocialPreview::default());
        assert!(empty.contains("The title is empty"), "{empty}");
        assert!(empty.contains("The description is empty"), "{empty}");
        assert!(empty.contains("There is no image"), "{empty}");

        let base = || SocialPreview {
            title: "t".to_string(),
            description: "d".to_string(),
            ..Default::default()
        };
        let small = warnings(SocialPreview {
            image: image(800, 600),
            ..base()
        });
        assert!(small.contains("800x600, smaller than 1200x630"), "{small}");
        let tall = warnings(SocialPreview {
            image: image(1200, 1600),
            ..base()
        });
        assert!(tall.contains("taller than it is wide"), "{tall}");
        assert!(!tall.contains("smaller"), "{tall}");
        let unknown = warnings(SocialPreview {
            image: Some(PreviewImage {
                url: "u".to_string(),
                size: None,
            }),
            ..base()
        });
        assert!(
            unknown.contains("size of the image is unknown"),
            "{unknown}"
        );
    }

    /// Yoast SEOが既定の画像を出していても、アイキャッチの無いことは警告する
    /// （PR #882のレビュー）。画像の大きさも、そのまま確かめる
    #[test]
    fn test_missing_featured_image_is_warned_even_with_a_default_image() {
        let post = post(serde_json::json!({"yoast_head_json": {
            "og_title": "t",
            "og_description": "d",
            "og_image": [{"url": "https://example.com/default.png", "width": 800, "height": 600}]
        }}));
        let preview = yoast_preview(&post).unwrap();
        let text = social_preview_text(&post, "post", &preview);
        assert!(
            text.contains("Image: https://example.com/default.png (800x600)"),
            "{text}"
        );
        assert!(text.contains("- The post has no featured image"), "{text}");
        assert!(text.contains("800x600, smaller than 1200x630"), "{text}");
        // アイキャッチがあれば、その警告は出さない
        let warnings = preview_warnings(&preview, true).join("\n");
        assert!(!warnings.contains("no featured image"), "{warnings}");
    }

    #[test]
    fn test_media_image_reads_size() {
        let media: WordPressMedia = serde_json::from_value(serde_json::json!({
            "id": 5,
            "status": "inherit",
            "source_url": "https://example.com/a.jpg",
            "media_details": {"width": 1600, "height": 900}
        }))
        .unwrap();
        assert_eq!(
            media_image(&media),
            Some(PreviewImage {
                url: "https://example.com/a.jpg".to_string(),
                size: Some((1600, 900))
            })
        );
    }

    /// ツールを通しで呼ぶ。アイキャッチの無い下書きに警告を出し、プレビューの
    /// URLを添える
    #[tokio::test]
    async fn test_check_social_preview_tool() {
        let base_url = spawn_routing_server(vec![
            (
                "/wp-json/wp/v2/posts/7",
                "200 OK",
                post_json(serde_json::json!({})).to_string(),
            ),
            (
                "/wp-json/wp/v2/posts/8",
                "200 OK",
                post_json(serde_json::json!({"id": 8, "status": "publish", "link": "https://example.com/rust/", "featured_media": 5})).to_string(),
            ),
            (
                "/wp-json/wp/v2/media/5",
                "200 OK",
                serde_json::json!({
                    "id": 5,
                    "status": "inherit",
                    "source_url": "https://example.com/a.jpg",
                    "media_details": {"width": 1200, "height": 630}
                })
                .to_string(),
            ),
        ])
        .await;
        let handler = handler_for_local_server(base_url);

        let result = call_tool_with(
            &handler,
            "check_post",
            serde_json::json!({"check": "social_preview", "post_id": 7}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.starts_with("Social preview of post 7 (Status: draft)"),
            "{text}"
        );
        assert!(
            text.contains("Title: Rust\u{2019}s MCP (10 characters)"),
            "{text}"
        );
        assert!(text.contains("Image: none"), "{text}");
        assert!(text.contains("- There is no image"), "{text}");
        assert!(
            text.contains("Preview: https://example.com/?p=7&preview=true"),
            "{text}"
        );

        let result = call_tool_with(
            &handler,
            "check_post",
            serde_json::json!({"check": "social_preview", "post_id": 8}),
        )
        .await
        .unwrap();
        let text = tool_text(&result);
        assert!(
            text.contains("Image: https://example.com/a.jpg (1200x630)"),
            "{text}"
        );
        assert!(text.contains("Warnings: none"), "{text}");
        assert!(text.contains("Link: https://example.com/rust/"), "{text}");

        let result = call_tool_with(
            &handler,
            "check_post",
            serde_json::json!({"check": "social_preview"}),
        )
        .await;
        assert!(
            matches!(result, Err(McpError::InvalidParams(_))),
            "{result:?}"
        );
    }
}
