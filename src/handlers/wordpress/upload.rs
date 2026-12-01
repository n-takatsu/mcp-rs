//! アップロードするファイルの確かめ（種類・大きさ・許可フォルダ）

use super::*;

/// `upload_media`で許可する最大ファイルサイズ（10 MiB）の絶対上限。
/// 実効上限は通常これより小さく、トランスポートのメッセージサイズ上限
/// （STDIOの`max_message_size`・HTTPの`max_request_size`、既定1 MiB）に
/// base64の膨張分を加味した値になる。運用者がトランスポート側の上限を
/// 引き上げた場合でも、WordPressへのアップロードはこの値で頭打ちになる。
pub(super) const MAX_UPLOAD_SIZE_BYTES: usize = 10 * 1024 * 1024;

/// `MAX_UPLOAD_SIZE_BYTES`をbase64エンコードした場合の最大長。JSON-RPC
/// メッセージ自体の読み込み・パースは既にトランスポート層で済んでいる
/// ため、ここで防げるのはデコード時の追加のメモリ確保のみ（メッセージ
/// 全体のサイズ制御はトランスポートの責務）。
pub(super) const MAX_UPLOAD_BASE64_LEN: usize = MAX_UPLOAD_SIZE_BYTES.div_ceil(3) * 4;

/// PDFヘッダ（`%PDF-`）の探索範囲。PDF仕様上、ヘッダは先頭ちょうどで
/// なくとも先頭1024バイト以内にあればよく、BOMや空白を前置きする
/// ツールも存在するため。ただし前置きとして許すのはBOMと空白のみ
/// （`<html>...%PDF-`のようなHTML前置きのポリグロットは拒否する）。
pub(super) const PDF_HEADER_SEARCH_WINDOW: usize = 1024;

/// 検証エラーメッセージに含めるユーザー入力（mime_type・filename）の
/// 最大文字数。巨大な文字列がそのままエラー応答やログに反射されるのを
/// 防ぐ。
pub(super) const MAX_ECHOED_INPUT_CHARS: usize = 100;

/// `upload_media`で受け付けるファイル名の最大文字数（一般的なファイル
/// システムのファイル名上限に合わせる）。
pub(super) const MAX_UPLOAD_FILENAME_CHARS: usize = 255;

