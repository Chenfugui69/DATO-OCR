//! 对话里的图：缩到多大、长图怎么切段、编成什么格式、在内存里留几张。
//!
//! 入库、存历史、发送共用这一套。以前四处各自按最长边缩到 2000 左右，长截图（1290×12000）发出去只剩
//! 215 像素宽，字全糊了，模型读不出内容。现在长图按**短边**缩，发送时切成几段，每段都看得清。
//!
//! 页面读图时也按同样的规则缩（`src/views/ai/images.ts`），界面上写的"会分几段"也是那边算的，改了这里要一起改。

use std::collections::VecDeque;
use std::sync::Arc;

use base64::Engine as _;
use image::RgbaImage;
use parking_lot::Mutex;
use tauri::AppHandle;

use super::ChatImage;
use crate::error::AppResult;
use crate::imaging;
use crate::state::state;

/// 长边 / 短边超过它算长图
const LONG_RATIO: f64 = 3.0;
/// 普通图缩到的长边
const SIDE: u32 = 2048;
/// 长图缩到的短边
const LONG_SHORT: u32 = 1400;
/// 长图每段最长多少。比这还短的长条不用切，整张发出去就看得清
const SEG_MAX: u32 = 2000;
/// 相邻两段重叠多少：正好切在一行字中间时，另一段里有完整的那一行
const OVERLAP: u32 = 80;
/// 一张长图最多切几段
const MAX_SEGS: u32 = 8;
/// 长图总长上限：8 段、每段 2000、重叠 80 正好盖得住
const LONG_MAX: u32 = MAX_SEGS * SEG_MAX - (MAX_SEGS - 1) * OVERLAP;
/// PNG 超过这么大就改编 JPEG：照片类内容的 PNG 一张能有十几兆，会超过服务的单张大小限制
const PNG_LIMIT: usize = 3_500_000;
const JPEG_QUALITY: u8 = 88;

fn is_long(w: u32, h: u32) -> bool {
    f64::from(w.max(h)) > f64::from(w.min(h).max(1)) * LONG_RATIO
}

/// 入库、存历史、发送前缩到多大（只缩不放）
pub fn fit(w: u32, h: u32) -> (u32, u32) {
    let (long, short) = (f64::from(w.max(h).max(1)), f64::from(w.min(h).max(1)));
    let s = if is_long(w, h) {
        (f64::from(LONG_SHORT) / short).min(f64::from(LONG_MAX) / long)
    } else {
        f64::from(SIDE) / long
    };
    if s >= 1.0 {
        return (w, h);
    }
    let scale = |v: u32| ((f64::from(v) * s).round() as u32).max(1);
    (scale(w), scale(h))
}

/// 图里的一段（像素）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// 发送时切成哪几段（给的是 `fit` 之后的大小）。普通图就是整张一段；长图从头到尾均匀分布，
/// 最后一段贴着末尾，竖的从上到下、横的从左到右
pub fn segments(w: u32, h: u32) -> Vec<Segment> {
    let (long, short) = (w.max(h), w.min(h));
    if !is_long(w, h) || long <= SEG_MAX {
        return vec![Segment { x: 0, y: 0, w, h }];
    }
    let seg = SEG_MAX
        .min((f64::from(short) * 1.6) as u32)
        // 又细又长的：每段放长一点，不超过 MAX_SEGS 段
        .max((long + (MAX_SEGS - 1) * OVERLAP).div_ceil(MAX_SEGS));
    let n = (long - OVERLAP).div_ceil(seg - OVERLAP).max(2);
    (0..n)
        .map(|i| {
            // 先乘后除，用 u64：15440 × 8 装得下，免得改了上限以后溢出
            let at = (u64::from(long - seg) * u64::from(i) / u64::from(n - 1)) as u32;
            if h >= w {
                Segment { x: 0, y: at, w, h: seg }
            } else {
                Segment { x: at, y: 0, w: seg, h }
            }
        })
        .collect()
}

/// 编好的一张图
#[derive(Clone, Debug)]
pub struct Encoded {
    pub mime: &'static str,
    /// 每轮都要把历史里的图重新带上，共用同一份，不复制
    pub b64: Arc<str>,
}

/// 编成发给模型的格式：平时 PNG（字最清楚），太大了改 JPEG
pub fn encode(img: &RgbaImage) -> AppResult<Encoded> {
    let png = imaging::encode_png(img)?;
    let (mime, bytes) = if png.len() > PNG_LIMIT {
        ("image/jpeg", imaging::encode_jpeg(&on_white(img), JPEG_QUALITY)?)
    } else {
        ("image/png", png)
    };
    Ok(Encoded {
        mime,
        b64: base64::engine::general_purpose::STANDARD.encode(bytes).into(),
    })
}

