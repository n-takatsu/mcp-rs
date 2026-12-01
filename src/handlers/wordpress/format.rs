//! 結果の文字列を作る小さな道具（切り詰め・HTMLから文字・スラッグの表示）

use super::*;

/// 文字数単位で文字列を切り詰める（文字境界を跨がない）。
/// 切り詰めた場合のみ末尾に"…"を付ける。
pub(super) fn truncate_chars_with_ellipsis(s: &str, max_chars: usize) -> String {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

/// 表示用にslugをパーセントデコードする。デコードに失敗した場合は
/// 元の値をそのまま返す（APIに渡す生のslugは別途保持される）。
pub(super) fn decode_slug_for_display(slug: &str) -> String {
    urlencoding::decode(slug)
        .map(|decoded| decoded.into_owned())
        .unwrap_or_else(|_| slug.to_string())
}

/// JSON配列（カテゴリ/タグ一覧など）内の各要素の"slug"キーを表示用に
/// パーセントデコードする。配列でない場合はそのまま返す。
pub(super) fn decode_slugs_for_display(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(arr) = value.as_array_mut() {
        for item in arr.iter_mut() {
            if let Some(slug) = item.get("slug").and_then(|v| v.as_str()) {
                let decoded = decode_slug_for_display(slug);
                item["slug"] = serde_json::Value::String(decoded);
            }
        }
    }
    value
}

/// WordPressのHTML（投稿本文・抜粋など）をプレーンテキストに変換する。
/// タグを除去し、HTMLエンティティ（`&#8230;`等）はパース過程で実際の
/// 文字にデコードされる。AIへ渡す用途ではHTML構文自体がトークンの
/// 無駄になるため、切り詰めの前に必ずこれを通す。
pub(super) fn html_to_plain_text(html: &str) -> String {
    let stripped = ammonia::Builder::new()
        .tags(std::collections::HashSet::new())
        .clean(html)
        .to_string();

    // ブロック要素除去後に残りがちな3行以上の連続空行を1行にまとめる
    let collapsed = Regex::new(r"\n{3,}")
        .expect("static regex is valid")
        .replace_all(&stripped, "\n\n");

    collapsed.trim().to_string()
}

/// `Option<u64>`のIDを表示用文字列に変換する（Rustの`{:?}`による
/// `Some(123)`のような生の表記を避ける）。
pub(super) fn display_opt_id(id: Option<u64>) -> String {
    id.map(|v| v.to_string())
        .unwrap_or_else(|| "N/A".to_string())
}

/// アップロードされたメディアのタイトル用に、ファイル名から拡張子を
/// 除いた部分（stem）を返す。拡張子の区切り`.`はASCII文字のため、
/// 多バイト文字を含むファイル名でも文字境界をまたがずに安全に分割できる。
/// `.`を含まない場合はファイル名全体をそのまま返す。
pub(super) fn filename_stem(filename: &str) -> &str {
    filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(filename)
}

/// `filename_stem`と同じ規則（最後の`.`で分割）で拡張子を返す。
/// `std::path::Path::extension`はOSによって区切り文字の扱いが異なるため
/// 使わない。`.`を含まない場合は`None`。
pub(super) fn filename_extension(filename: &str) -> Option<&str> {
    filename.rsplit_once('.').map(|(_, ext)| ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_chars_with_ellipsis_handles_multibyte_boundaries() {
        // "モ"は3バイトのUTF-8文字。バイト単位で&s[..100]のように切ると
        // 文字境界を跨いでpanicする実例（src\handlers\wordpress.rs:2425で
        // 実際に発生したバグ）。文字数単位で切ることで回避する。
        let japanese = "あ".repeat(50) + "モデルコンテキストプロトコル" + &"い".repeat(50);
        // パニックしないことそのものがテスト対象（文字境界を跨ぐ位置で切る）
        let truncated = truncate_chars_with_ellipsis(&japanese, 55);
        assert!(truncated.ends_with('…'));
        assert_eq!(truncated.chars().count(), 56); // 55文字 + "…"

        // 絵文字（複数バイト、サロゲートペア相当）を含む文字列
        let emoji_str = "Hello🎉World🌟Test";
        let truncated_emoji = truncate_chars_with_ellipsis(emoji_str, 7);
        assert!(truncated_emoji.ends_with('…'));

        // ちょうど境界（max_charsと文字数が一致）の場合は切り詰めない
        let exact = "12345";
        assert_eq!(truncate_chars_with_ellipsis(exact, 5), "12345");

        // max_charsより短い文字列はそのまま
        let short = "short";
        assert_eq!(truncate_chars_with_ellipsis(short, 100), "short");
    }

    #[test]
    fn test_decode_slug_for_display_decodes_percent_encoded_japanese() {
        // "ウェブ" のパーセントエンコード
        let encoded = "%e3%82%a6%e3%82%a7%e3%83%96";
        let decoded = decode_slug_for_display(encoded);
        assert_eq!(decoded, "ウェブ");
    }

    #[test]
    fn test_decode_slug_for_display_passes_through_plain_slug() {
        assert_eq!(decode_slug_for_display("hello-world"), "hello-world");
    }

    #[test]
    fn test_decode_slugs_for_display_on_array() {
        let value = serde_json::json!([
            {"slug": "%e3%82%a6%e3%82%a7%e3%83%96", "name": "a"},
            {"slug": "plain-slug", "name": "b"}
        ]);
        let decoded = decode_slugs_for_display(value);
        assert_eq!(decoded[0]["slug"], "ウェブ");
        assert_eq!(decoded[1]["slug"], "plain-slug");
    }

    #[test]
    fn test_html_to_plain_text_strips_tags_and_decodes_entities() {
        let html = "<p>Hello&#8230; <strong>World</strong></p>";
        let plain = html_to_plain_text(html);
        assert!(!plain.contains('<'));
        assert!(!plain.contains('>'));
        assert!(!plain.contains("&#8230;"));
        assert!(plain.contains('…'));
        assert!(plain.contains("Hello"));
        assert!(plain.contains("World"));
    }

    #[test]
    fn test_html_to_plain_text_handles_plain_text_unchanged() {
        let plain_input = "Just plain text, no HTML here";
        assert_eq!(html_to_plain_text(plain_input), plain_input);
    }

    #[test]
    fn test_html_to_plain_text_collapses_runs_of_blank_lines() {
        // 空の<p>タグが連続すると、タグ除去後に複数行の空行が残ることがある
        let html = "<p>はじめに</p><p></p><p></p><p></p><p></p><p>本文</p>";
        let plain = html_to_plain_text(html);
        assert!(!plain.contains("\n\n\n"));
        assert!(plain.contains("はじめに"));
        assert!(plain.contains("本文"));
    }

    #[test]
    fn test_display_opt_id_formats_without_debug_artifacts() {
        assert_eq!(display_opt_id(Some(328)), "328");
        assert_eq!(display_opt_id(None), "N/A");
    }

    #[test]
    fn test_filename_stem_strips_extension_preserving_non_ascii() {
        // upload_mediaのタイトルに使うstemは日本語を含め元の文字を
        // 保持したまま拡張子だけを取り除く（以前の実装はファイル名全体を
        // ASCIIサニタイズしており、日本語ファイル名は`unnamed-file`扱いに
        // なってしまっていた）。
        assert_eq!(filename_stem("テスト画像.png"), "テスト画像");
        assert_eq!(filename_stem("photo.png"), "photo");

        // 拡張子がない場合はそのまま返す
        assert_eq!(filename_stem("no_extension"), "no_extension");
    }
}
