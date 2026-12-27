//! 文件记录仍用原路径复制、粘贴。普通图片只缓存一张预览，GIF 保留动画。

use std::io::Read;
use std::path::Path;
use std::time::Duration;

use image::{ImageFormat, RgbaImage};

use crate::imaging::{self, CARD_THUMB_LONG, CARD_THUMB_SHORT};
use crate::paths::AppPaths;
use crate::platform::{self, AppInfo, ReadFor};
use crate::storage::clipboard::ClipItem;

/// 看大图时的短边、长边上限（物理像素）。大预览窗口在 Retina 屏上大约 1700×1300 个像素
const LARGE_SHORT: u32 = 1600;
const LARGE_LONG: u32 = 8000;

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
    let app = app.strip_suffix(".exe").or_else(|| app.strip_suffix(".app")).unwrap_or(&app);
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

#[derive(Debug)]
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

/// 读一个本机的图片文件。Ok(None)：读到了，但太大或者不是认得的图；Err：没读到（不在了、不让读、还在云端）
fn read_picture(path: &Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    platform::without_download(|| {
        let file = std::fs::File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > limit {
            return Ok(None);
        }
        // 先只看文件头，非图片、失效占位符或不支持的私有格式都不继续读。
        let mut input = file.take(limit + 1);
        let mut bytes = Vec::new();
        input.by_ref().take(32).read_to_end(&mut bytes)?;
        if !is_image_data(&bytes) {
            return Ok(None);
        }
        // 即使其他程序还没写完，实际读入量也不能超过设置。
        input.read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 <= limit).then_some(bytes))
    })
}

/// 这个图片文件写完了没有。看不出来的（HEIC、TIFF）当写完了
pub(crate) fn is_whole(bytes: &[u8]) -> bool {
    let four = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    // 文件头里写着整个文件有多大
    let says = |at: usize| four(at).map_or(0, |n| u32::from_le_bytes(n) as usize);
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => {
            // 一块接一块（长度、名字、内容、校验），最后一块叫 IEND
            let mut at = 8;
            while let (Some(len), Some(name)) = (four(at), four(at + 4)) {
                at += u32::from_be_bytes(len) as usize + 12;
                if &name == b"IEND" {
                    return at <= bytes.len();
                }
            }
            false
        }
        [0xFF, 0xD8, ..] => {
            // 跳过前面一段段的说明（里面的小图也有自己的结尾），从像素开始找结尾 FFD9。后面还跟着别的也行（实况照片）
            let mut at = 2;
            while let Some([0xFF, mark, a, b]) = four(at) {
                match mark {
                    0xDA => return bytes[at..].windows(2).rev().any(|w| w == [0xFF, 0xD9]),
                    0xFF => at += 1,
                    _ => at += 2 + usize::from(u16::from_be_bytes([a, b])),
                }
            }
            false
        }
        [b'G', b'I', b'F', ..] => bytes.iter().rev().find(|b| **b != 0) == Some(&0x3B),
        [b'B', b'M', ..] => says(2) <= bytes.len(),
        [b'R', b'I', b'F', b'F', ..] => says(4) + 8 <= bytes.len(),
        _ => true,
    }
}

/// 等刚复制的图片文件写完：有的程序先放文件地址、再慢慢写图，也有往同一个路径上写下一张的。
/// 返回 None：可以去读了（写完了；或者一秒钟没再变，那它就是这么个残缺的文件）。
/// 读不到、等了好几秒还在变的，返回该怎么算
pub(crate) fn wait_written(path: &Path) -> Option<Made> {
    const STEP: Duration = Duration::from_millis(250);
    const LIMIT: u64 = 64 * 1024 * 1024;
    let (mut len, mut still) = (0, 0);
    for _ in 0..20 {
        let now = match read_picture(path, LIMIT) {
            Ok(Some(bytes)) if !is_whole(&bytes) => bytes.len(),
            Ok(_) => return None,
            Err(_) => return Some(Made::Unread),
        };
        still = if now == len { still + 1 } else { 0 };
        if still == 4 {
            return None;
        }
        len = now;
        std::thread::sleep(STEP);
    }
    Some(Made::Unfit(len as i64))
}

/// 缩小的图和原图的宽高。系统能直接出小图就不把整张解开，见 `platform::shrink_picture`。
/// 系统对写到一半的文件也给图（下半截是空的）：不完整的一律整张解，解不解得开由解码器说了算
fn shrink(bytes: &[u8], short: u32, long: u32) -> Option<(RgbaImage, (u32, u32))> {
    encoding(bytes)?;
    let small = is_whole(bytes).then(|| platform::shrink_picture(bytes, short, long));
    small.flatten().or_else(|| {
        let img = decode_still(bytes)?;
        Some((imaging::card_thumbnail(&img, short, long), img.dimensions()))
    })
}