/// JPEG 没有透明：透明处垫白，不垫的话会露出底下的黑
fn on_white(img: &RgbaImage) -> std::borrow::Cow<'_, RgbaImage> {
    if !imaging::has_alpha(img) {
        return std::borrow::Cow::Borrowed(img);
    }
    let mut out = img.clone();
    for p in out.pixels_mut() {
        let a = u16::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u16::from(*c) * a + 255 * (255 - a) + 127) / 255) as u8;
        }
        p[3] = 255;
    }
    std::borrow::Cow::Owned(out)
}

/// 缩到 `fit` 说的大小；本来就不大的原样返回
pub fn shrink(img: Arc<RgbaImage>) -> Arc<RgbaImage> {
    let (w, h) = img.dimensions();
    let to = fit(w, h);
    if to == (w, h) {
        return img;
    }
    Arc::new(image::imageops::resize(
        img.as_ref(),
        to.0,
        to.1,
        image::imageops::FilterType::Triangle,
    ))
}

/// 一张图发给模型的样子：缩好、该切的切开、编码。费时间，只在后台线程里调
pub fn encode_for_model(img: Arc<RgbaImage>) -> AppResult<Vec<Encoded>> {
    let img = shrink(img);
    let segs = segments(img.width(), img.height());
    if segs.len() == 1 {
        return Ok(vec![encode(&img)?]);
    }
    segs.iter()
        .map(|s| encode(&image::imageops::crop_imm(img.as_ref(), s.x, s.y, s.w, s.h).to_image()))
        .collect()
}

/// 一条消息里哪些图是长图切开的，写给模型看的说明（没有切开的图就是空串）。
/// `parts` 是每张图切成了几段、是不是横着切的，按发送的先后
pub fn note(parts: &[(usize, bool)]) -> String {
    let mut out = String::new();
    let mut at = 1;
    for &(n, sideways) in parts {
        let (from, to) = (at, at + n - 1);
        at += n;
        if n < 2 {
            continue;
        }
        out.push_str(&crate::i18n::text(if sideways {
            format!("第 {from}–{to} 张是同一张长图从左到右切开的，相邻两张有少量重叠，请当成一张图看。")
        } else {
            format!("第 {from}–{to} 张是同一张长图从上到下切开的，相邻两张有少量重叠，请当成一张图看。")
        }));
        out.push('\n');
    }
    out
}

// ───────────────────────── 内存里留着的 ─────────────────────────

/// 对话里的图在内存图库里的 id 都以它开头（截图带进来的、用户自己加的）
pub const PREFIX: &str = "ai-";
/// 最多同时留几张
const KEEP: usize = 16;
/// 一共最多留多少字节
const KEEP_BYTES: usize = 256 << 20;
/// 再大也至少留最新的这么多张：输入框里最多就放得下这么多，还没发出去的不能被挤掉
const KEEP_MIN: usize = 8;

/// 加进来的先后（最早的在前）和各占多少字节
static KEPT: Mutex<VecDeque<(String, usize)>> = Mutex::new(VecDeque::new());

/// 现在这些图里，最早的几张该放掉（页面没来得及说不要了的兜底：窗口被杀、页面出错时图会一直留在内存里）
fn overflow(sizes: &[usize]) -> usize {
    let mut left = sizes.len();
    let mut bytes: usize = sizes.iter().sum();
    let mut drop = 0;
    while left > KEEP || (left > KEEP_MIN && bytes > KEEP_BYTES) {
        bytes -= sizes[drop];
        drop += 1;
        left -= 1;
    }
    drop
}

/// 把一张图放进内存图库给对话用，超出的从最早的放起。会先缩小（4K 截图原样留着一张就是几十兆），
/// 费时间，只在后台线程里调。被挤出去的图答过一轮就存进了历史，还找得回来（见 `load_image`）
pub fn keep(app: &AppHandle, image: Arc<RgbaImage>) -> ChatImage {
    let image = shrink(image);
    let (w, h) = image.dimensions();
    let id = format!("{PREFIX}{}", uuid::Uuid::new_v4().simple());
    let st = state(app);
    let mut kept = KEPT.lock();
    kept.push_back((id.clone(), image.as_raw().len()));
    st.images.put(id.clone(), image);
    let sizes: Vec<usize> = kept.iter().map(|(_, bytes)| *bytes).collect();
    for (old, _) in kept.drain(..overflow(&sizes)) {
        st.images.remove(&old);
    }
    ChatImage::Store {
        id,
        w: Some(w),
        h: Some(h),
    }
}

