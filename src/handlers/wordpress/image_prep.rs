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

use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits};

use crate::mcp::McpError;

/// 画質の既定（JPEG・WebP）
const DEFAULT_QUALITY: u8 = 80;

/// 読み込む画像の大きさの上限（px）。巨大な画像で、メモリを使い切らない
/// ように（画素の数は、`image`の既定のメモリの上限でも抑える）
const MAX_DECODE_DIMENSION: u32 = 20_000;

/// libwebpが書き出せる大きさの上限（px）
const MAX_WEBP_DIMENSION: u32 = 16_383;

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
                "The image ({ow}x{oh}, {ob} bytes) was within max_width and max_height, so it was sent as it is"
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
    if format == ImageFormat::WebP && is_animated_webp(data) {
        return Err(McpError::InvalidParams(
            "max_width, max_height, convert_to and quality do not work with an animated WebP: only its first frame would be kept".to_string(),
        ));
    }

    let (image, icc_profile) = decode(data, format)?;
    let (width, height) = (image.width(), image.height());
    let original = (width, height, data.len());
    let target = fit_within(width, height, options.max_width, options.max_height);
    if target == (width, height) && !options.convert_to_webp && options.quality.is_none() {
        return Ok(PreparedImage {
            data: data.to_vec(),
            filename: filename.to_string(),
            mime_type: canonical_mime(format),
            original,
            result: (width, height, data.len()),
            rewritten: false,
        });
    }

    let image = if target == (width, height) {
        image
    } else {
        image.resize_exact(target.0, target.1, image::imageops::FilterType::Lanczos3)
    };
    let quality = options.quality.unwrap_or(DEFAULT_QUALITY);
    let output_format = if options.convert_to_webp {
        ImageFormat::WebP
    } else {
        format
    };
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

/// 画像を読み、EXIFの向きを画素に反映する。色のプロファイルも返す
fn decode(data: &[u8], format: ImageFormat) -> Result<(DynamicImage, Option<Vec<u8>>), McpError> {
    let invalid =
        |e: image::ImageError| McpError::InvalidParams(format!("The image cannot be read: {e}"));
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(invalid)?;
    let orientation = decoder.orientation().map_err(invalid)?;
    // 色のプロファイルが読めなくても、画像は送れる
    let icc_profile = decoder.icc_profile().ok().flatten();
    let mut image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    image.apply_orientation(orientation);
    Ok((image, icc_profile))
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
            let rgb = image.to_rgb8();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            if let Some(icc) = icc_profile {
                let _ = encoder.set_icc_profile(icc);
            }
            encoder
                .write_image(
                    &rgb,
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .map_err(|e| failed(e.to_string()))?;
        }
        ImageFormat::Png => {
            // PNGは可逆なので、qualityは使わない
            let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
            if let Some(icc) = icc_profile {
                let _ = encoder.set_icc_profile(icc);
            }
            let (color, bytes) = if image.color().has_alpha() {
                (image::ExtendedColorType::Rgba8, image.to_rgba8().into_raw())
            } else {
                (image::ExtendedColorType::Rgb8, image.to_rgb8().into_raw())
            };
            encoder
                .write_image(&bytes, image.width(), image.height(), color)
                .map_err(|e| failed(e.to_string()))?;
        }
        _ => {
            let (width, height) = (image.width(), image.height());
            if width > MAX_WEBP_DIMENSION || height > MAX_WEBP_DIMENSION {
                return Err(McpError::InvalidParams(format!(
                    "The image is {width}x{height}: WebP is at most {MAX_WEBP_DIMENSION} pixels on each side. Pass max_width and max_height to make it smaller"
                )));
            }
            let webp = if image.color().has_alpha() {
                let rgba = image.to_rgba8();
                webp::Encoder::from_rgba(&rgba, width, height)
                    .encode(f32::from(quality))
                    .to_vec()
            } else {
                let rgb = image.to_rgb8();
                webp::Encoder::from_rgb(&rgb, width, height)
                    .encode(f32::from(quality))
                    .to_vec()
            };
            out = match icc_profile {
                Some(icc) if !icc.is_empty() => with_webp_icc_profile(&webp, &icc, width, height)
                    .ok_or_else(|| {
                    failed("libwebp returned an unexpected WebP file".to_string())
                })?,
                _ => webp,
            };
        }
    }
    Ok(out)
}

/// 拡張子を変える（無ければ足す）
fn with_extension(filename: &str, extension: &str) -> String {
    let stem = filename.rsplit_once('.').map_or(filename, |(stem, _)| stem);
    format!("{stem}.{extension}")
}

/// アニメーションのWebPか（VP8Xのアニメーションの印）
fn is_animated_webp(data: &[u8]) -> bool {
    data.len() > 20 && &data[12..16] == b"VP8X" && data[20] & 0x02 != 0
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
        let icc = vec![1u8, 2, 3, 4, 5];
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
        let data = encode(&image, ImageFormat::WebP, 80, Some(vec![9, 8, 7])).unwrap();
        let mut decoder = ImageReader::with_format(Cursor::new(&data), ImageFormat::WebP)
            .into_decoder()
            .unwrap();
        assert_eq!(decoder.icc_profile().unwrap(), Some(vec![9, 8, 7]));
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

    #[test]
    fn test_with_extension() {
        assert_eq!(with_extension("photo.JPG", "webp"), "photo.webp");
        assert_eq!(with_extension("a.b.png", "webp"), "a.b.webp");
        assert_eq!(with_extension("noext", "webp"), "noext.webp");
    }
}
