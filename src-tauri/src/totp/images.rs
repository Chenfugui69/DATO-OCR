//! 从图片文件里认两步验证的二维码：拖进两步验证页的、「选择图片…」挑的、粘贴的。
//! 手机上的谷歌验证器一次导出可能有好几张，认到的合成一份草稿，一次添加。
//!
//! - 图常常是拿别的设备对着手机翻拍的：上千万像素、二维码只占一角、歪着、带着屏幕的摩尔纹。
//!   一种大小认不出就换别的大小、切成几块再认（见 [`views`]）。
//! - 图里就是密钥：只在内存里过一遍，不落文件、不进任何记录。日志里只有张数；文件名只给页面看。
//! - 路径不经页面传：拖进来的由窗口事件在后端记下，挑的由后端弹对话框（和 `ocr::batch` 一个办法）。

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::{imageops, RgbaImage};
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use zeroize::Zeroizing;

use super::uri::{self, Parsed};
use super::{draft, view, OtpView};
use crate::clipboard::MAX_IMAGE_PIXELS;
use crate::{events, i18n, imaging, platform, wm};

/// 一次最多看多少张。谷歌一张里最多十个账号，三十张就是三百个
const MAX_IMAGES: usize = 30;
/// 单个文件的大小上限：手机照片最大也就二三十 MB
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 一张图最多认这么久：认不出的大图要换着大小试很多遍，不能一直转圈
const TIME_LIMIT: Duration = Duration::from_secs(8);
/// 拖进来、挑好之后多久没人来取就作废（不在两步验证页时拖进来的没人取）
const STASH_TTL: Duration = Duration::from_secs(30);

/// 看着像图片的扩展名：拖着的时候提示用、选文件框里筛选用。真打不打得开看内容。
/// HEIC（iPhone 照片）在 Windows 上打不开，也列着：不列的话用户在框里找不到自己的照片，又不知道为什么
const EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "heic", "heif", "webp", "bmp", "gif", "tif", "tiff", "avif",
];

// ───────────────────────── 给页面的结果 ─────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// 认到的，等用户点添加。一个都没认到时没有
    pub scan: Option<OtpView>,
    /// 没认出来的几张，和为什么
    pub failed: Vec<Failed>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Failed {
    /// 文件名。粘贴的图没有名字，是空的
    pub name: String,
    pub why: Why,
}

/// 为什么没认出来。怎么说由页面写（五种语言）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    NotImage,
    TooBig,
    /// 是图片，但打不开（坏了，或者这种格式不认）
    Unreadable,
    /// 这台电脑打不开 HEIC（Windows）
    Heic,
    NoCode,
    /// 有二维码，不是两步验证的
    OtherCode,
    /// 超过 [`MAX_IMAGES`]，后面的没看
    TooMany,
}

// ───────────────────────── 拖进来、挑、粘贴 ─────────────────────────

/// 刚拖进来 / 刚挑好、等页面来取的
static STASH: Mutex<Option<(Instant, Vec<PathBuf>)>> = Mutex::new(None);

