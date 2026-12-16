//! 埋め込み（YouTube・SNS）のある投稿のツール

use super::*;

/// `create_post_with_embeds`で動画プレーヤーにするYouTubeのホスト（#680）。
/// どれも完全に一致するものだけを受け付ける（部分一致・後ろの一致では見ない）。
/// 増やすときは、ここに足す
pub(super) const YOUTUBE_HOSTS: &[&str] = &["youtube.com", "www.youtube.com", "m.youtube.com"];

/// `/embed/<ID>`だけを受け付ける、プライバシー強化モードのホスト
pub(super) const YOUTUBE_NOCOOKIE_HOSTS: &[&str] =
    &["youtube-nocookie.com", "www.youtube-nocookie.com"];

/// `/<ID>`の短いリンクのホスト
pub(super) const YOUTUBE_SHORT_LINK_HOST: &str = "youtu.be";

/// `create_post_with_embeds`で本文に足すSNSのURL（#680）。サービスの名前・
/// 受け付けるホスト（完全に一致するもの）・パスの頭。増やすときは、ここに足す
pub(super) const SOCIAL_EMBED_HOSTS: &[(&str, &[&str], &str)] = &[
    (
        "twitter",
        &[
            "twitter.com",
            "www.twitter.com",
            "mobile.twitter.com",
            "x.com",
            "www.x.com",
            "mobile.x.com",
        ],
        "/",
    ),
    ("instagram", &["instagram.com", "www.instagram.com"], "/p/"),
    (
        "facebook",
        &["facebook.com", "www.facebook.com", "m.facebook.com"],
        "/",
    ),
    (
        "tiktok",
        &[
            "tiktok.com",
            "www.tiktok.com",
            "m.tiktok.com",
            "vm.tiktok.com",
            "vt.tiktok.com",
        ],
        "/",
    ),
];

/// `http`・`https`のURLだけを分解する。ホストの大文字は小文字になる
pub(super) fn parse_web_url(url: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(parsed)
}

/// YouTubeの動画プレーヤーのHTML。`host`は`www.youtube.com`か、プライバシー
/// 強化モードの`www.youtube-nocookie.com`（#759）
pub(super) fn youtube_iframe(
    host: &str,
    video_id: &str,
    width: Option<u32>,
    height: Option<u32>,
) -> String {
    let w = width.unwrap_or(560);
    let h = height.unwrap_or(315);
    format!(
        r#"<iframe width="{}" height="{}" src="https://{}/embed/{}" frameborder="0" allow="accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture" allowfullscreen></iframe>"#,
        w, h, host, video_id
    )
}

