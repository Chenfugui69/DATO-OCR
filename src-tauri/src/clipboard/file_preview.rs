//! 文件记录仍用原路径复制、粘贴。普通图片只缓存一张预览，GIF 保留动画。

use std::io::Read;
use std::path::Path;

use image::{ImageFormat, RgbaImage};
use tauri::AppHandle;

use crate::{imaging, platform, state::state};

fn is_picture_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "apng"
            | "jpg"
            | "jpeg"
            | "jfif"
            | "bmp"
            | "gif"
            | "webp"
            | "heic"
            | "heif"
            | "avif"
            | "tif"
            | "tiff"
    )
}

// 是否值得取同次复制附带的标准图片格式。这里不打开任何文件。
pub(crate) fn may_have_bitmap(path: &Path) -> bool {
    is_picture_file(path)
        || path.extension().is_none_or(|ext| {
            matches!(
                ext.to_string_lossy().to_ascii_lowercase().as_str(),
                "" | "tmp" | "temp" | "dat" | "cache" | "bin" | "wxgf"
            )
        })
}

pub(crate) fn from_wechat(source: Option<&str>) -> bool {
    let app = source.unwrap_or_default().trim().to_ascii_lowercase();
    let app = app.strip_suffix(".exe").unwrap_or(&app);
    matches!(app, "wechat" | "weixin" | "微信" | "微信电脑版" | "微信 (wechat)")
}

/// 普通文件没有伴随位图时，只有已知图片名和微信的临时图片候选才允许读文件头。
/// 文件名只决定是否尝试，最终按真实文件头识别，不能把任意 .dat 缓存为图片。
fn can_read_file(path: &Path, source: Option<&str>) -> bool {
    if is_picture_file(path) {
        return true;
    }
    if !may_have_bitmap(path) {
        return false;
    }
    from_wechat(source)
        || path.to_string_lossy().split(['\\', '/']).any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "xwechat_files" | "wechat files" | "wechat" | "weixin"
            )
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    Standard,
    Gif,
    System,
}

fn encoding(bytes: &[u8]) -> Option<Encoding> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return match bytes.get(8..12)? {
            b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif" | b"avis" => {
                Some(Encoding::System)
            }
            _ => None,
        };
    }
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp => Some(Encoding::Standard),
        ImageFormat::Gif => Some(Encoding::Gif),
        ImageFormat::WebP | ImageFormat::Tiff => Some(Encoding::System),
        _ => None,
    }
}

pub(crate) fn is_image_data(bytes: &[u8]) -> bool {
    encoding(bytes).is_some()
}

pub(crate) fn decode_still(bytes: &[u8]) -> Option<RgbaImage> {
    match encoding(bytes)? {
        Encoding::Standard => {
            dimensions(bytes)?;
            imaging::decode_upright(bytes).ok().map(|(img, _)| img)
        }
        Encoding::System | Encoding::Gif => platform::decode_file_preview(bytes),
    }
}

pub struct Preview {
    pub rel: String,
    pub len: Option<i64>,
    pub width: i64,
    pub height: i64,
}

fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") {
        let header = bytes.get(6..10)?;
        (
            u32::from(u16::from_le_bytes([header[0], header[1]])),
            u32::from(u16::from_le_bytes([header[2], header[3]])),
        )
    } else {
        image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()?
    };
    (w > 0 && h > 0 && super::image_size_ok(u64::from(w), u64::from(h))).then_some((w, h))
}