fn stash(paths: Vec<PathBuf>) {
    *STASH.lock() = Some((Instant::now(), paths));
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DragState {
    /// enter | leave | drop
    pub kind: &'static str,
    /// 一共几个文件（拖的是文字之类，不是文件时是 0）
    pub files: usize,
    /// 其中看着像图片的几个
    pub images: usize,
}

/// 主窗口的拖放事件（`lib.rs` 的窗口事件里转过来，在主线程上：只看扩展名，不碰磁盘）
pub fn on_main_drag(app: &AppHandle, event: &tauri::DragDropEvent) {
    let state = |kind, paths: &[PathBuf]| DragState {
        kind,
        files: paths.len(),
        images: paths.iter().filter(|p| looks_like_image(p)).count(),
    };
    let state = match event {
        tauri::DragDropEvent::Enter { paths, .. } => state("enter", paths),
        tauri::DragDropEvent::Drop { paths, .. } => {
            let state = state("drop", paths);
            if state.images > 0 {
                stash(paths.clone());
            }
            state
        }
        tauri::DragDropEvent::Leave => state("leave", &[]),
        _ => return,
    };
    let _ = app.emit_to(wm::MAIN, events::TOTP_DRAG, &state);
}

fn looks_like_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// 弹选文件框，可以选好几张。取消了是 false
pub fn pick(app: &AppHandle) -> bool {
    use tauri_plugin_dialog::DialogExt;
    let picked = app
        .dialog()
        .file()
        .set_title(i18n::text("选带二维码的图片"))
        .add_filter(i18n::text("图片"), EXTS)
        .blocking_pick_files();
    let paths: Vec<PathBuf> = picked
        .into_iter()
        .flatten()
        .filter_map(|p| p.into_path().ok())
        .collect();
    let any = !paths.is_empty();
    if any {
        stash(paths);
    }
    any
}

/// 认刚拖进来 / 刚挑好的那几张。`token`：页面上还开着的那份草稿，认到的并进去
pub fn read_stashed(token: Option<&str>) -> Found {
    let paths = match STASH.lock().take() {
        Some((at, paths)) if at.elapsed() < STASH_TTL => paths,
        _ => Vec::new(),
    };
    read(paths.into_iter().map(Source::File).collect(), token)
}

/// 认剪贴板里的图片，或者复制着的图片文件。都没有是 None
pub fn paste(token: Option<&str>) -> Option<Found> {
    let sources: Vec<Source> = match platform::clipboard_read_picture()? {
        platform::Picture::Files(paths) => paths.into_iter().map(Source::File).collect(),
        platform::Picture::Image(image) => vec![Source::Image(image)],
    };
    Some(read(sources, token))
}

// ───────────────────────── 认 ─────────────────────────

enum Source {
    File(PathBuf),
    Image(RgbaImage),
}

/// 一张张打开、认，合成一份草稿。一次只有一张图在内存里。会花几秒，别在主线程上调
fn read(mut sources: Vec<Source>, token: Option<&str>) -> Found {
    let started = Instant::now();
    let count = sources.len();
    let mut failed = Vec::new();
    let mut codes: Vec<Parsed> = Vec::new();
    let more = count > MAX_IMAGES;
    sources.truncate(MAX_IMAGES);
    for source in sources {
        let (name, image) = match source {
            Source::File(path) => (
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                open(&path),
            ),
            Source::Image(image) => (String::new(), Ok(image)),
        };
        match image.and_then(find) {
            Ok(found) => codes.extend(found),
            Err(why) => failed.push(Failed { name, why }),
        }
    }
    if more {
        failed.push(Failed {
            name: String::new(),
            why: Why::TooMany,
        });
    }
    // 拖好几张时先后是乱的：照手机上的顺序排，加进来的次序才和手机上一样
    codes.sort_by_key(|p| p.batches.first().map_or(0, |b| b.index));
    let seen = codes.len();
    let scan = (seen > 0).then(|| {
        // 确认框还开着时又拖进来的：接着往那一份里加。那一份已经加好了、过期了就另起一份
        let mut all = token.and_then(draft::get).unwrap_or_default();
        for one in codes {
            all.merge(one);
        }
        let new = draft::put(all.clone());
        if let Some(old) = token.filter(|t| *t != new) {
            draft::forget(old);
        }
        view(new, &all)
    });
    tracing::info!(
        images = count,
        codes = seen,
        failed = failed.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "从图片里认两步验证的二维码"
    );
    Found { scan, failed }
}

fn open(path: &Path) -> Result<RgbaImage, Why> {
    let meta = std::fs::metadata(path).map_err(|_| Why::Unreadable)?;
    if !meta.is_file() {
        return Err(Why::NotImage);
    }
    if meta.len() > MAX_BYTES {
        return Err(if looks_like_image(path) { Why::TooBig } else { Why::NotImage });
    }
    decode(&std::fs::read(path).map_err(|_| Why::Unreadable)?)
}

/// 解码。自己的解码器不认的格式（HEIC、WebP……）交给系统。自己认得却解不开的就是坏了，不再问系统：
/// macOS 会把坏掉的图补成一片灰给回来，用户只看到「没有二维码」，不知道是文件坏了
fn decode(bytes: &[u8]) -> Result<RgbaImage, Why> {
    // 先看文件头里的宽高：几万乘几万的图文件可以很小，解开要好几 GB
    let size = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok());
    if size.is_some_and(|(w, h)| u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS) {
        return Err(Why::TooBig);
    }
    let kind = kind_of(bytes).ok_or(Why::NotImage)?;
    let image = match kind {
        Kind::Ours => imaging::decode_upright(bytes).ok().map(|(image, _)| image),
        Kind::Heic | Kind::Other => platform::decode_image(bytes),
    };
    let mut image = image.ok_or(match kind {
        Kind::Heic if !cfg!(target_os = "macos") => Why::Heic,
        _ => Why::Unreadable,
    })?;
    // 透明底的二维码：透明的地方按颜色看是黑的，和码混在一起
    imaging::flatten_white(&mut image);
    Ok(image)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `image` 库开了解码的几种（见 Cargo.toml）
    Ours,
    Heic,
    /// 别的图片：WebP、TIFF、GIF、AVIF
    Other,
}