/// 出一张预览的结果
#[derive(Debug)]
pub enum Made {
    Ready(Preview),
    /// 文件读到了（现在这么大），但出不了图：太大、内容不是图、解不开
    Unfit(i64),
    /// 没读到：不在了、不让读、在网络盘或云端
    Unread,
    /// 看名字就不是图片
    Skip,
}

/// 看名字和来源，值不值得打开它看是不是图
pub(crate) fn may_open(path: &Path, source: Option<&AppInfo>) -> bool {
    // 显示名跟着系统语言变（韩语系统里微信叫「위챗」），程序文件名不变，两个都看
    let program = source.and_then(|app| app.exe_path.as_deref()?.file_name()?.to_str());
    can_read_file(path, source.map(|app| app.name.as_str())) || can_read_file(path, program)
}

/// `why`：是用户刚复制的，还是翻历史时补的（见 [`ReadFor`]）。会读文件、解码，可能要等用户回答授权框，
/// 别在入库线程上调
pub fn make(
    paths: &AppPaths,
    path: &Path,
    source: Option<&AppInfo>,
    max_mb: u32,
    bitmap: Option<&RgbaImage>,
    why: ReadFor,
) -> Made {
    let candidate = may_open(path, source);
    if !candidate && bitmap.is_none() {
        return Made::Skip;
    }
    let limit = u64::from(max_mb) * 1024 * 1024;
    let gif = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gif"));
    // 有位图就不用再把文件整个读一遍，临时图片即使已被清理也能显示。这时文件只是锦上添花（记下大小、GIF 能动），
    // 要弹授权框才碰得到的话就不碰
    let why = if bitmap.is_some() && why == ReadFor::Copied { ReadFor::Viewing } else { why };
    let len = (candidate && platform::may_read_file(path, why))
        .then(|| path.metadata().ok())
        .flatten()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    if let Some(n) = len.filter(|n| *n > limit) {
        return Made::Unfit(n as i64);
    }
    let bytes = if len.is_some() && (gif || bitmap.is_none()) {
        match read_picture(path, limit) {
            Ok(bytes) => {
                platform::file_read_ok(path);
                bytes
            }
            Err(_) if bitmap.is_none() => return Made::Unread,
            Err(_) => None,
        }
    } else {
        None
    };
    // 按真读到的算：刚才看大小的时候可能还在写
    let len = bytes.as_ref().map(|b| b.len() as i64).or(len.map(|n| n as i64));
    let made = match (bytes.as_deref(), bitmap) {
        (Some(bytes), _) if encoding(bytes) == Some(Encoding::Gif) => copy_gif(paths, bytes),
        (_, Some(img)) => {
            let small = imaging::card_thumbnail(img, CARD_THUMB_SHORT, CARD_THUMB_LONG);
            write_thumbnail(paths, small, img.dimensions(), len)
        }
        (Some(bytes), None) => shrink(bytes, CARD_THUMB_SHORT, CARD_THUMB_LONG)
            .and_then(|(small, size)| write_thumbnail(paths, small, size, len)),
        (None, None) => None,
    };
    made.map_or_else(|| len.map_or(Made::Unread, Made::Unfit), Made::Ready)
}

/// GIF 整份留一份副本，卡片上能动
fn copy_gif(paths: &AppPaths, bytes: &[u8]) -> Option<Preview> {
    let (w, h) = dimensions(bytes)?;
    let rel = paths.new_rel_file("clipboard", "gif").ok()?;
    std::fs::write(paths.abs(&rel), bytes).ok()?;
    Some(Preview {
        rel,
        len: Some(bytes.len() as i64),
        width: i64::from(w),
        height: i64::from(h),
    })
}

fn write_thumbnail(paths: &AppPaths, img: RgbaImage, (w, h): (u32, u32), len: Option<i64>) -> Option<Preview> {
    let rel = paths.new_rel_file("clipboard", "thumb.jpg").ok()?;
    imaging::write_jpeg_flat(img, &paths.abs(&rel), 90).ok()?;
    Some(Preview {
        rel,
        len,
        width: i64::from(w),
        height: i64::from(h),
    })
}