/// YouTubeの動画のIDとして使える文字（英数字・`_`・`-`）だけなら、そのまま返す。
/// 埋め込みのHTMLに入れるので、ほかの文字は受け付けない
pub(super) fn youtube_video_id(id: &str) -> Option<String> {
    (!id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then(|| id.to_string())
}

impl WordPressHandler {
    /// 動画プレーヤーにできるYouTubeのURLかどうか。`extract_youtube_id`で
    /// 動画のIDを取り出せるものだけを受け付ける（#680）
    pub fn validate_youtube_url(url: &str) -> bool {
        Self::extract_youtube_id(url).is_some()
    }

    /// YouTubeのURLから動画のIDを取り出す（#680）。URLを分解し、ホストは
    /// 下の一覧と完全に一致するものだけを受け付ける（`https://example.org/youtube.com/…`
    /// のように、パスの中の文字列に引っかからないため）。受け付ける形は
    /// `youtube.com/watch?v=`（`v`は問い合わせのどこにあってもよい）・`youtu.be/`・
    /// `youtube.com/embed/`・`youtube.com/shorts/`・`youtube.com/live/`・
    /// `youtube-nocookie.com/embed/`。パスはこの形と同じ数の要素だけを受け付け
    /// （末尾の`/`はよい）、`/shorts/<ID>/extra`のような余分な要素があれば断る
    pub fn extract_youtube_id(url: &str) -> Option<String> {
        let parsed = parse_web_url(url)?;
        let host = parsed.host_str()?;
        let segments: Vec<&str> = parsed.path_segments()?.collect();
        // 末尾の`/`による空の要素を1つだけ外す
        let path = match segments.as_slice() {
            [rest @ .., ""] if !rest.is_empty() => rest,
            all => all,
        };
        if host == YOUTUBE_SHORT_LINK_HOST {
            return match path {
                [id] => youtube_video_id(id),
                _ => None,
            };
        }
        if YOUTUBE_NOCOOKIE_HOSTS.contains(&host) {
            return match path {
                ["embed", id] => youtube_video_id(id),
                _ => None,
            };
        }
        if !YOUTUBE_HOSTS.contains(&host) {
            return None;
        }
        match path {
            ["watch"] => parsed
                .query_pairs()
                .find(|(key, _)| key == "v")
                .and_then(|(_, id)| youtube_video_id(&id)),
            ["embed" | "shorts" | "live", id] => youtube_video_id(id),
            _ => None,
        }
    }

    /// YouTubeのURLから、動画プレーヤーのHTMLを作る。プライバシー強化モード
    /// （`youtube-nocookie.com`）のURLなら、そのホストのまま埋め込む（#759。
    /// 以前は動画のIDだけを取り出し、`www.youtube.com`で埋め込んでいた）。
    /// 動画のIDを取り出せなければ`None`
    pub fn youtube_embed_for_url(url: &str) -> Option<String> {
        let video_id = Self::extract_youtube_id(url)?;
        let nocookie = parse_web_url(url)
            .and_then(|parsed| {
                parsed
                    .host_str()
                    .map(|host| YOUTUBE_NOCOOKIE_HOSTS.contains(&host))
            })
            .unwrap_or(false);
        let host = if nocookie {
            "www.youtube-nocookie.com"
        } else {
            "www.youtube.com"
        };
        Some(youtube_iframe(host, &video_id, None, None))
    }

    // Generate YouTube embed HTML
    pub fn generate_youtube_embed(
        video_id: &str,
        width: Option<u32>,
        height: Option<u32>,
    ) -> String {
        youtube_iframe("www.youtube.com", video_id, width, height)
    }

    /// 本文に足すSNSのURLなら、そのサービスの名前を返す。URLを分解し、ホストが
    /// `SOCIAL_EMBED_HOSTS`と完全に一致し、パスが決まった形で始まるものだけを
    /// 受け付ける（#680。以前は文字列を含むかだけを見ていて、`netflix.com/`も
    /// `x.com/`として受け付けていた）
    pub fn validate_social_url(url: &str) -> Option<&'static str> {
        let parsed = parse_web_url(url)?;
        let host = parsed.host_str()?;
        SOCIAL_EMBED_HOSTS
            .iter()
            .find(|(_, hosts, path_prefix)| {
                hosts.contains(&host) && parsed.path().starts_with(path_prefix)
            })
            .map(|(service, _, _)| *service)
    }

    /// `create_post_with_embeds`が本文に足さないURL（受け付けない形のYouTubeの
    /// URLと、対応しないサービスのURL）。黙って捨てずに応答で知らせる（#680）
    pub(super) fn skipped_embed_urls<'a>(
        youtube_urls: &[&'a str],
        social_urls: &[&'a str],
    ) -> Vec<&'a str> {
        youtube_urls
            .iter()
            .filter(|url| !Self::validate_youtube_url(url))
            .chain(
                social_urls
                    .iter()
                    .filter(|url| Self::validate_social_url(url).is_none()),
            )
            .copied()
            .collect()
    }

    /// 本文の後ろに、動画とSNSの埋め込みを足す（#876）。動画のIDを取り
    /// 出せないURL・対応しないSNSのURLは足さない（`skipped_embed_urls`で
    /// 応答に出す）。SNSのURLは、WordPressのoEmbedが埋め込みにする
    pub(super) fn content_with_embeds(
        content: &str,
        youtube_urls: &[&str],
        social_urls: &[&str],
    ) -> String {
        let mut full_content = content.to_string();
        for url in youtube_urls {
            if let Some(embed) = Self::youtube_embed_for_url(url) {
                full_content.push_str(&format!("\n\n{}", embed));
            }
        }
        for url in social_urls {
            if Self::validate_social_url(url).is_some() {
                full_content.push_str(&format!("\n\n{}", url));
            }
        }
        full_content
    }

    // Create post with embedded content (YouTube, social media)
    pub async fn create_post_with_embeds(
        &self,
        title: &str,
        content: &str,
        youtube_urls: Vec<&str>,
        social_urls: Vec<&str>,
        params: Option<PostCreateParams>,
    ) -> Result<WordPressPost, McpError> {
        let full_content = Self::content_with_embeds(content, &youtube_urls, &social_urls);

        // Create post with the enhanced content
        if let Some(mut post_params) = params {
            post_params.content = full_content;
            self.create_advanced_post(post_params).await
        } else {
            // post_type・statusはPostCreateParamsの既定（post・draft）
            let post_params = PostCreateParams {
                title: title.to_string(),
                content: full_content,
                ..Default::default()
            };
            self.create_advanced_post(post_params).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_youtube_id_forms() {
        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://m.youtube.com/watch?v=dQw4w9WgXcQ&t=10s",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://youtube.com/shorts/dQw4w9WgXcQ?feature=share",
            "https://www.youtube.com/live/dQw4w9WgXcQ",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            // `v`が問い合わせの先頭でなくてもよい
            "https://www.youtube.com/watch?feature=shared&v=dQw4w9WgXcQ",
            // ホストの大文字・末尾のスラッシュ
            "https://WWW.YouTube.com/shorts/dQw4w9WgXcQ/",
            "https://youtu.be/dQw4w9WgXcQ/",
            "https://www.youtube.com/watch/?v=dQw4w9WgXcQ",
        ] {
            assert_eq!(
                WordPressHandler::extract_youtube_id(url).as_deref(),
                Some("dQw4w9WgXcQ"),
                "{}",
                url
            );
            assert!(WordPressHandler::validate_youtube_url(url), "{}", url);
        }
        for url in [
            "https://vimeo.com/123456789",
            "https://www.youtube.com/@channel",
            "https://www.youtube.com/watch?v=",
            "https://www.youtube.com/watch?feature=shared",
            "https://www.youtube.com/shorts/",
            // パスの中の文字列・似たホスト・ユーザー名に引っかからない
            "https://example.org/youtube.com/shorts/dQw4w9WgXcQ",
            "https://notyoutube.com/watch?v=dQw4w9WgXcQ",
            "https://youtube.com.example.org/watch?v=dQw4w9WgXcQ",
            "https://youtube.com@example.org/watch?v=dQw4w9WgXcQ",
            "https://example.org/?u=youtu.be/dQw4w9WgXcQ",
            // nocookieは`/embed/`だけ
            "https://www.youtube-nocookie.com/watch?v=dQw4w9WgXcQ",
            // IDの後ろに余分な要素がある
            "https://www.youtube.com/shorts/dQw4w9WgXcQ/extra",
            "https://www.youtube.com/watch/extra?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ/extra",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ/extra",
            "https://youtu.be/",
            // `http`・`https`以外・IDに使えない文字
            "javascript://youtube.com/%0Aalert(1)//watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ%22onload%3D",
        ] {
            assert_eq!(WordPressHandler::extract_youtube_id(url), None, "{}", url);
            assert!(!WordPressHandler::validate_youtube_url(url), "{}", url);
        }
    }

    #[test]
    fn test_validate_social_url_checks_host() {
        for (url, service) in [
            ("https://twitter.com/user/status/1", "twitter"),
            ("https://x.com/user/status/1", "twitter"),
            ("https://mobile.x.com/user/status/1", "twitter"),
            ("https://www.instagram.com/p/ABC123xyz/", "instagram"),
            ("https://www.facebook.com/user/posts/1", "facebook"),
            ("https://www.tiktok.com/@user/video/1", "tiktok"),
            ("https://vm.tiktok.com/ZM123/", "tiktok"),
        ] {
            assert_eq!(
                WordPressHandler::validate_social_url(url),
                Some(service),
                "{}",
                url
            );
        }
        for url in [
            "https://example.org/x.com/user/status/1",
            // 以前は`x.com/`を含むので受け付けていた
            "https://www.netflix.com/title/1",
            "https://x.com.example.org/user/status/1",
            "https://notfacebook.com/user",
            // Instagramは投稿（`/p/`）だけ
            "https://www.instagram.com/user/",
            "ftp://x.com/user/status/1",
        ] {
            assert_eq!(WordPressHandler::validate_social_url(url), None, "{}", url);
        }
    }

    #[tokio::test]
    async fn test_create_post_with_embeds_lists_skipped_urls() {
        let (base_url, captured) = spawn_body_capturing_server(post_response_json("hello")).await;
        let handler = handler_for_local_server(base_url);

        let args: HashMap<String, serde_json::Value> = [
            ("title".to_string(), serde_json::json!("Videos")),
            ("content".to_string(), serde_json::json!("<p>Intro</p>")),
            (
                "youtube_urls".to_string(),
                serde_json::json!([
                    "https://www.youtube.com/shorts/abc123_-X",
                    "https://vimeo.com/123456789"
                ]),
            ),
            (
                "social_urls".to_string(),
                serde_json::json!([
                    "https://www.tiktok.com/@user/video/1",
                    "https://example.org/x.com/user/status/1"
                ]),
            ),
        ]
        .into_iter()
        .collect();
        let result = handler
            .call_tool(ToolCallParams {
                name: "create_post_with_embeds".to_string(),
                arguments: Some(args),
            })
            .await
            .unwrap();

        let bodies = captured.lock().await;
        assert_eq!(bodies.len(), 1);
        let sent: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        let content = sent["content"].as_str().unwrap();
        // Shortsは動画プレーヤーになり、対応しないURLは本文に入らない
        assert!(
            content.contains("https://www.youtube.com/embed/abc123_-X"),
            "{}",
            content
        );
        assert!(content.contains("https://www.tiktok.com/@user/video/1"));
        assert!(!content.contains("vimeo.com"), "{}", content);
        assert!(!content.contains("example.org"), "{}", content);

        let text = tool_text(&result);
        assert!(
            text.contains(
                "Not embedded (unsupported URL): https://vimeo.com/123456789, https://example.org/x.com/user/status/1"
            ),
            "{}",
            text
        );
    }

    /// プライバシー強化モードのURLは、`youtube-nocookie.com`のまま埋め込む（#759）
    #[test]
    fn test_youtube_embed_keeps_nocookie_host() {
        let embed = WordPressHandler::youtube_embed_for_url(
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
        )
        .unwrap();
        assert!(
            embed.contains(r#"src="https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ""#),
            "{embed}"
        );
        let embed =
            WordPressHandler::youtube_embed_for_url("https://youtu.be/dQw4w9WgXcQ").unwrap();
        assert!(
            embed.contains(r#"src="https://www.youtube.com/embed/dQw4w9WgXcQ""#),
            "{embed}"
        );
        assert_eq!(
            WordPressHandler::youtube_embed_for_url("https://example.com/embed/x"),
            None
        );
    }
}
