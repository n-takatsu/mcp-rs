//! `upload_media`で送る前に、画像を縮小し、WebPに変換する（#834）
//!
//! スマホやカメラの写真は、1枚で数MB・4000px以上あることが多い。WordPressで
//! 縮小するとサーバーの負荷が増え、元の大きな画像も残るので、mcp-rsで
//! 送る前に縮める。
//!
//! - 縮小: 長い辺が`max_width`・`max_height`に収まるように縮める。小さい
//!   画像は大きくしない
//! - 変換: `convert_to: "webp"`で、JPEG・PNG・WebPを非可逆のWebP（libwebp）に
//!   する。`quality`で画質を選ぶ（既定は80）
//! - 向き: EXIFの向き（Orientation）は、画素に反映する
//! - メタデータ: 書き直した画像には、EXIF（撮影日時・位置情報等）を入れない。
//!   色のプロファイル（ICC）は残す（iPhoneのP3の写真の色が変わらないように）
//!
//! 書き直すのは、縮める必要があるとき、`convert_to`か`quality`を渡した
//! ときだけ。そのほかは、送られたままを送る。

use std::io::Cursor;

use image::metadata::Orientation;
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits,
};

use crate::mcp::McpError;

/// 画質の既定（JPEG・WebP）
const DEFAULT_QUALITY: u8 = 80;

/// 読み込む画像の大きさの上限（px）。巨大な画像で、メモリを使い切らない
/// ように（画素の数は、`image`の既定のメモリの上限でも抑える）
const MAX_DECODE_DIMENSION: u32 = 20_000;

/// libwebpが書き出せる大きさの上限（px）
const MAX_WEBP_DIMENSION: u32 = 16_383;

/// 同時に行う縮小・変換の数。画像を読むと、1枚で数百MBのメモリを使い
/// うるので、重なった呼び出しが、同じプロセスのほかの処理を妨げないように
/// （PR #881のレビュー）。あふれた呼び出しは、順番を待つ
pub(super) static IMAGE_PREPARATION_PERMITS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(2);

/// 縮小と変換の引数（#834）
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ImageOptions {
    pub(super) max_width: Option<u32>,
    pub(super) max_height: Option<u32>,
    pub(super) convert_to_webp: bool,
    pub(super) quality: Option<u8>,
}

impl ImageOptions {
    /// 引数を読む。どれも無ければ`None`（今までどおり、そのまま送る）
    pub(super) fn parse(
        args: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Option<Self>, McpError> {
        let size = |key: &str| -> Result<Option<u32>, McpError> {
            match args.get(key) {
                None | Some(serde_json::Value::Null) => Ok(None),
                Some(value) => value
                    .as_u64()
                    .filter(|n| (1..=u64::from(MAX_DECODE_DIMENSION)).contains(n))
                    .map(|n| Some(n as u32))
                    .ok_or_else(|| {
                        McpError::InvalidParams(format!(
                            "{key} must be an integer from 1 to {MAX_DECODE_DIMENSION}"
                        ))
                    }),
            }
        };
        let max_width = size("max_width")?;
        let max_height = size("max_height")?;
        let convert_to_webp = match args.get("convert_to") {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::String(format)) if format == "webp" => true,
            Some(_) => {
                return Err(McpError::InvalidParams(
                    "convert_to must be 'webp'".to_string(),
                ))
            }
        };
        let quality = match args.get("quality") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .map(|n| n as u8)
                    .ok_or_else(|| {
                        McpError::InvalidParams(
                            "quality must be an integer from 1 to 100".to_string(),
                        )
                    })?,
            ),
        };
        let options = Self {
            max_width,
            max_height,
            convert_to_webp,
            quality,
        };
        Ok((options != Self::default()).then_some(options))
    }
}

/// 縮小・変換した画像
#[derive(Debug)]
pub(super) struct PreparedImage {
    pub(super) data: Vec<u8>,
    pub(super) filename: String,
    pub(super) mime_type: &'static str,
    /// 元の画像の（幅, 高さ, バイト数）。向きを反映した後の大きさ
    pub(super) original: (u32, u32, usize),
    /// 送る画像の（幅, 高さ, バイト数）
    pub(super) result: (u32, u32, usize),
    /// 書き直したか（`false`なら、送られたままを送る）
    pub(super) rewritten: bool,
}