/// ファイル名として受け付けない文字かどうか。パス区切り、制御文字
/// （改行によるログ偽装等）、双方向テキスト制御文字（U+202E等で
/// `invoice\u{202E}gpj.exe`を`invoice exe.jpg`のように見せかける拡張子
/// 偽装）を拒否する。
pub(super) fn is_forbidden_filename_char(c: char) -> bool {
    c == '/'
        || c == '\\'
        || c.is_control()
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// エラーメッセージやツールスキーマで示す、許可MIMEタイプの一覧。
pub(super) fn allowed_upload_mime_list() -> String {
    ALLOWED_UPLOADS
        .iter()
        .map(|(m, _)| *m)
        .collect::<Vec<_>>()
        .join(", ")
}

/// PDFのヘッダが（BOM・空白の前置きを許容しつつ）先頭1024バイト以内に
/// あるかを判定する。
pub(super) fn has_pdf_header(data: &[u8]) -> bool {
    let window = &data[..data.len().min(PDF_HEADER_SEARCH_WINDOW)];
    let without_bom = window.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(window);
    let start = without_bom
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(without_bom.len());
    without_bom[start..].starts_with(b"%PDF-")
}

/// `upload_media`で許可するMIMEタイプと、それぞれに対応する許可拡張子。
/// WordPressは保存形式をMIMEではなく拡張子で判定する
/// （`wp_check_filetype_and_ext`）ため、拡張子も併せて検証しないと
/// 「`image/png`と宣言しつつ`x.html`として保存させる」ことができてしまう。
///
/// SVGは`<script>`を埋め込めるXMLベースの形式であり、WordPress自身も
/// 既定で無効化しているため含めない。`text/plain`等マジックナンバーを
/// 持たない自由形式も、内容を検証できない（任意のバイト列を素通し
/// させてしまう）ため含めない。同様に、ZIPベースのOffice文書（docx等）は
/// 「ZIPであること」までしか判定できず、QuickTime（mov）は先頭のatom
/// 順序が一定しないため含めない。全エントリが`file_signature_matches`で
/// 検証可能な形式であることを前提としている。
pub(super) const ALLOWED_UPLOADS: &[(&str, &[&str])] = &[
    ("image/jpeg", &["jpg", "jpeg", "jpe"]),
    ("image/png", &["png"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
    ("application/pdf", &["pdf"]),
    ("video/mp4", &["mp4", "m4v"]),
    ("video/webm", &["webm"]),
    ("video/ogg", &["ogv"]),
    ("audio/mpeg", &["mp3"]),
    ("audio/mp4", &["m4a"]),
    ("audio/wav", &["wav"]),
    ("audio/ogg", &["ogg", "oga"]),
];

/// ISO Base Media File Format（MP4/M4A等）は先頭4バイトがボックス長、
/// 続く4バイトが`ftyp`ボックスの識別子になる。
pub(super) fn is_iso_bmff(data: &[u8]) -> bool {
    data.len() >= 8 && &data[4..8] == b"ftyp"
}

/// MIMEタイプを比較用に正規化する。RFC 2045によりMIMEタイプは大文字
/// 小文字を区別しないため小文字化し、`; charset=...`等のパラメータを
/// 除去する。ブラウザやツールが報告する非標準の別名は正規の名前に寄せる。
pub(super) fn normalize_mime_type(mime_type: &str) -> String {
    let base = mime_type
        .split_once(';')
        .map_or(mime_type, |(base, _)| base)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/jpg" | "image/pjpeg" => "image/jpeg".to_string(),
        "image/x-png" => "image/png".to_string(),
        "audio/mp3" => "audio/mpeg".to_string(),
        "audio/x-m4a" => "audio/mp4".to_string(),
        "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => "audio/wav".to_string(),
        _ => base,
    }
}

/// ファイル先頭バイト（マジックナンバー）が宣言されたMIMEタイプと
/// 一致するか検証する。先頭数バイトのみを見るヒューリスティックであり、
/// 正しいヘッダの後ろに別形式の内容を連結したポリグロットファイルまでは
/// 検出できない。目的はあくまで明白なMIME偽装（実行ファイルやHTMLを
/// 画像と称する等）を弾くことにある。シグネチャ未定義の形式は拒否する
/// （fail-closed）。
pub(super) fn file_signature_matches(mime_type: &str, data: &[u8]) -> bool {
    match mime_type {
        "image/jpeg" => data.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/png" => data.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        "image/gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "image/webp" => data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP",
        "application/pdf" => has_pdf_header(data),
        "video/mp4" | "audio/mp4" => is_iso_bmff(data),
        "video/webm" => data.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
        "video/ogg" | "audio/ogg" => data.starts_with(b"OggS"),
        // ID3タグ付き、またはMPEGフレーム同期ワード（先頭11ビットが1）
        "audio/mpeg" => {
            data.starts_with(b"ID3")
                || (data.len() >= 2 && data[0] == 0xFF && data[1] & 0xE0 == 0xE0)
        }
        "audio/wav" => data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE",
        _ => false,
    }
}

/// `upload_media`の入力を検証し、WordPressへ送る正規化済みMIMEタイプを
/// 返す。サイズ上限・MIME許可リスト・拡張子とMIMEの整合・マジック
/// ナンバーの順に検証する。
pub(super) fn validate_upload(
    file_data: &[u8],
    filename: &str,
    mime_type: &str,
) -> Result<&'static str, McpError> {
    // 中身の検証（マジックナンバー）より前に判定し、原因が分かるエラーにする
    if file_data.is_empty() {
        return Err(McpError::InvalidParams("File is empty".to_string()));
    }

    if file_data.len() > MAX_UPLOAD_SIZE_BYTES {
        return Err(McpError::InvalidParams(format!(
            "File too large: {} bytes (max {} bytes)",
            file_data.len(),
            MAX_UPLOAD_SIZE_BYTES
        )));
    }

    let normalized = normalize_mime_type(mime_type);
    let Some(&(canonical, allowed_extensions)) =
        ALLOWED_UPLOADS.iter().find(|(m, _)| *m == normalized)
    else {
        return Err(McpError::InvalidParams(format!(
            "mime_type '{}' is not allowed. Allowed types: {}",
            truncate_chars_with_ellipsis(mime_type, MAX_ECHOED_INPUT_CHARS),
            allowed_upload_mime_list()
        )));
    };

    if filename.chars().count() > MAX_UPLOAD_FILENAME_CHARS {
        return Err(McpError::InvalidParams(format!(
            "filename too long (max {} characters)",
            MAX_UPLOAD_FILENAME_CHARS
        )));
    }

    // WordPress側のサニタイズに頼らずここで拒否する
    if filename.chars().any(is_forbidden_filename_char) {
        return Err(McpError::InvalidParams(format!(
            "filename {:?} must not contain path separators or control characters",
            truncate_chars_with_ellipsis(filename, MAX_ECHOED_INPUT_CHARS)
        )));
    }

    let extension = filename_extension(filename).map(|ext| ext.to_ascii_lowercase());
    if !extension.is_some_and(|e| allowed_extensions.contains(&e.as_str())) {
        return Err(McpError::InvalidParams(format!(
            "filename '{}' extension does not match mime_type '{}' (allowed: {})",
            truncate_chars_with_ellipsis(filename, MAX_ECHOED_INPUT_CHARS),
            canonical,
            allowed_extensions.join(", ")
        )));
    }

    if !file_signature_matches(canonical, file_data) {
        return Err(McpError::InvalidParams(format!(
            "File content does not match declared mime_type '{}'",
            canonical
        )));
    }

    Ok(canonical)
}

/// 設定の`upload_allowed_dirs`を正規化する。存在しないフォルダや
/// フォルダでないパスが指定されていれば起動時にエラーにする（設定の
/// 書き間違いで`file_path`が黙って使えなくなるのを避けるため）。
pub(super) fn canonicalize_upload_dirs(dirs: &[String]) -> Result<Vec<PathBuf>, String> {
    dirs.iter()
        .map(|dir| {
            std::fs::canonicalize(dir)
                .ok()
                .filter(|path| path.is_dir())
                .ok_or_else(|| {
                    format!(
                        "upload_allowed_dirs entry '{}' is not an existing directory",
                        dir
                    )
                })
        })
        .collect()
}

/// `file_path`が許可フォルダの外か、無いファイルを指したときのエラー
pub(super) const UPLOAD_PATH_NOT_ALLOWED: &str =
    "file_path must be an existing file inside one of upload_allowed_dirs";

/// [`UPLOAD_PATH_NOT_ALLOWED`]に、使える許可フォルダと次の手を足した文（#819）。
/// フォルダの名前を出しても、外のファイルの有無は分からない（同じ文のまま）
pub(super) fn upload_path_not_allowed_with_dirs(allowed_dirs: &[PathBuf]) -> String {
    let dirs: Vec<String> = allowed_dirs.iter().map(|dir| display_dir(dir)).collect();
    format!(
        "{UPLOAD_PATH_NOT_ALLOWED} ({}). Copy the file into one of these folders and retry with its new path. Avoid file_data for anything but small files: it is slow, and large files cannot be sent with it",
        dirs.join("; ")
    )
}

/// 正規化したフォルダを、設定に書く形で表す。Windowsの正規化が付ける
/// `\\?\`（`\\?\C:\…`）を外す。`\\?\UNC\…`等は、そのまま
pub(super) fn display_dir(dir: &Path) -> String {
    let text = dir.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text,
    }
}