/// 看开头几个字节是不是图片（扩展名会骗人）
fn kind_of(bytes: &[u8]) -> Option<Kind> {
    if bytes.get(4..8) == Some(b"ftyp") {
        // 和视频是同一种壳，看里面写的是哪一种
        return match bytes.get(8..12)? {
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => Some(Kind::Heic),
            b"avif" | b"avis" => Some(Kind::Other),
            _ => None,
        };
    }
    use image::ImageFormat::{Bmp, Jpeg, Png};
    image::guess_format(bytes)
        .ok()
        .map(|format| if matches!(format, Png | Jpeg | Bmp) { Kind::Ours } else { Kind::Other })
}

/// 一张图里两步验证的二维码，换着大小试，认到就停
fn find(image: RgbaImage) -> Result<Vec<Parsed>, Why> {
    let started = Instant::now();
    let mut other = false;
    for part in views(image.width(), image.height()) {
        if started.elapsed() > TIME_LIMIT {
            break;
        }
        let codes = match part.cut(&image) {
            Some(cut) => platform::scan_codes(&cut),
            None => platform::scan_codes(&image),
        };
        let codes = codes.unwrap_or_else(|err| {
            tracing::warn!("认图里的二维码失败：{err}");
            Vec::new()
        });
        let mut found = Vec::new();
        for code in codes {
            let text = Zeroizing::new(code.text);
            match uri::parse(&text) {
                Some(parsed) => found.push(parsed),
                // 条码不算：花纹、文字偶尔会被误认成条码
                None => other |= code.kind == "QR",
            }
        }
        if !found.is_empty() {
            return Ok(found);
        }
    }
    Err(if other { Why::OtherCode } else { Why::NoCode })
}

/// 看图的哪一块、看成多大
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct View {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    /// 长边变成多少像素
    side: u32,
}

/// 按什么次序看一张图：
/// 1. 缩到 2000：大多数照片一次就认出来，摩尔纹、噪点也给平均掉了
/// 2. 原来的大小：码占得小、格子又密的（一张里有十个账号），缩了就糊
/// 3. 切成几块：太大的图交给系统会先缩小，占一角的码还是糊的
/// 4. 缩到 1000：摩尔纹重的，再抹掉一些
///
/// 小图反过来：先看原来的，再放大一倍（码太小，一个格子不到两个像素）
fn views(w: u32, h: u32) -> Vec<View> {
    const NORMAL: u32 = 2000;
    const SMALL: u32 = 1000;
    let long = w.max(h);
    let whole = |side| View {
        x: 0,
        y: 0,
        width: w,
        height: h,
        side,
    };
    if long <= NORMAL {
        let mut out = vec![whole(long)];
        out.extend((long > SMALL * 3 / 2).then(|| whole(SMALL)));
        out.extend((long <= SMALL).then(|| whole(long * 2)));
        return out;
    }
    let mut out = vec![whole(NORMAL), whole(long)];
    // 一块至少 1600，再大的图块也跟着大：最多切成五乘五，块和块叠一半，码压在接缝上时总有一块里是完整的
    let side = (long / 3).max(1600);
    let starts = |total: u32| {
        let last = total.saturating_sub(side);
        let steps = last.div_ceil(side / 2);
        (0..=steps).map(move |i| (i * (side / 2)).min(last))
    };
    for y in starts(h) {
        for x in starts(w) {
            let (width, height) = (side.min(w), side.min(h));
            out.push(View {
                x,
                y,
                width,
                height,
                side: width.max(height),
            });
        }
    }
    out.push(whole(SMALL));
    out
}

impl View {
    /// 切出来、缩放好。就是原图的返回 None，不白拷一份
    fn cut(&self, image: &RgbaImage) -> Option<RgbaImage> {
        let long = self.width.max(self.height);
        let part = (self.width, self.height) != image.dimensions();
        if self.side == long {
            return part.then(|| imageops::crop_imm(image, self.x, self.y, self.width, self.height).to_image());
        }
        let to = |n: u32| ((u64::from(n) * u64::from(self.side) / u64::from(long.max(1))) as u32).max(1);
        let (w, h) = (to(self.width), to(self.height));
        let from = imageops::crop_imm(image, self.x, self.y, self.width, self.height);
        Some(if self.side > long {
            imageops::resize(&*from, w, h, imageops::FilterType::Triangle)
        } else {
            imageops::thumbnail(&*from, w, h)
        })
    }
}

#[cfg(test)]
#[path = "images_tests.rs"]
mod tests;