fn read_local(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    // 先只看文件头，非图片、失效占位符或不支持的私有格式都不继续读。
    let mut input = file.take(limit + 1);
    let mut bytes = Vec::new();
    input.by_ref().take(32).read_to_end(&mut bytes).ok()?;
    if !is_image_data(&bytes) {
        return None;
    }
    // 即使其他程序还没写完，实际读入量也不能超过设置。
    input.read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

pub fn make(
    app: &AppHandle,
    path: &Path,
    source: Option<&str>,
    max_mb: u32,
    bitmap: Option<&RgbaImage>,
) -> Option<Preview> {
    let candidate = can_read_file(path, source);
    if !candidate && bitmap.is_none() {
        return None;
    }
    let st = state(app);
    let limit = u64::from(max_mb) * 1024 * 1024;
    let gif = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gif"));
    // 有位图时不用再把文件整个读一遍，临时图片即使已被清理也能显示。
    let local = candidate && platform::local_preview_path(path);
    let len = local
        .then(|| path.metadata().ok())
        .flatten()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    if len.is_some_and(|n| n > limit) {
        return None;
    }
    let bytes = if len.is_some() && (gif || bitmap.is_none()) {
        read_local(path, limit)
    } else {
        None
    };
    if let Some(bytes) = bytes.as_deref().filter(|b| encoding(b) == Some(Encoding::Gif)) {
        let (w, h) = dimensions(bytes)?;
        let rel = st.paths.new_rel_file("clipboard", "gif").ok()?;
        std::fs::write(st.paths.abs(&rel), bytes).ok()?;
        return Some(Preview {
            rel,
            len: Some(bytes.len() as i64),
            width: i64::from(w),
            height: i64::from(h),
        });
    }
    let decoded;
    let img = if let Some(img) = bitmap {
        img
    } else {
        decoded = decode_still(bytes.as_deref()?)?;
        &decoded
    };
    let rel = st.paths.new_rel_file("clipboard", "thumb.jpg").ok()?;
    imaging::write_card_thumbnail(img, &st.paths.abs(&rel)).ok()?;
    Some(Preview {
        rel,
        len: len.map(|n| n as i64),
        width: i64::from(img.width()),
        height: i64::from(img.height()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_extensions_are_case_insensitive_and_only_match_the_file() {
        for name in ["x.PNG", "weixin.JpEg", "x.gif", "X.BMP", "x.webp"] {
            assert!(is_picture_file(Path::new(name)));
        }
        for name in ["a.jpg.txt", "b.png/link", "foo.lnk", "x.svg", "photo"] {
            assert!(!is_picture_file(Path::new(name)));
        }
    }

    #[test]
    fn unnamed_files_need_a_chat_source_or_known_cache_before_opening() {
        for name in ["no_extension", "a.TMP", "x.dat", "image.cache"] {
            let path = Path::new(name);
            assert!(may_have_bitmap(path)); // 有随附位图时不需要读文件。
            assert!(!can_read_file(path, None));
            assert!(!can_read_file(path, Some("Editor")));
            assert!(can_read_file(path, Some("微信")));
            assert!(can_read_file(path, Some("Weixin.exe")));
        }
        assert!(can_read_file(Path::new(r"D:\xwechat_files\wxid_test\temp\abcd"), None));
        assert!(!can_read_file(Path::new("a.jpg.lnk"), Some("WeChat")));
        assert!(!can_read_file(Path::new("document.pdf"), Some("微信")));
    }

    #[test]
    fn temporary_file_decodes_from_header_and_rejects_opaque_bytes() {
        let path = std::env::temp_dir().join(format!("dato-test-{}.dat", uuid::Uuid::new_v4()));
        let png = imaging::encode_png(&RgbaImage::new(21, 17)).unwrap();
        std::fs::write(&path, &png).unwrap();
        let valid = read_local(&path, 1024 * 1024);
        std::fs::write(&path, [42; 1024]).unwrap();
        let invalid = read_local(&path, 1024 * 1024);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(decode_still(&valid.unwrap()).unwrap().dimensions(), (21, 17));
        assert_eq!(invalid, None);
        assert_eq!(encoding(b"RIFF\x20\0\0\0WEBPVP8 "), Some(Encoding::System));
        assert_eq!(encoding(b"\0\0\0\x18ftypheic"), Some(Encoding::System));
        assert_eq!(encoding(b"\0\0\0\x18ftypmp42"), None);
    }

    #[test]
    fn respects_file_limit_and_handles_expired_file() {
        let name = format!("dato-test-{}.jpg", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        let bytes = imaging::encode_jpeg(&RgbaImage::new(11, 9), 90).unwrap();
        let len = bytes.len() as u64;
        std::fs::write(&path, &bytes).unwrap();
        let exact = read_local(&path, len);
        let too_large = read_local(&path, len - 1);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(exact, Some(bytes));
        assert_eq!(too_large, None);
        assert_eq!(read_local(&path, len), None);
    }

    #[test]
    fn validates_image_data_and_limits_before_decoding() {
        let image = RgbaImage::new(41, 29);
        assert_eq!(
            dimensions(&imaging::encode_png(&image).unwrap()),
            Some((41, 29))
        );
        assert_eq!(
            dimensions(&imaging::encode_jpeg(&image, 90).unwrap()),
            Some((41, 29))
        );
        assert_eq!(dimensions(b"NOT A JPG"), None);
        assert_eq!(dimensions(b"GIF89a"), None);
        assert_eq!(dimensions(b"GIF89a\xff\xff\xff\xff"), None);
        assert_eq!(dimensions(b"GIF89a\x00\x00\x01\x00"), None);
    }
}