/// `upload_media`の`file_path`を、許可フォルダ内の実在するファイルの
/// 正規化済みパスに解決する。
///
/// 判定は正規化（`..`・シンボリックリンクの解決）後のパスで行うため、
/// `..`やリンクで許可フォルダの外に出ることはできない。許可フォルダの外を
/// 指す場合と、ファイルが存在しない場合は同じエラーにする（許可フォルダ
/// 外のファイルの有無が分からないように）。
///
/// Windowsでは、ドライブ名で始まるパス（`C:\…`・`\\?\C:\…`）だけ受け付ける。
/// UNC（`\\host\share\…`）・デバイス（`\\.\…`）のパスは、正規化の時点で
/// SMB等の接続が始まり、Windowsの資格情報が送られうるので、正規化の前に
/// 断る（#750）。
pub(super) fn resolve_upload_path(
    file_path: &str,
    allowed_dirs: &[PathBuf],
) -> Result<PathBuf, McpError> {
    if allowed_dirs.is_empty() {
        return Err(McpError::InvalidParams(
            "file_path is disabled. Set upload_allowed_dirs in [handlers.wordpress] to enable it, or use file_data".to_string(),
        ));
    }

    let path = Path::new(file_path);
    // 相対パスはmcp-rsの作業ディレクトリ（起動のされ方で変わる）基準に
    // なり、意図しない場所を指しうるため受け付けない
    if !path.is_absolute() {
        return Err(McpError::InvalidParams(
            "file_path must be an absolute path".to_string(),
        ));
    }
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(McpError::InvalidParams(
                "file_path must be a path on a local drive (such as C:\\...), not a network (UNC) or device path".to_string(),
            ));
        }
    }

    std::fs::canonicalize(path)
        .ok()
        .filter(|canonical| {
            canonical.is_file() && allowed_dirs.iter().any(|dir| canonical.starts_with(dir))
        })
        .ok_or_else(|| McpError::InvalidParams(UPLOAD_PATH_NOT_ALLOWED.to_string()))
}