/// 单个图片文件看大图：从原文件缩一张够清楚的，编码好给网页。卡片上那张短边只有 400，铺满大预览窗口是糊的。
/// 没有更清楚的（原文件不在了、已经换成别的图、不能读、本来就小、GIF 存的就是原样）返回 None
pub fn large(item: &ClipItem, max_mb: u32) -> Option<Vec<u8>> {
    let [one] = item.files.as_slice() else { return None };
    let thumb = item.thumb_path.as_deref()?;
    if item.kind != "files" || item.concealed || item.remote || thumb.ends_with(".gif") {
        return None;
    }
    let original = (u32::try_from(item.width?).ok()?, u32::try_from(item.height?).ok()?);
    let path = Path::new(one);
    if imaging::card_scale(original, CARD_THUMB_SHORT, CARD_THUMB_LONG) >= 1.0
        || !platform::may_read_file(path, ReadFor::Viewing)
    {
        return None;
    }
    let bytes = read_picture(path, u64::from(max_mb) * 1024 * 1024).ok()??;
    // 微信会反复用同一个临时路径：大小和出预览那时对不上，就是换了一张
    if item.size_bytes != Some(bytes.len() as i64) {
        return None;
    }
    let (img, size) = shrink(&bytes, LARGE_SHORT, LARGE_LONG)?;
    if size != original {
        return None;
    }
    if imaging::has_alpha(&img) {
        imaging::encode_png(&img).ok()
    } else {
        imaging::encode_jpeg(&img, 90).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_local(path: &Path, limit: u64) -> Option<Vec<u8>> {
        read_picture(path, limit).ok().flatten()
    }

    /// 自己的数据目录和放原文件的目录，用完删掉
    fn folders() -> (std::path::PathBuf, AppPaths) {
        let dir = std::env::temp_dir().join(format!("dato-preview-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let paths = AppPaths::for_test(dir.join("data"));
        (dir, paths)
    }

    fn item(path: &Path, p: &Preview) -> ClipItem {
        ClipItem {
            kind: "files".into(),
            files: vec![path.to_string_lossy().into_owned()],
            thumb_path: Some(p.rel.clone()),
            size_bytes: p.len,
            width: Some(p.width),
            height: Some(p.height),
            ..Default::default()
        }
    }

    #[test]
    fn preview_and_large_picture_come_from_the_file() {
        let (dir, paths) = folders();
        let file = dir.join("照片.jpg");
        let img = RgbaImage::from_fn(3000, 2000, |x, y| image::Rgba([(x / 12) as u8, (y / 8) as u8, 90, 255]));
        std::fs::write(&file, imaging::encode_jpeg(&img, 90).unwrap()).unwrap();
        let Made::Ready(p) = make(&paths, &file, None, 50, None, ReadFor::Copied) else { panic!("没有预览") };
        assert_eq!((p.width, p.height), (3000, 2000));
        assert_eq!(p.len, Some(file.metadata().unwrap().len() as i64));
        assert_eq!(image::image_dimensions(paths.abs(&p.rel)).unwrap(), (600, 400));

        let clip = item(&file, &p);
        let big = imaging::decode(&large(&clip, 50).unwrap()).unwrap();
        assert_eq!(big.dimensions(), (2400, 1600));
        // 原来就小的、隐藏的、GIF、太大的不给
        assert!(large(&ClipItem { width: Some(500), height: Some(400), ..clip.clone() }, 50).is_none());
        assert!(large(&ClipItem { concealed: true, ..clip.clone() }, 50).is_none());
        assert!(large(&ClipItem { thumb_path: Some("clipboard/a.gif".into()), ..clip.clone() }, 50).is_none());
        assert!(large(&clip, 0).is_none());
        // 同一个路径换成了另一张图：不能拿它冒充
        std::fs::write(&file, imaging::encode_jpeg(&RgbaImage::new(3000, 2000), 90).unwrap()).unwrap();
        assert!(large(&clip, 50).is_none());
        std::fs::remove_file(&file).unwrap();
        assert!(large(&clip, 50).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 「读到了但出不了图」和「没读到」要分得开：前一种说明文件换了，后一种不能动原来的预览
    #[test]
    fn tells_unfit_files_from_unread_ones() {
        let (dir, paths) = folders();
        let file = dir.join("a.png");
        let go = |bitmap: Option<&RgbaImage>, mb| make(&paths, &file, None, mb, bitmap, ReadFor::Copied);
        assert!(matches!(go(None, 1), Made::Unread));
        std::fs::write(&file, [42; 100]).unwrap();
        assert!(matches!(go(None, 1), Made::Unfit(100)));
        assert!(matches!(go(None, 0), Made::Unfit(100)));
        // 文件头对、后面是坏的
        std::fs::write(&file, &imaging::encode_png(&RgbaImage::new(9, 9)).unwrap()[..40]).unwrap();
        assert!(matches!(go(None, 1), Made::Unfit(40)));
        // 带着位图：文件不在了也有预览
        let bitmap = RgbaImage::new(900, 600);
        std::fs::remove_file(&file).unwrap();
        let Made::Ready(p) = go(Some(&bitmap), 1) else { panic!("没有预览") };
        assert_eq!((p.len, p.width, p.height), (None, 900, 600));
        assert!(matches!(make(&paths, &dir.join("a.pdf"), None, 1, None, ReadFor::Copied), Made::Skip));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 写到一半的 PNG：系统的解码器照样给图（下半截是空的），不能当成预览存下来
    #[test]
    fn half_written_png_is_not_a_preview() {
        let (dir, paths) = folders();
        let file = dir.join("a.png");
        let png = imaging::encode_png(&RgbaImage::from_fn(900, 600, |x, y| image::Rgba([x as u8, y as u8, (x * y) as u8, 255]))).unwrap();
        for percent in [20, 50, 90, 99] {
            std::fs::write(&file, &png[..png.len() * percent / 100]).unwrap();
            assert!(matches!(make(&paths, &file, None, 50, None, ReadFor::Copied), Made::Unfit(_)), "{percent}%");
        }
        std::fs::write(&file, &png).unwrap();
        assert!(matches!(make(&paths, &file, None, 50, None, ReadFor::Copied), Made::Ready(_)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn knows_whether_a_picture_is_finished() {
        let img = RgbaImage::from_fn(60, 40, |x, y| image::Rgba([x as u8 * 4, y as u8 * 6, 90, 255]));
        let jpeg = imaging::encode_jpeg(&img, 90).unwrap();
        // 手机照片：前面的说明里夹着一张完整的小图，后面还可能跟着一段视频
        let small = imaging::encode_jpeg(&RgbaImage::new(8, 8), 80).unwrap();
        let note = [&[0xFF, 0xE1][..], &(small.len() as u16 + 2).to_be_bytes(), &small].concat();
        let photo = [&jpeg[..2], &note, &jpeg[2..]].concat();
        let bmp = {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().write_to(&mut out, ImageFormat::Bmp).unwrap();
            out.into_inner()
        };
        let webp = [b"RIFF\x0c\0\0\0WEBPVP8 ".as_slice(), &[0; 4]].concat();
        for whole in [&imaging::encode_png(&img).unwrap(), &jpeg, &photo, &bmp, &webp, &b"GIF89a....\x3B\0".to_vec()] {
            assert!(is_whole(whole), "{:?}", &whole[..4]);
            assert!(is_whole(&[whole, &b"\0\0"[..]].concat()));
            for cut in [3, whole.len() / 2, whole.len() / 5] {
                assert!(!is_whole(&whole[..whole.len() - cut]), "{:?} 少了 {cut}", &whole[..4]);
            }
        }
        assert!(is_whole(b"\0\0\0\x18ftypheic"));
    }

    /// 先放地址、再慢慢写完的：等它写完。一直只有半截的不会没完没了地等
    #[test]
    fn waits_for_a_picture_still_being_written() {
        let (dir, _) = folders();
        let (file, stuck) = (dir.join("a.png"), dir.join("b.png"));
        let png = imaging::encode_png(&RgbaImage::new(90, 60)).unwrap();
        std::fs::write(&file, &png[..50]).unwrap();
        std::fs::write(&stuck, &png[..50]).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                for part in [60, 70, png.len()] {
                    std::thread::sleep(Duration::from_millis(300));
                    std::fs::write(&file, &png[..part]).unwrap();
                }
            });
            assert!(wait_written(&file).is_none());
            assert_eq!(std::fs::read(&file).unwrap(), png);
        });
        assert!(wait_written(&stuck).is_none());
        assert!(matches!(wait_written(&dir.join("none.png")), Some(Made::Unread)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wechat_is_known_by_its_program_in_any_language() {
        let (dir, paths) = folders();
        let file = dir.join("1a2b.dat");
        std::fs::write(&file, imaging::encode_png(&RgbaImage::new(9, 9)).unwrap()).unwrap();
        let from = |name: &str, exe: &str| {
            let app = AppInfo { name: name.into(), exe_path: Some(exe.into()) };
            matches!(make(&paths, &file, Some(&app), 1, None, ReadFor::Copied), Made::Ready(_))
        };
        assert!(from("위챗", "/Applications/WeChat.app"));
        assert!(from("微信", "/Applications/微信.app"));
        assert!(!from("Editor", "/Applications/Editor.app"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// 量一张真的大图要多少时间和内存：BIG=路径 cargo test --lib big_picture_cost -- --ignored --nocapture。
    /// 峰值内存是整个进程的，一次只量一种（WAY=whole 是整张解开再缩的老办法）
    #[test]
    #[ignore = "要自己给一张大图"]
    fn big_picture_cost() {
        let bytes = std::fs::read(std::env::var("BIG").unwrap()).unwrap();
        let from = std::time::Instant::now();
        let whole = std::env::var("WAY").is_ok_and(|w| w == "whole");
        let (img, size) = if whole {
            let img = decode_still(&bytes).unwrap();
            (imaging::card_thumbnail(&img, 400, 1600), img.dimensions())
        } else {
            shrink(&bytes, 400, 1600).unwrap()
        };
        println!("{size:?} → {:?} {} ms", img.dimensions(), from.elapsed().as_millis());
    }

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