impl PreparedImage {
    /// 結果に添える説明
    pub(super) fn summary(&self) -> String {
        let (ow, oh, ob) = self.original;
        let (rw, rh, rb) = self.result;
        if !self.rewritten {
            return format!(
                "The image ({ow}x{oh}, {ob} bytes) did not need to be shrunk or converted, so it was sent as it is"
            );
        }
        format!(
            "The image was {} from {ow}x{oh} ({ob} bytes) to {rw}x{rh} ({rb} bytes, {})",
            if (ow, oh) == (rw, rh) {
                "re-encoded"
            } else {
                "resized"
            },
            self.mime_type
        )
    }
}

/// 画像を縮小・変換する。`mime_type`は`validate_upload`で正規化したもの
pub(super) fn prepare_image(
    data: &[u8],
    filename: &str,
    mime_type: &str,
    options: &ImageOptions,
) -> Result<PreparedImage, McpError> {
    let format = match mime_type {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::WebP,
        _ => {
            return Err(McpError::InvalidParams(format!(
                "max_width, max_height, convert_to and quality work only with JPEG, PNG and WebP images, not {mime_type}"
            )))
        }
    };
    // アニメーションは、書き直すと最初のこまだけになるので断る（WebP・
    // PNG（APNG）。PR #881のレビュー）
    let animated = match format {
        ImageFormat::WebP => is_animated_webp(data),
        ImageFormat::Png => is_animated_png(data),
        _ => false,
    };
    if animated {
        return Err(McpError::InvalidParams(
            "max_width, max_height, convert_to and quality do not work with an animated image (WebP or PNG): only its first frame would be kept".to_string(),
        ));
    }

    // まず大きさと向きだけを読み、書き直さなくてよければ、画素を読まずに
    // そのまま送る（PR #881のレビュー）
    let invalid =
        |e: image::ImageError| McpError::InvalidParams(format!("The image cannot be read: {e}"));
    let mut decoder = open_decoder(data, format).map_err(invalid)?;
    let orientation = decoder.orientation().map_err(invalid)?;
    let (width, height) = oriented_dimensions(decoder.dimensions(), orientation);
    let original = (width, height, data.len());
    let target = fit_within(width, height, options.max_width, options.max_height);
    let output_format = if options.convert_to_webp {
        ImageFormat::WebP
    } else {
        format
    };
    // PNGは可逆なので、`quality`だけでは書き直さない（PR #881のレビュー）
    let reencode = options.quality.is_some() && output_format != ImageFormat::Png;
    // `convert_to`を渡したら、元がWebPでも書き直す（非可逆にし、EXIFを除く。
    // PR #881のレビュー）
    if target == (width, height) && !options.convert_to_webp && !reencode {
        return Ok(PreparedImage {
            data: data.to_vec(),
            filename: filename.to_string(),
            mime_type: canonical_mime(format),
            original,
            result: (width, height, data.len()),
            rewritten: false,
        });
    }

    // 色のプロファイルが読めなくても、画像は送れる
    let icc_profile = decoder.icc_profile().ok().flatten();
    // 画素を読む前に、展開した大きさをメモリの上限と比べる。`into_decoder`
    // と`from_decoder`は、`ImageReader::decode`と違って、これを行わない
    // （PR #881のレビュー）
    let mut limits = decode_limits();
    limits.reserve(decoder.total_bytes()).map_err(invalid)?;
    decoder.set_limits(limits).map_err(invalid)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    image.apply_orientation(orientation);
    let image = if target == (width, height) {
        image
    } else {
        image.resize_exact(target.0, target.1, image::imageops::FilterType::Lanczos3)
    };
    let quality = options.quality.unwrap_or(DEFAULT_QUALITY);
    let encoded = encode(&image, output_format, quality, icc_profile)?;
    let filename = if output_format == format {
        filename.to_string()
    } else {
        with_extension(filename, "webp")
    };
    Ok(PreparedImage {
        result: (image.width(), image.height(), encoded.len()),
        data: encoded,
        filename,
        mime_type: canonical_mime(output_format),
        original,
        rewritten: true,
    })
}