/// ファイル名の拡張子から、`upload_media`で許可するMIMEタイプを決める
/// （`file_path`で`mime_type`が省略された場合用）。中身の検証は
/// `validate_upload`で別途行う。
pub(super) fn mime_type_for_filename(filename: &str) -> Option<&'static str> {
    let extension = filename_extension(filename)?.to_ascii_lowercase();
    ALLOWED_UPLOADS
        .iter()
        .find(|(_, extensions)| extensions.contains(&extension.as_str()))
        .map(|(mime_type, _)| *mime_type)
}

/// `resolve_upload_path`で確かめたファイル（正規化済みのパス）を開き、
/// 開いたものが、確かめたファイルかを比べる（#750）。確かめた後に、許可
/// フォルダの中の項目をシンボリックリンク・ジャンクションに差し替えて、
/// 外のファイルを読ませないように。
///
/// - Windows: 開いたハンドルの実際のパス（`GetFinalPathNameByHandleW`。
///   `std::fs::canonicalize`と同じ形）が、確かめたパスと同じか
/// - Unix: 最後の項目のリンクはたどらずに開き（`O_NOFOLLOW`）、パスを
///   正規化し直して同じか、そのパスのファイルと開いたファイルが同じ
///   （デバイス・inode）かを比べる。途中のフォルダを、開く前と、比べる
///   間とで2回差し替えられる場合は防げない
pub(super) fn open_checked_upload_file(canonical: &Path) -> Result<std::fs::File, McpError> {
    let read_error =
        |e: std::io::Error| McpError::InvalidParams(format!("Failed to read file_path: {}", e));
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(canonical).map_err(read_error)?;

    #[cfg(windows)]
    let same = final_path_of(&file).map_err(read_error)? == canonical;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt as _;
        let opened = file.metadata().map_err(read_error)?;
        std::fs::canonicalize(canonical).is_ok_and(|again| again == canonical)
            && std::fs::metadata(canonical)
                .is_ok_and(|now| now.dev() == opened.dev() && now.ino() == opened.ino())
    };
    #[cfg(not(any(unix, windows)))]
    let same = std::fs::canonicalize(canonical).is_ok_and(|again| again == canonical);

    if !same {
        return Err(McpError::InvalidParams(
            "file_path changed while it was being opened (for example, replaced with a link), so it was not read".to_string(),
        ));
    }
    Ok(file)
}

/// 開いたファイルの実際のパス（`\\?\C:\…`）。リンク・ジャンクションは
/// 解決済み。`std::fs::canonicalize`も同じ関数・同じ形で返す
#[cfg(windows)]
pub(super) fn final_path_of(file: &std::fs::File) -> std::io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: 開いているファイルのハンドルと、`buffer.len()`文字を
        // 書けるバッファーを渡す。フラグの0は、正規化した名前・ドライブ名
        // の形（FILE_NAME_NORMALIZED | VOLUME_NAME_DOS）
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        if len == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // 足りなければ、要る大きさ（終わりの0を含む）が返る
        if len >= buffer.len() {
            buffer.resize(len, 0);
            continue;
        }
        buffer.truncate(len);
        return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buffer)));
    }
}