/// 不要了的图（从输入框里删掉了、开了新对话）放掉。别处的图混进来也不会被误删：只认自己的前缀
pub fn release(app: &AppHandle, ids: &[String]) {
    let st = state(app);
    let mut kept = KEPT.lock();
    for id in ids.iter().filter(|id| id.starts_with(PREFIX)) {
        st.images.remove(id);
        kept.retain(|(k, _)| k != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_pictures_keep_their_width_readable() {
        assert_eq!(fit(1290, 12000), (1290, 12000));
        assert_eq!(fit(2880, 30000), (1400, 14583));
        assert_eq!(fit(800, 2600), (800, 2600));
        assert_eq!(fit(6000, 900), (6000, 900));
        // 普通图：只认长边，小图不放大
        assert_eq!(fit(5120, 2880), (2048, 1152));
        assert_eq!(fit(640, 400), (640, 400));
        // 长得离谱的：总长封顶，宽度跟着让
        assert_eq!(fit(1000, 60000), (257, 15440));
        // 极细的一条不会缩成 0
        assert_eq!(fit(1, 90000).0, 1);
    }

    /// 从头盖到尾、相邻两段至少重叠 OVERLAP、每段不超长、最多 8 段
    fn check(w: u32, h: u32, want: usize) {
        let (w, h) = fit(w, h);
        let segs = segments(w, h);
        assert_eq!(segs.len(), want, "{w}×{h}");
        assert!(segs.len() <= MAX_SEGS as usize);
        let tall = h >= w;
        let span = |s: &Segment| if tall { (s.y, s.y + s.h) } else { (s.x, s.x + s.w) };
        assert_eq!(span(&segs[0]).0, 0);
        assert_eq!(span(&segs[want - 1]).1, w.max(h), "{w}×{h} 最后一段要贴着末尾");
        for pair in segs.windows(2) {
            let (a, b) = (span(&pair[0]), span(&pair[1]));
            assert!(a.1 >= b.0 + OVERLAP, "{w}×{h}：{a:?} 和 {b:?} 之间漏了");
            assert!(b.0 > a.0);
        }
        for s in &segs {
            assert!(s.w.max(s.h) <= SIDE && s.w.min(s.h) == w.min(h));
        }
    }

    #[test]
    fn long_pictures_are_cut_without_gaps() {
        check(1290, 12000, 7);
        check(2880, 30000, 8);
        check(800, 2600, 3);
        check(6000, 900, 5);
        check(1000, 60000, 8);
        // 普通图、不长的长条：整张一段
        for (w, h) in [(5120, 2880), (640, 400), (300, 1200), (1200, 90)] {
            let (w, h) = fit(w, h);
            assert_eq!(segments(w, h), vec![Segment { x: 0, y: 0, w, h }]);
        }
    }

    /// 任意大小都不会除零、溢出、漏掉一截
    #[test]
    fn any_size_can_be_cut() {
        for w in [1, 7, 33, 79, 81, 120, 400, 999, 1400, 2001, 5000] {
            for h in [1, 50, 240, 1999, 2000, 2001, 2640, 6100, 9999, 30000, 200_000] {
                let (fw, fh) = fit(w, h);
                check(w, h, segments(fw, fh).len());
            }
        }
    }

    #[test]
    fn photos_become_jpeg_when_the_png_is_too_big() {
        // 每个像素都不一样，PNG 压不动
        let mut seed = 1_u32;
        let photo = RgbaImage::from_fn(1600, 1200, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_be_bytes();
            image::Rgba([a / 4 + 90, b / 4 + 90, c / 4 + 90, 255])
        });
        let e = encode(&photo).unwrap();
        assert_eq!(e.mime, "image/jpeg");
        assert!(e.b64.len() / 4 * 3 < PNG_LIMIT);
        assert_eq!(encode(&RgbaImage::from_pixel(800, 600, image::Rgba([9, 9, 9, 255]))).unwrap().mime, "image/png");

        let clear = RgbaImage::from_pixel(2, 1, image::Rgba([0, 0, 0, 0]));
        assert_eq!(on_white(&clear).get_pixel(0, 0).0, [255; 4]);
    }

    #[test]
    fn a_long_picture_reaches_the_model_in_pieces() {
        let img = Arc::new(RgbaImage::from_pixel(1290, 12000, image::Rgba([250, 250, 250, 255])));
        assert_eq!(encode_for_model(img).unwrap().len(), 7);
        // 说明里的编号跟着前面有几张图走
        assert_eq!(note(&[(1, false), (1, false)]), "");
        let text = note(&[(1, false), (7, false), (5, true)]);
        assert!(text.contains("第 2–8 张") && text.contains("从上到下"));
        assert!(text.contains("第 9–13 张") && text.contains("从左到右"));
    }

    #[test]
    fn old_pictures_make_room_but_the_newest_eight_stay() {
        let mb = 1 << 20;
        assert_eq!(overflow(&[mb; 16]), 0);
        assert_eq!(overflow(&[mb; 18]), 2);
        // 十张 40 兆：放到 256 兆以内之前先碰到"至少留 8 张"
        assert_eq!(overflow(&[40 * mb; 10]), 2);
        // 十二张 24 兆：放掉 2 张剩 240 兆
        assert_eq!(overflow(&[24 * mb; 12]), 2);
        assert_eq!(overflow(&[86 * mb; 8]), 0);
    }
}