fn canonical_mime(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Png => "image/png",
        _ => "image/webp",
    }
}

/// 画像を読む準備をする（大きさの上限を付ける）。画素は、まだ読まない
fn open_decoder(data: &[u8], format: ImageFormat) -> image::ImageResult<impl ImageDecoder + '_> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    reader.limits(decode_limits());
    reader.into_decoder()
}

/// 画像を読むときの上限（大きさと、`image`の既定のメモリの上限）
fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits
}

/// 向きを反映した後の（幅, 高さ）。90度・270度に回す向きなら、入れ替える
fn oriented_dimensions((width, height): (u32, u32), orientation: Orientation) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90
        | Orientation::Rotate270
        | Orientation::Rotate90FlipH
        | Orientation::Rotate270FlipH => (height, width),
        _ => (width, height),
    }
}

/// 色のプロファイルが、書き出す画素の色空間（`RGB `・`GRAY`）のものか。
/// 合わないプロファイル（グレーの画像をRGBにしたとき、CMYKのJPEG等）を
/// 付けると色が狂うので、合うときだけ残す（PR #881のレビュー）
fn icc_matches(icc: &[u8], gray: bool) -> bool {
    icc.get(16..20) == Some(if gray { b"GRAY" } else { b"RGB " })
}

fn is_gray(image: &DynamicImage) -> bool {
    matches!(
        image.color(),
        ColorType::L8 | ColorType::La8 | ColorType::L16 | ColorType::La16
    )
}