/// アップロードするファイルを読み込む。`path`は`resolve_upload_path`が
/// 返した正規化済みのパス。上限を超える分は読まない
/// （確認後にファイルが大きくなった場合も含め、メモリに載せる量を
/// 上限+1バイトに抑える）。
pub(super) async fn read_upload_file(path: &Path) -> Result<Vec<u8>, McpError> {
    use tokio::io::AsyncReadExt as _;

    let canonical = path.to_path_buf();
    let file = tokio::task::spawn_blocking(move || open_checked_upload_file(&canonical))
        .await
        .map_err(|e| McpError::Other(format!("Failed to read file_path: {}", e)))??;
    let file = tokio::fs::File::from_std(file);
    let mut data = Vec::new();
    file.take(MAX_UPLOAD_SIZE_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .await
        .map_err(|e| McpError::InvalidParams(format!("Failed to read file_path: {}", e)))?;
    if data.len() > MAX_UPLOAD_SIZE_BYTES {
        return Err(McpError::InvalidParams(format!(
            "File too large (max {} bytes)",
            MAX_UPLOAD_SIZE_BYTES
        )));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_file_signature_matches() {
        assert!(file_signature_matches("image/png", PNG_BYTES));
        assert!(file_signature_matches(
            "image/jpeg",
            &[0xFF, 0xD8, 0xFF, 0xE0]
        ));
        assert!(file_signature_matches("image/gif", b"GIF89a\x00\x00"));
        assert!(file_signature_matches(
            "image/webp",
            b"RIFF\x00\x00\x00\x00WEBP"
        ));
        assert!(file_signature_matches("application/pdf", b"%PDF-1.4\n"));

        // 動画・音声
        assert!(file_signature_matches(
            "video/mp4",
            b"\x00\x00\x00\x20ftypisom"
        ));
        assert!(file_signature_matches(
            "audio/mp4",
            b"\x00\x00\x00\x20ftypM4A "
        ));
        assert!(file_signature_matches(
            "video/webm",
            &[0x1A, 0x45, 0xDF, 0xA3, 0x00]
        ));
        assert!(file_signature_matches("video/ogg", b"OggS\x00"));
        assert!(file_signature_matches("audio/ogg", b"OggS\x00"));
        assert!(file_signature_matches("audio/mpeg", b"ID3\x04\x00"));
        assert!(file_signature_matches("audio/mpeg", &[0xFF, 0xFB, 0x90]));
        assert!(file_signature_matches(
            "audio/wav",
            b"RIFF\x00\x00\x00\x00WAVE"
        ));
        assert!(!file_signature_matches("video/mp4", b"<html></html>"));
        assert!(!file_signature_matches("audio/mpeg", b"MZ\x90\x00"));
        // WebP（RIFF/WEBP）をWAVと偽ることはできない
        assert!(!file_signature_matches(
            "audio/wav",
            b"RIFF\x00\x00\x00\x00WEBP"
        ));

        // PDFヘッダは先頭1024バイト以内にあればよい
        assert!(file_signature_matches(
            "application/pdf",
            b"\xEF\xBB\xBF\n%PDF-1.7\n"
        ));

        assert!(!file_signature_matches("image/png", b"not a png"));
        assert!(!file_signature_matches("application/pdf", b"<html></html>"));
        let mut late_pdf_header = vec![b' '; PDF_HEADER_SEARCH_WINDOW];
        late_pdf_header.extend_from_slice(b"%PDF-1.7");
        assert!(!file_signature_matches("application/pdf", &late_pdf_header));
        // BOM・空白以外の前置き（HTML等）を持つポリグロットは拒否する
        assert!(!file_signature_matches(
            "application/pdf",
            b"<html><script>alert(1)</script><!-- %PDF-1.7 -->"
        ));
        // シグネチャ未定義の形式はfail-closedで拒否する
        assert!(!file_signature_matches("text/plain", b"hello"));
    }

    #[test]
    fn test_validate_upload_accepts_legitimate_files() {
        assert_eq!(
            validate_upload(PNG_BYTES, "テスト画像.png", "image/png").unwrap(),
            "image/png"
        );
        assert_eq!(
            validate_upload(b"%PDF-1.7", "doc.pdf", "application/pdf").unwrap(),
            "application/pdf"
        );
        assert_eq!(
            validate_upload(b"\x00\x00\x00\x20ftypisom", "clip.mp4", "video/mp4").unwrap(),
            "video/mp4"
        );
        // 内容がMP4でも、拡張子が音声用(.m4a)ならvideo/mp4としては拒否
        assert_invalid_params(
            validate_upload(b"\x00\x00\x00\x20ftypisom", "clip.m4a", "video/mp4"),
            "extension",
        );
    }

    #[test]
    fn test_validate_upload_normalizes_mime_type_and_extension_case() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0];
        // 大文字小文字・パラメータ・image/jpg別名はいずれもimage/jpegに正規化
        assert_eq!(
            validate_upload(&jpeg, "a.JPG", "IMAGE/JPEG").unwrap(),
            "image/jpeg"
        );
        assert_eq!(
            validate_upload(&jpeg, "a.jpeg", "image/jpeg; charset=binary").unwrap(),
            "image/jpeg"
        );
        assert_eq!(
            validate_upload(&jpeg, "a.jpg", "image/jpg").unwrap(),
            "image/jpeg"
        );
        assert_eq!(
            validate_upload(&jpeg, "a.jpe", "image/pjpeg").unwrap(),
            "image/jpeg"
        );
        assert_eq!(
            validate_upload(PNG_BYTES, "a.png", "image/x-png").unwrap(),
            "image/png"
        );
        assert_eq!(
            validate_upload(b"ID3\x04\x00", "a.mp3", "audio/mp3").unwrap(),
            "audio/mpeg"
        );
        assert_eq!(
            validate_upload(b"RIFF\x00\x00\x00\x00WAVE", "a.WAV", "audio/x-wav").unwrap(),
            "audio/wav"
        );
    }

    #[test]
    fn test_validate_upload_rejects_oversized_file() {
        let oversized = vec![0u8; MAX_UPLOAD_SIZE_BYTES + 1];
        assert_invalid_params(
            validate_upload(&oversized, "big.png", "image/png"),
            "too large",
        );
    }

    #[test]
    fn test_validate_upload_rejects_disallowed_mime_types() {
        assert_invalid_params(
            validate_upload(b"#!/bin/sh", "x.sh", "application/x-sh"),
            "not allowed",
        );
        assert_invalid_params(
            validate_upload(b"<svg><script/></svg>", "x.svg", "image/svg+xml"),
            "not allowed",
        );
        // マジックナンバーで内容を検証できないため許可しない
        assert_invalid_params(
            validate_upload(b"hello", "x.txt", "text/plain"),
            "not allowed",
        );
    }

    #[test]
    fn test_validate_upload_rejects_extension_mismatch() {
        // 内容とMIMEは正しくても、WordPressは拡張子で保存形式を決めるため
        // .htmlとして保存させられると格納型XSSになりうる
        assert_invalid_params(
            validate_upload(PNG_BYTES, "x.html", "image/png"),
            "extension",
        );
        assert_invalid_params(
            validate_upload(PNG_BYTES, "no_extension", "image/png"),
            "extension",
        );
    }

    #[test]
    fn test_validate_upload_rejects_path_separators_and_control_chars() {
        for filename in [
            "a.png\\evil.html",
            "evil.html/.png",
            "../x.png",
            "x\n.png",
            "invoice\u{202E}gpj.exe.png",
        ] {
            assert_invalid_params(
                validate_upload(PNG_BYTES, filename, "image/png"),
                "path separators or control characters",
            );
        }
    }

    #[test]
    fn test_validate_upload_rejects_overlong_filename() {
        let filename = format!("{}.png", "a".repeat(MAX_UPLOAD_FILENAME_CHARS));
        assert_invalid_params(
            validate_upload(PNG_BYTES, &filename, "image/png"),
            "too long",
        );
    }

    #[test]
    fn test_validate_upload_truncates_echoed_input() {
        let huge_mime = "x".repeat(10_000);
        let err = validate_upload(PNG_BYTES, "a.png", &huge_mime).unwrap_err();
        assert!(err.to_string().len() < 1_000, "error echoed the full input");
    }

    #[test]
    fn test_validate_upload_rejects_mime_type_spoofing() {
        assert_invalid_params(
            validate_upload(b"this is not actually a png", "fake.png", "image/png"),
            "does not match",
        );
    }

    #[test]
    fn test_canonicalize_upload_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.png");
        std::fs::write(&file, PNG_HEADER).unwrap();

        let dirs = canonicalize_upload_dirs(&[dir.path().to_string_lossy().into_owned()]).unwrap();
        assert_eq!(dirs, vec![std::fs::canonicalize(dir.path()).unwrap()]);

        assert!(canonicalize_upload_dirs(&[]).unwrap().is_empty());
        // 存在しないフォルダ・ファイルは起動時にエラー
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        assert!(canonicalize_upload_dirs(&[missing]).is_err());
        assert!(canonicalize_upload_dirs(&[file.to_string_lossy().into_owned()]).is_err());
    }

    #[test]
    fn test_resolve_upload_path() {
        let root = tempfile::tempdir().unwrap();
        let allowed = root.path().join("allowed");
        let outside = root.path().join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(allowed.join("a.png"), PNG_HEADER).unwrap();
        std::fs::write(outside.join("secret.png"), PNG_HEADER).unwrap();
        let allowed_dirs =
            canonicalize_upload_dirs(&[allowed.to_string_lossy().into_owned()]).unwrap();
        let resolve = |p: &Path| resolve_upload_path(&p.to_string_lossy(), &allowed_dirs);

        // 許可フォルダ内のファイル
        assert_eq!(
            resolve(&allowed.join("a.png")).unwrap(),
            std::fs::canonicalize(allowed.join("a.png")).unwrap()
        );

        // 許可フォルダ外・..での脱出・存在しないファイル・フォルダ自体は、
        // いずれも同じエラー（外のファイルの有無が分からないように）
        let not_allowed = "file_path must be an existing file inside one of upload_allowed_dirs";
        for path in [
            outside.join("secret.png"),
            allowed.join("..").join("outside").join("secret.png"),
            allowed.join("missing.png"),
            allowed.clone(),
        ] {
            let msg = invalid_params_message(resolve(&path).map(|_| serde_json::Value::Null));
            assert_eq!(msg, not_allowed, "path: {}", path.display());
        }

        // 相対パスは受け付けない
        let msg = invalid_params_message(
            resolve_upload_path("a.png", &allowed_dirs).map(|_| serde_json::Value::Null),
        );
        assert!(msg.contains("absolute"), "got: {}", msg);

        // 許可フォルダ未設定なら無効
        let msg = invalid_params_message(
            resolve_upload_path(&allowed.join("a.png").to_string_lossy(), &[])
                .map(|_| serde_json::Value::Null),
        );
        assert!(msg.contains("upload_allowed_dirs"), "got: {}", msg);
    }

    #[test]
    fn test_resolve_upload_path_rejects_symlink_escaping_allowed_dir() {
        let root = tempfile::tempdir().unwrap();
        let allowed = root.path().join("allowed");
        let outside = root.path().join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.png"), PNG_HEADER).unwrap();
        let link = allowed.join("link.png");

        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(outside.join("secret.png"), &link).is_ok();
        // Windowsではシンボリックリンクの作成に権限（開発者モード等）が
        // 必要なため、作れない環境ではこのテストを実質スキップする
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(outside.join("secret.png"), &link).is_ok();
        if !created {
            eprintln!("skipping: cannot create a symlink in this environment");
            return;
        }

        let allowed_dirs =
            canonicalize_upload_dirs(&[allowed.to_string_lossy().into_owned()]).unwrap();
        assert!(resolve_upload_path(&link.to_string_lossy(), &allowed_dirs).is_err());
    }

    /// Windowsのジャンクション（ディレクトリへのリンク）は権限なしで
    /// 作れるため、Windowsでもリンクによる脱出を確実に検証できる
    #[cfg(windows)]
    #[test]
    fn test_resolve_upload_path_rejects_junction_escaping_allowed_dir() {
        let root = tempfile::tempdir().unwrap();
        let allowed = root.path().join("allowed");
        let outside = root.path().join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.png"), PNG_HEADER).unwrap();
        let junction = allowed.join("junction");

        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");

        let allowed_dirs =
            canonicalize_upload_dirs(&[allowed.to_string_lossy().into_owned()]).unwrap();
        let msg = invalid_params_message(
            resolve_upload_path(
                &junction.join("secret.png").to_string_lossy(),
                &allowed_dirs,
            )
            .map(|_| serde_json::Value::Null),
        );
        assert_eq!(
            msg,
            "file_path must be an existing file inside one of upload_allowed_dirs"
        );
    }

    /// Windowsで、UNC・デバイスのパスは、正規化（SMBの接続）の前に断る（#750）
    #[cfg(windows)]
    #[test]
    fn test_resolve_upload_path_rejects_unc_and_device_paths() {
        let dir = tempfile::tempdir().unwrap();
        let allowed_dirs =
            canonicalize_upload_dirs(&[dir.path().to_string_lossy().into_owned()]).unwrap();
        for path in [
            r"\\host.invalid\share\a.png",
            r"\\?\UNC\host.invalid\share\a.png",
            r"\\.\pipe\a.png",
            r"\\?\GLOBALROOT\Device\Mup\host.invalid\share\a.png",
        ] {
            let msg = invalid_params_message(
                resolve_upload_path(path, &allowed_dirs).map(|_| serde_json::Value::Null),
            );
            assert!(msg.contains("UNC"), "path: {path}, got: {msg}");
        }

        // ドライブ名のパス（`\\?\`付きも）は、これまでどおり
        std::fs::write(dir.path().join("a.png"), PNG_HEADER).unwrap();
        let canonical = std::fs::canonicalize(dir.path().join("a.png")).unwrap();
        assert_eq!(
            resolve_upload_path(&canonical.to_string_lossy(), &allowed_dirs).unwrap(),
            canonical
        );
    }

    /// 確かめた後に、途中のフォルダをリンクに差し替えられた場合（#750）。
    /// 確かめたパスのまま開くと外のファイルになるので、読まない
    #[test]
    fn test_open_checked_upload_file_rejects_replaced_path() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let allowed = root.join("allowed");
        let outside = root.join("outside");
        std::fs::create_dir(&allowed).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(allowed.join("a.png"), PNG_HEADER).unwrap();
        std::fs::write(outside.join("a.png"), PNG_HEADER).unwrap();

        // 確かめたファイルは開ける
        assert!(open_checked_upload_file(&allowed.join("a.png")).is_ok());

        // `allowed\sub`（確かめたときはフォルダ）が、外へのリンクになった
        let link = allowed.join("sub");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "mklink /J failed");
        }
        let msg = invalid_params_message(
            open_checked_upload_file(&link.join("a.png")).map(|_| serde_json::Value::Null),
        );
        assert!(
            msg.contains("changed while it was being opened"),
            "got: {msg}"
        );

        // 最後の項目がリンクになった場合も
        #[cfg(unix)]
        {
            let file_link = allowed.join("b.png");
            std::os::unix::fs::symlink(outside.join("a.png"), &file_link).unwrap();
            assert!(open_checked_upload_file(&file_link).is_err());
        }
    }

    #[test]
    fn test_mime_type_for_filename() {
        assert_eq!(mime_type_for_filename("a.png"), Some("image/png"));
        assert_eq!(mime_type_for_filename("a.JPG"), Some("image/jpeg"));
        assert_eq!(mime_type_for_filename("a.pdf"), Some("application/pdf"));
        assert_eq!(mime_type_for_filename("a.svg"), None);
        assert_eq!(mime_type_for_filename(".env"), None);
        assert_eq!(mime_type_for_filename("noext"), None);
    }

    #[tokio::test]
    async fn test_read_upload_file_rejects_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap().join("big.png");
        std::fs::write(&path, vec![0u8; MAX_UPLOAD_SIZE_BYTES + 1]).unwrap();
        let msg = invalid_params_message(
            read_upload_file(&path)
                .await
                .map(|_| serde_json::Value::Null),
        );
        assert!(msg.contains("too large"), "got: {}", msg);

        std::fs::write(&path, PNG_HEADER).unwrap();
        assert_eq!(read_upload_file(&path).await.unwrap(), PNG_HEADER);
    }

    /// Windowsの正規化が付ける`\\?\`を、表示では外す（#819）
    #[test]
    fn test_display_dir() {
        assert_eq!(
            display_dir(Path::new(r"\\?\C:\Users\me\upload")),
            r"C:\Users\me\upload"
        );
        assert_eq!(
            display_dir(Path::new(r"\\?\UNC\host\share")),
            r"\\?\UNC\host\share"
        );
        assert_eq!(display_dir(Path::new("/home/me/upload")), "/home/me/upload");
    }

    #[test]
    fn test_validate_upload_rejects_empty_file() {
        let result = validate_upload(&[], "a.png", "image/png");
        assert!(
            matches!(result, Err(McpError::InvalidParams(ref msg)) if msg == "File is empty"),
            "got: {:?}",
            result
        );
    }
}