/// （幅, 高さ）を、縦横の比を保って`max_width`・`max_height`に収める。
/// 収まっていれば、そのまま（大きくしない）
fn fit_within(
    width: u32,
    height: u32,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> (u32, u32) {
    let scale_w = max_width.map_or(1.0, |m| f64::from(m) / f64::from(width));
    let scale_h = max_height.map_or(1.0, |m| f64::from(m) / f64::from(height));
    let scale = scale_w.min(scale_h);
    if scale >= 1.0 {
        return (width, height);
    }
    let scaled = |n: u32, max: Option<u32>| {
        let n = (f64::from(n) * scale).round().max(1.0) as u32;
        max.map_or(n, |m| n.min(m))
    };
    (scaled(width, max_width), scaled(height, max_height))
}

fn encode(
    image: &DynamicImage,
    format: ImageFormat,
    quality: u8,
    icc_profile: Option<Vec<u8>>,
) -> Result<Vec<u8>, McpError> {
    let failed = |e: String| McpError::Other(format!("Failed to encode the image: {e}"));
    let mut out = Vec::new();
    match format {
        ImageFormat::Jpeg => {
            // グレーの画像は、グレーのまま書く（JPEGは透明を持てない）
            let gray = is_gray(image);
            let (bytes, color) = if gray {
                (image.to_luma8().into_raw(), image::ExtendedColorType::L8)
            } else {
                (image.to_rgb8().into_raw(), image::ExtendedColorType::Rgb8)
            };
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            if let Some(icc) = icc_profile.filter(|icc| icc_matches(icc, gray)) {
                let _ = encoder.set_icc_profile(icc);
            }
            encoder
                .write_image(&bytes, image.width(), image.height(), color)
                .map_err(|e| failed(e.to_string()))?;
        }
        ImageFormat::Png => {
            // PNGは可逆なので、qualityは使わない。ビット深度と色の形式
            // （16bit・グレー・グレーと透明）は、元のまま書く（PR #881の
            // レビュー）
            let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
            if let Some(icc) = icc_profile.filter(|icc| icc_matches(icc, is_gray(image))) {
                let _ = encoder.set_icc_profile(icc);
            }
            encoder
                .write_image(
                    image.as_bytes(),
                    image.width(),
                    image.height(),
                    image.color().into(),
                )
                .map_err(|e| failed(e.to_string()))?;
        }
        _ => {
            let (width, height) = (image.width(), image.height());
            if width > MAX_WEBP_DIMENSION || height > MAX_WEBP_DIMENSION {
                return Err(McpError::InvalidParams(format!(
                    "The image is {width}x{height}: WebP is at most {MAX_WEBP_DIMENSION} pixels on each side. Pass max_width and max_height to make it smaller"
                )));
            }
            // `Encoder::encode`は失敗すると中で`unwrap`し、mcp-rs全体が止まる
            // ので、`encode_simple`の`Result`をエラーにする（#909）
            let encoded = if image.color().has_alpha() {
                let rgba = image.to_rgba8();
                webp::Encoder::from_rgba(&rgba, width, height)
                    .encode_simple(false, f32::from(quality))
                    .map(|webp| webp.to_vec())
            } else {
                let rgb = image.to_rgb8();
                webp::Encoder::from_rgb(&rgb, width, height)
                    .encode_simple(false, f32::from(quality))
                    .map(|webp| webp.to_vec())
            };
            let webp =
                encoded.map_err(|e| failed(format!("libwebp could not encode it: {e:?}")))?;
            // WebPの画素はRGBなので、RGBのプロファイルだけを残す
            out = match icc_profile {
                Some(icc) if icc_matches(&icc, false) => {
                    with_webp_icc_profile(&webp, &icc, width, height).ok_or_else(|| {
                        failed("libwebp returned an unexpected WebP file".to_string())
                    })?
                }
                _ => webp,
            };
        }
    }
    Ok(out)
}

/// 拡張子を変える（無ければ足す）
fn with_extension(filename: &str, extension: &str) -> String {
    let stem = filename.rsplit_once('.').map_or(filename, |(stem, _)| stem);
    // 拡張子が長くなっても、ファイル名の長さの上限に収める（#910）
    let room = super::upload::MAX_UPLOAD_FILENAME_CHARS - extension.chars().count() - 1;
    let stem: String = stem.chars().take(room).collect();
    format!("{stem}.{extension}")
}

/// アニメーションのWebPか（VP8Xのアニメーションの印）
fn is_animated_webp(data: &[u8]) -> bool {
    data.len() > 20 && &data[12..16] == b"VP8X" && data[20] & 0x02 != 0
}

/// アニメーションのPNG（APNG）か。画像のデータ（`IDAT`）より前に`acTL`の
/// チャンクがあればAPNG（PR #881のレビュー）
fn is_animated_png(data: &[u8]) -> bool {
    let mut pos = 8; // PNGの署名
    while let Some(header) = data.get(pos..pos + 8) {
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        match &header[4..8] {
            b"acTL" => return true,
            b"IDAT" | b"IEND" => return false,
            _ => {}
        }
        // 長さ・種類（8バイト）、中身、CRC（4バイト）
        pos = match pos.checked_add(12).and_then(|p| p.checked_add(length)) {
            Some(next) => next,
            None => return false,
        };
    }
    false
}

/// libwebpが書き出したWebPに、色のプロファイル（ICCPのチャンク）を入れる。
/// 拡張の形（VP8X）でなければ、VP8Xのチャンクを足す。WebPの形でなければ
/// `None`
fn with_webp_icc_profile(webp: &[u8], icc: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if webp.len() < 20 || &webp[0..4] != b"RIFF" || &webp[8..12] != b"WEBP" {
        return None;
    }
    let mut iccp = Vec::with_capacity(icc.len() + 9);
    iccp.extend_from_slice(b"ICCP");
    iccp.extend_from_slice(&u32::try_from(icc.len()).ok()?.to_le_bytes());
    iccp.extend_from_slice(icc);
    if icc.len() % 2 == 1 {
        iccp.push(0);
    }

    let mut out = Vec::with_capacity(webp.len() + iccp.len() + 18);
    out.extend_from_slice(b"RIFF\0\0\0\0WEBP");
    match &webp[12..16] {
        b"VP8X" => {
            // VP8X（8+10バイト）の後ろにICCPを入れ、ICCの印を立てる
            let vp8x_end = 12 + 8 + 10;
            if webp.len() < vp8x_end {
                return None;
            }
            out.extend_from_slice(&webp[12..vp8x_end]);
            out[20] |= 0x20;
            out.extend_from_slice(&iccp);
            out.extend_from_slice(&webp[vp8x_end..]);
        }
        b"VP8 " | b"VP8L" => {
            let w = width.checked_sub(1)?.to_le_bytes();
            let h = height.checked_sub(1)?.to_le_bytes();
            out.extend_from_slice(b"VP8X");
            out.extend_from_slice(&10u32.to_le_bytes());
            out.extend_from_slice(&[0x20, 0, 0, 0]);
            out.extend_from_slice(&w[..3]);
            out.extend_from_slice(&h[..3]);
            out.extend_from_slice(&iccp);
            out.extend_from_slice(&webp[12..]);
        }
        _ => return None,
    }
    let riff_size = u32::try_from(out.len() - 8).ok()?;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .write_image(&image, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn png_with_alpha(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_pixel(width, height, Rgba([10, 20, 30, 100]));
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&image, width, height, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn options(max_width: Option<u32>, max_height: Option<u32>, webp: bool) -> ImageOptions {
        ImageOptions {
            max_width,
            max_height,
            convert_to_webp: webp,
            quality: None,
        }
    }

    fn dimensions(data: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(data).unwrap();
        (image.width(), image.height())
    }

    /// JPEGのEXIFに、向き（Orientation）だけを入れる
    fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        // APP1: "Exif\0\0" + TIFF（リトルエンディアン）+ IFD0に1項目
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II*\0");
        tiff.extend_from_slice(&8u32.to_le_bytes());
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&orientation.to_le_bytes());
        tiff.extend_from_slice(&[0, 0]);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn test_parse_options() {
        let parse =
            |value: serde_json::Value| ImageOptions::parse(&serde_json::from_value(value).unwrap());
        assert_eq!(parse(serde_json::json!({})).unwrap(), None);
        assert_eq!(
            parse(serde_json::json!({"max_width": 1200, "convert_to": "webp", "quality": 70}))
                .unwrap(),
            Some(ImageOptions {
                max_width: Some(1200),
                max_height: None,
                convert_to_webp: true,
                quality: Some(70),
            })
        );
        for bad in [
            serde_json::json!({"max_width": 0}),
            serde_json::json!({"max_height": 20001}),
            serde_json::json!({"max_width": "1200"}),
            serde_json::json!({"convert_to": "avif"}),
            serde_json::json!({"quality": 0}),
            serde_json::json!({"quality": 101}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_fit_within() {
        assert_eq!(fit_within(4000, 3000, Some(1200), None), (1200, 900));
        assert_eq!(fit_within(3000, 4000, Some(1200), Some(1200)), (900, 1200));
        assert_eq!(fit_within(800, 600, Some(1200), Some(1200)), (800, 600));
        assert_eq!(fit_within(4000, 10, Some(100), None), (100, 1));
    }

    /// 大きなJPEGは指定の大きさに縮み、小さい画像は大きくならない（#834）
    #[test]
    fn test_resize_jpeg() {
        let data = jpeg(400, 300);
        let prepared = prepare_image(
            &data,
            "photo.jpg",
            "image/jpeg",
            &options(Some(200), None, false),
        )
        .unwrap();
        assert!(prepared.rewritten);
        assert_eq!(prepared.mime_type, "image/jpeg");
        assert_eq!(prepared.filename, "photo.jpg");
        assert_eq!(dimensions(&prepared.data), (200, 150));
        assert_eq!(prepared.original, (400, 300, data.len()));
        assert_eq!(prepared.result.0, 200);

        // 小さい画像は、そのまま送る
        let prepared = prepare_image(
            &data,
            "photo.jpg",
            "image/jpeg",
            &options(Some(1200), Some(1200), false),
        )
        .unwrap();
        assert!(!prepared.rewritten);
        assert_eq!(prepared.data, data);
    }

    /// WebPに変えると、拡張子・MIMEタイプが変わり、中身の検査に通る（#834）
    #[test]
    fn test_convert_to_webp() {
        let data = jpeg(400, 300);
        let prepared =
            prepare_image(&data, "photo.JPG", "image/jpeg", &options(None, None, true)).unwrap();
        assert_eq!(prepared.mime_type, "image/webp");
        assert_eq!(prepared.filename, "photo.webp");
        assert!(super::super::file_signature_matches(
            "image/webp",
            &prepared.data
        ));
        assert_eq!(dimensions(&prepared.data), (400, 300));

        // 透明のあるPNGは、透明を保つ
        let data = png_with_alpha(64, 32);
        let prepared = prepare_image(
            &data,
            "icon.png",
            "image/png",
            &options(Some(32), None, true),
        )
        .unwrap();
        let image = image::load_from_memory(&prepared.data).unwrap();
        assert!(image.color().has_alpha());
        assert_eq!((image.width(), image.height()), (32, 16));
    }

    /// 縦向きの写真（EXIFのOrientation）は、画素を回して正しい向きにする（#834）
    #[test]
    fn test_orientation_is_applied() {
        let data = with_orientation(&jpeg(400, 300), 6);
        let prepared = prepare_image(
            &data,
            "photo.jpg",
            "image/jpeg",
            &options(Some(1000), None, true),
        )
        .unwrap();
        assert_eq!(prepared.original.0, 300);
        assert_eq!(dimensions(&prepared.data), (300, 400));
        // 小さくても、qualityを渡せば書き直す（向きを反映し、EXIFを除く）
        let prepared = prepare_image(
            &data,
            "photo.jpg",
            "image/jpeg",
            &ImageOptions {
                quality: Some(70),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(prepared.rewritten);
        assert_eq!(dimensions(&prepared.data), (300, 400));
        assert!(!prepared.data.windows(6).any(|w| w == b"Exif\0\0"));
    }

    /// 色のプロファイル（ICC）は、WebPに変えても残す
    #[test]
    fn test_icc_profile_is_kept() {
        let icc = fake_icc(b"RGB ");
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, Rgb([1, 2, 3])));
        for format in [ImageFormat::Jpeg, ImageFormat::WebP] {
            let data = encode(&image, format, 80, Some(icc.clone())).unwrap();
            let mut decoder = ImageReader::with_format(Cursor::new(&data), format)
                .into_decoder()
                .unwrap();
            assert_eq!(
                decoder.icc_profile().unwrap(),
                Some(icc.clone()),
                "{format:?}"
            );
            assert_eq!(dimensions(&data), (8, 8));
        }
        // 透明のある（VP8Xの）WebPにも入れる
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 4])));
        let data = encode(&image, ImageFormat::WebP, 80, Some(fake_icc(b"RGB "))).unwrap();
        let mut decoder = ImageReader::with_format(Cursor::new(&data), ImageFormat::WebP)
            .into_decoder()
            .unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), Some(fake_icc(b"RGB ")));
        assert!(image::load_from_memory(&data).unwrap().color().has_alpha());
    }

    #[test]
    fn test_unsupported_inputs() {
        // GIF等は縮小・変換しない
        assert!(matches!(
            prepare_image(
                b"GIF89a",
                "a.gif",
                "image/gif",
                &options(Some(10), None, false)
            ),
            Err(McpError::InvalidParams(_))
        ));
        // アニメーションのWebP
        let mut animated = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0".to_vec();
        animated.extend_from_slice(&[0; 6]);
        assert!(matches!(
            prepare_image(
                &animated,
                "a.webp",
                "image/webp",
                &options(Some(10), None, false)
            ),
            Err(McpError::InvalidParams(_))
        ));
        // 壊れた画像
        assert!(matches!(
            prepare_image(
                b"\xff\xd8\xffnot a jpeg",
                "a.jpg",
                "image/jpeg",
                &options(Some(10), None, false)
            ),
            Err(McpError::InvalidParams(_))
        ));
    }

    /// 色空間（ヘッダーの16〜19バイト目）だけを持つ、色のプロファイルの代わり
    fn fake_icc(color_space: &[u8; 4]) -> Vec<u8> {
        let mut icc = vec![0u8; 24];
        icc[16..20].copy_from_slice(color_space);
        icc
    }

    /// PNGのチャンクを並べる（CRCは読まないので0）
    fn png_chunks(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, body) in chunks {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(*kind);
            out.extend_from_slice(body);
            out.extend_from_slice(&[0; 4]);
        }
        out
    }

    /// アニメーションのPNG（APNG）は、書き直すと最初のこまだけになるので
    /// 断る（PR #881のレビュー）
    #[test]
    fn test_animated_png_is_refused() {
        let ihdr: &[u8] = &[0; 13];
        let apng = png_chunks(&[(b"IHDR", ihdr), (b"acTL", &[0; 8]), (b"IDAT", &[])]);
        assert!(is_animated_png(&apng));
        assert!(matches!(
            prepare_image(&apng, "a.png", "image/png", &options(Some(10), None, false)),
            Err(McpError::InvalidParams(m)) if m.contains("animated")
        ));
        // `IDAT`の後ろの`acTL`は数えない。普通のPNGも
        assert!(!is_animated_png(&png_chunks(&[
            (b"IHDR", ihdr),
            (b"IDAT", &[]),
            (b"acTL", &[0; 8])
        ])));
        assert!(!is_animated_png(&png_with_alpha(4, 4)));
        // 壊れた長さで、範囲の外を読まない
        let mut broken = png_chunks(&[(b"IHDR", ihdr)]);
        broken[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(!is_animated_png(&broken));
    }

    /// PNGは、ビット深度と色の形式（16bit・グレー）を保つ（PR #881のレビュー）
    #[test]
    fn test_png_keeps_bit_depth_and_color_type() {
        for image in [
            DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
                8,
                4,
                Rgb([1000u16, 2000, 60000]),
            )),
            DynamicImage::ImageLuma8(image::GrayImage::from_pixel(8, 4, image::Luma([77]))),
            DynamicImage::ImageLumaA16(image::ImageBuffer::from_pixel(
                8,
                4,
                image::LumaA([500u16, 40000]),
            )),
        ] {
            let mut data = Vec::new();
            image::codecs::png::PngEncoder::new(&mut data)
                .write_image(image.as_bytes(), 8, 4, image.color().into())
                .unwrap();
            let prepared =
                prepare_image(&data, "a.png", "image/png", &options(Some(4), None, false)).unwrap();
            let result = image::load_from_memory(&prepared.data).unwrap();
            assert_eq!(result.color(), image.color());
            assert_eq!((result.width(), result.height()), (4, 2));
        }
    }

    /// 色のプロファイルは、書き出す画素の色空間と合うときだけ残す。グレーの
    /// JPEGはグレーのまま書く（PR #881のレビュー）
    #[test]
    fn test_icc_profile_must_match_the_pixels() {
        assert!(icc_matches(&fake_icc(b"RGB "), false));
        assert!(icc_matches(&fake_icc(b"GRAY"), true));
        assert!(!icc_matches(&fake_icc(b"GRAY"), false));
        assert!(!icc_matches(&fake_icc(b"CMYK"), false));
        assert!(!icc_matches(&[1, 2, 3], false));

        let gray = DynamicImage::ImageLuma8(image::GrayImage::from_pixel(8, 8, image::Luma([50])));
        let icc_of = |data: &[u8], format| {
            ImageReader::with_format(Cursor::new(data), format)
                .into_decoder()
                .unwrap()
                .icc_profile()
                .unwrap()
        };
        let jpeg = encode(&gray, ImageFormat::Jpeg, 80, Some(fake_icc(b"GRAY"))).unwrap();
        assert_eq!(
            image::load_from_memory(&jpeg).unwrap().color(),
            ColorType::L8
        );
        assert_eq!(icc_of(&jpeg, ImageFormat::Jpeg), Some(fake_icc(b"GRAY")));
        // WebPの画素はRGBなので、グレーのプロファイルは付けない
        let webp = encode(&gray, ImageFormat::WebP, 80, Some(fake_icc(b"GRAY"))).unwrap();
        assert_eq!(icc_of(&webp, ImageFormat::WebP), None);
        // RGBの画像に、CMYKのプロファイルは付けない
        let rgb = DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, Rgb([1, 2, 3])));
        let jpeg = encode(&rgb, ImageFormat::Jpeg, 80, Some(fake_icc(b"CMYK"))).unwrap();
        assert_eq!(icc_of(&jpeg, ImageFormat::Jpeg), None);
    }

    /// 書き直さなくてよければ、画素を読まずに、そのまま送る（PR #881の
    /// レビュー）。画素のデータが壊れていても、大きさが読めれば通る
    /// PNGは可逆なので、`quality`だけなら書き直さない（PR #881のレビュー）
    #[test]
    fn test_quality_alone_does_not_rewrite_png() {
        let data = png_with_alpha(8, 8);
        let quality = |convert_to_webp| ImageOptions {
            quality: Some(70),
            convert_to_webp,
            ..Default::default()
        };
        let prepared = prepare_image(&data, "a.png", "image/png", &quality(false)).unwrap();
        assert!(!prepared.rewritten);
        assert_eq!(prepared.data, data);
        // WebPに変えるなら、書き直す
        let prepared = prepare_image(&data, "a.png", "image/png", &quality(true)).unwrap();
        assert!(prepared.rewritten);
        assert_eq!(prepared.mime_type, "image/webp");
    }

    /// 元がWebPでも、`convert_to: "webp"`を渡せば書き直す（縮めなくても、
    /// `quality`が無くても）。PR #881のレビュー
    #[test]
    fn test_convert_to_webp_rewrites_webp_input() {
        let data = encode(
            &DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, Rgb([1, 2, 3]))),
            ImageFormat::WebP,
            80,
            None,
        )
        .unwrap();
        let prepared =
            prepare_image(&data, "a.webp", "image/webp", &options(None, None, true)).unwrap();
        assert!(prepared.rewritten);
        assert_eq!(prepared.filename, "a.webp");
        assert_eq!(prepared.mime_type, "image/webp");
    }

    /// PNGのチャンク（CRCも計算する）
    fn png_chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut crc = 0xffff_ffffu32;
        for &byte in kind.iter().chain(body) {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        let mut out = (body.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out.extend_from_slice(&(!crc).to_be_bytes());
        out
    }

    /// 展開するとメモリの上限を超える画像は、画素のバッファを確保する前に
    /// 断る（PR #881のレビュー）。14000×14000のRGBA8は784,000,000バイトで、
    /// `image`の既定の上限（512 MiB）を超える
    #[test]
    fn test_memory_limit_is_checked_before_decoding() {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&14_000u32.to_be_bytes());
        ihdr.extend_from_slice(&14_000u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.extend(png_chunk(b"IHDR", &ihdr));
        data.extend(png_chunk(b"IDAT", &[0x78, 0x9c]));
        data.extend(png_chunk(b"IEND", &[]));
        match prepare_image(
            &data,
            "a.png",
            "image/png",
            &options(Some(100), None, false),
        ) {
            Err(McpError::InvalidParams(message)) => {
                assert!(message.contains("Memory limit exceeded"), "{message}")
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn test_no_rewrite_does_not_decode_pixels() {
        let data = jpeg(400, 300);
        let truncated = &data[..data.len() / 2];
        let prepared = prepare_image(
            truncated,
            "photo.jpg",
            "image/jpeg",
            &options(Some(1000), None, false),
        )
        .unwrap();
        assert!(!prepared.rewritten);
        assert_eq!(prepared.original, (400, 300, truncated.len()));
        // 向きを反映した大きさで比べる（縦向きの写真）
        let rotated = with_orientation(&data, 6);
        let prepared = prepare_image(
            &rotated,
            "photo.jpg",
            "image/jpeg",
            &options(None, Some(400), false),
        )
        .unwrap();
        assert!(!prepared.rewritten);
        assert_eq!((prepared.original.0, prepared.original.1), (300, 400));
    }

    #[test]
    fn test_with_extension() {
        // 上限の255文字を超えない（#910）
        let long = with_extension(&format!("{}.jpg", "あ".repeat(251)), "webp");
        assert_eq!(long.chars().count(), 255);
        assert!(long.ends_with("あ.webp"));
        let stem = "a".repeat(250);
        assert_eq!(
            with_extension(&format!("{stem}.jpg"), "webp"),
            format!("{stem}.webp")
        );
        assert_eq!(with_extension("photo.JPG", "webp"), "photo.webp");
        assert_eq!(with_extension("a.b.png", "webp"), "a.b.webp");
        assert_eq!(with_extension("noext", "webp"), "noext.webp");
    }
}
