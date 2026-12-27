//! 划词时程序不肯说选中了什么字，就在本机看一眼屏幕上那几个字，**只为知道是哪种语言**。
//!
//! 只有开了"这些语言不弹"、又问不到选中的字时才用（见 `selection::on_selected`）。认出来的字判断完就丢：
//! 不存、不进日志、不联网，也不当原文拿去翻译（看屏幕认的难免有错字）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::selection::reading_order;
use crate::platform::{self, PhysicalRect, SysOcrLine, WindowHandle};
use crate::wm;

/// 最多等这么久，认不完就当没认出来（圆点照弹）。平常几十毫秒；开机后头一次用识字，系统要准备好几秒
const WAIT: Duration = Duration::from_millis(250);
/// 看多高的一条（逻辑像素）：一行字。再高会把上下两行的半截字带进来
const LINE: f64 = 24.0;
/// 一行高的没认出来，再看高一点的：大标题
const TALL: f64 = 72.0;
/// 识字引擎要字的四周留点空白，照这一条左上角的颜色补
const PAD: f64 = 8.0;

/// 这一条里认出来的字要哪些
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Take {
    /// 全要：条的两头就是选区的两头
    All,
    /// 离那个点最近的一行
    Line,
    /// 那个点下面的词
    Word,
}

/// 要看的一条（屏幕物理像素）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Strip {
    rect: PhysicalRect,
    /// 选区上的一个点，竖着在条的正中
    at: (i32, i32),
    take: Take,
}

/// 看一眼从 `start` 按到 `end` 选中的字。`below`：上一颗圆点还摆着的话，别把它也看进去。
/// 要等几十到两百多毫秒，别在划词事件线程上调。
pub fn read(start: (i32, i32), end: (i32, i32), clicks: u32, below: Option<WindowHandle>) -> Option<String> {
    let monitor = wm::monitor_at(end.0, end.1)?;
    let once = Once::take()?;
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    // 识字中途停不下来，放到另一条线程上，这边只等到点
    let _ = std::thread::Builder::new().name("selection-glimpse".into()).spawn(move || {
        let _once = once;
        let scale = monitor.scale_factor.max(0.5);
        let mut found = None;
        for strip in [LINE, TALL].into_iter().flat_map(|h| strips(start, end, clicks, scale, h)) {
            // 那边已经不等了
            if found.is_some() || started.elapsed() > WAIT {
                break;
            }
            found = look(&strip, monitor.bounds, scale, below);
        }
        let _ = tx.send(found);
    });
    rx.recv_timeout(WAIT).ok().flatten()
}

/// 同一时间只看一次：上一次还没认完（系统在准备识字模型）就别再排一个
struct Once;

static LOOKING: AtomicBool = AtomicBool::new(false);

impl Once {
    fn take() -> Option<Self> {
        // 不能写成 then_some：没抢到时那个多余的 Once 一丢掉，就把人家占着的位置放开了
        (!LOOKING.swap(true, Ordering::SeqCst)).then(|| Self)
    }
}

impl Drop for Once {
    fn drop(&mut self) {
        LOOKING.store(false, Ordering::SeqCst);
    }
}

/// 按手势算要看哪几条，看到有字就停。`scale`：屏幕缩放；`height`：多高（逻辑像素）
fn strips(start: (i32, i32), end: (i32, i32), clicks: u32, scale: f64, height: f64) -> Vec<Strip> {
    let px = |v: f64| (v * scale).round() as i32;
    let strip = |x0: i32, x1: i32, at: (i32, i32), take: Take| {
        let h = px(height).max(1);
        let rect = PhysicalRect::new(x0, at.1 - h / 2, (x1 - x0).max(1) as u32, h as u32);
        Strip { rect, at, take }
    };
    let (dx, dy) = ((start.0 - end.0).abs(), (start.1 - end.1).abs());
    if clicks >= 2 && dx.max(dy) < px(6.0) {
        // 双击选的是一个词，三击是一行或一段
        let (side, take) = if clicks == 2 { (160.0, Take::Word) } else { (300.0, Take::Line) };
        return vec![strip(end.0 - px(side), end.0 + px(side), end, take)];
    }
    let (head, tail) = reading_order(start, end, px(12.0));
    if dy <= px(12.0) {
        // 左右不多裁：多出半个字，就把旁边没选的也认进来了
        let right = tail.0.min(head.0 + px(600.0));
        return vec![strip(head.0, right, (head.0, start.1), Take::All)];
    }
    vec![
        strip(head.0, head.0 + px(400.0), head, Take::Line),
        strip(tail.0 - px(400.0), tail.0, tail, Take::Line),
    ]
}

fn look(strip: &Strip, screen: PhysicalRect, scale: f64, below: Option<WindowHandle>) -> Option<String> {
    let rect = strip.rect.intersect(&screen)?;
    let patch = platform::screen_patch(rect, below)?;
    let at = (f64::from(strip.at.0 - rect.x), f64::from(strip.at.1 - rect.y));
    recognize(&patch, at, strip.take, scale)
}

/// `at`：选区上的那个点在 `patch` 里的位置
fn recognize(patch: &RgbaImage, at: (f64, f64), take: Take, scale: f64) -> Option<String> {
    let pad = (PAD * scale).round() as u32;
    let (w, h) = patch.dimensions();
    let mut canvas = RgbaImage::from_pixel(w + pad * 2, h + pad * 2, *patch.get_pixel(0, 0));
    image::imageops::replace(&mut canvas, patch, i64::from(pad), i64::from(pad));
    // 普通屏上的小字放大一倍再认，准得多（Windows 上常见）
    let zoom = if scale < 1.5 { 2 } else { 1 };
    if zoom > 1 {
        let (w, h) = canvas.dimensions();
        canvas = image::imageops::resize(&canvas, w * zoom, h * zoom, image::imageops::FilterType::CatmullRom);
    }
    let lines = platform::system_ocr(&canvas)
        .map_err(|err| tracing::debug!("划词：看屏幕认字失败：{err}"))
        .ok()?;
    let place = |v: f64| (v + f64::from(pad)) * f64::from(zoom);
    pick(&lines, (place(at.0), place(at.1)), take)
}

/// 全角的字（占两个半角宽）
fn wide(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFF60)
}

/// 这一行信得过。引擎不认的文字（韩文、泰文）常被硬凑成几个汉字，把握都只有 0.3；
/// 认对的中文基本是 0.5 和 1，也有几个 0.3 的，但凑不出一长串
fn trusted(line: &SysOcrLine) -> bool {
    line.confidence >= 0.4 || line.text.chars().filter(|&c| wide(c)).count() >= 6
}

/// 从认出来的行里挑出选中的那些字
fn pick(lines: &[SysOcrLine], at: (f64, f64), take: Take) -> Option<String> {
    let gap = |l: &SysOcrLine| (l.x - at.0).max(at.0 - l.x - l.width).max(0.0);
    // 上下两行露进来的半截字不要：只要盖住那个点的高度的
    let mut row: Vec<&SysOcrLine> =
        lines.iter().filter(|l| l.y <= at.1 && at.1 <= l.y + l.height && trusted(l)).collect();
    row.sort_by(|a, b| a.x.total_cmp(&b.x));
    let text = match take {
        Take::All => row.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" "),
        Take::Line => row.into_iter().min_by(|a, b| gap(a).total_cmp(&gap(b)))?.text.clone(),
        Take::Word => {
            let line = row.into_iter().min_by(|a, b| gap(a).total_cmp(&gap(b)))?;
            // 双击在空白处，旁边的字不算
            if gap(line) > line.height {
                return None;
            }
            word_at(&line.text, (at.0 - line.x) / line.width.max(1.0))?
        }
    };
    (!text.trim().is_empty()).then_some(text)
}

/// 一行字里横着占到 `ratio`（0 到 1）那个位置上的词。认字的结果只有整行的框：按全角 2、半角 1 估是第几个字，
/// 再往两边扩到同一类的字为止（中文连着的一串、一个英文词）
fn word_at(line: &str, ratio: f64) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let size = |c: char| if wide(c) { 2.0 } else { 1.0 };
    let total: f64 = chars.iter().map(|&c| size(c)).sum();
    let mut left = ratio.clamp(0.0, 0.999) * total;
    let hit = chars.iter().position(|&c| {
        left -= size(c);
        left < 0.0
    })?;
    // 落在空格、标点上：就近找一个字
    let hit = (0..chars.len())
        .filter(|&k| chars[k].is_alphanumeric())
        .min_by_key(|&k| k.abs_diff(hit))?;
    let same = |k: &usize| chars[*k].is_alphanumeric() && wide(chars[*k]) == wide(chars[hit]);
    let from = (0..=hit).rev().take_while(same).last()?;
    let to = (hit..chars.len()).take_while(same).last()?;
    Some(chars[from..=to].iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: f64, y: f64, width: f64) -> SysOcrLine {
        SysOcrLine { text: text.into(), x, y, width, height: 28.0, confidence: 1.0, words: Vec::new() }
    }

    #[test]
    fn double_click_takes_the_word_under_the_pointer() {
        // 全角 2、半角 1：一共 17 份，每份 16 像素
        let one = [line("点击 Settings 打开", 0.0, 10.0, 272.0)];
        for (x, word) in [
            (10.0, "点击"),
            (60.0, "点击"),
            (90.0, "Settings"),
            (180.0, "Settings"),
            (240.0, "打开"),
            (265.0, "打开"),
        ] {
            assert_eq!(pick(&one, (x, 24.0), Take::Word).as_deref(), Some(word), "点在 {x}");
        }
        // 离字太远的空白处
        assert_eq!(pick(&one, (400.0, 24.0), Take::Word), None);
    }

    #[test]
    fn only_one_look_at_a_time() {
        let first = Once::take();
        assert!(first.is_some());
        assert!(Once::take().is_none());
        assert!(Once::take().is_none());
        drop(first);
        assert!(Once::take().is_some());
    }

    #[test]
    fn half_lines_above_and_below_are_dropped() {
        let lines = [
            line("上一行 some text", 0.0, -20.0, 200.0),
            line("right", 220.0, 10.0, 80.0),
            line("退款", 0.0, 10.0, 60.0),
            line("下一行", 0.0, 44.0, 90.0),
        ];
        // 同一行的按左右顺序接起来
        assert_eq!(pick(&lines, (30.0, 24.0), Take::All).as_deref(), Some("退款 right"));
        assert_eq!(pick(&lines, (30.0, 24.0), Take::Line).as_deref(), Some("退款"));
        assert_eq!(pick(&lines, (210.0, 24.0), Take::Line).as_deref(), Some("right"));
        assert_eq!(pick(&[], (30.0, 24.0), Take::All), None);
    }

    #[test]
    fn unsure_short_lines_are_not_trusted() {
        let guess = |text: &str| SysOcrLine { confidence: 0.3, ..line(text, 0.0, 10.0, 90.0) };
        // 韩文「고객 이름과 전화번호」会认成这样
        assert_eq!(pick(&[guess("1号 不剑出豆")], (30.0, 24.0), Take::All), None);
        assert_eq!(pick(&[guess("適合敏感肌使用")], (30.0, 24.0), Take::All).as_deref(), Some("適合敏感肌使用"));
    }

    /// 真的认一遍：`CHENOCR_GLIMPSE_DIR=目录 cargo test -- --ignored smoke_glimpse --nocapture`
    ///
    /// 目录里放页面截图和一份 rows.tsv，一行一次选字：文件名、屏幕缩放、按下的点 x,y、松开的点 x,y、
    /// 连击次数、是不是中文（1 / 0），用 Tab 隔开，坐标是图里的像素
    #[test]
    #[ignore]
    fn smoke_glimpse() {
        use crate::translate::detect::possible;
        let dir = std::path::PathBuf::from(std::env::var("CHENOCR_GLIMPSE_DIR").unwrap());
        let rows = std::fs::read_to_string(dir.join("rows.tsv")).unwrap();
        let (mut right, mut wrong, mut unread, mut ms) = (0, 0, 0, Vec::new());
        for row in rows.lines() {
            let f: Vec<&str> = row.split('\t').collect();
            let page = image::open(dir.join(f[0])).unwrap().to_rgba8();
            let scale: f64 = f[1].parse().unwrap();
            let point = |s: &str| s.split_once(',').map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap())).unwrap();
            let (start, end, clicks) = (point(f[2]), point(f[3]), f[4].parse().unwrap());
            let started = Instant::now();
            let screen = PhysicalRect::new(0, 0, page.width(), page.height());
            let read = [LINE, TALL].into_iter().flat_map(|h| strips(start, end, clicks, scale, h)).find_map(|s| {
                let r = s.rect.intersect(&screen)?;
                let patch = image::imageops::crop_imm(&page, r.x as u32, r.y as u32, r.width, r.height).to_image();
                recognize(&patch, (f64::from(s.at.0 - r.x), f64::from(s.at.1 - r.y)), s.take, scale)
            });
            ms.push(started.elapsed().as_millis());
            let Some(text) = read else {
                unread += 1;
                println!("没认出 {row}");
                continue;
            };
            let chinese = possible(&text).iter().any(|l| l.starts_with("zh"));
            if chinese == (f[5] == "1") {
                right += 1;
            } else {
                wrong += 1;
                println!("认错语言 {row} → {text}");
            }
        }
        ms.sort_unstable();
        // 头一张要等系统准备模型，不算在里面看
        println!(
            "对 {right}，错 {wrong}，没认出 {unread}；中位 {}ms，九成 {}ms，第二长 {}ms，最长 {}ms",
            ms[ms.len() / 2],
            ms[ms.len() * 9 / 10],
            ms[ms.len().saturating_sub(2)],
            ms[ms.len() - 1]
        );
    }

    #[test]
    fn strips_follow_the_gesture() {
        // 拖选一行（从右往左也一样）：正好是按下到松开那一段，高 24 点
        for (a, b) in [((100, 500), (300, 504)), ((300, 500), (100, 504))] {
            let [s] = strips(a, b, 1, 2.0, LINE)[..] else { panic!("该是一条") };
            assert_eq!((s.rect, s.take), (PhysicalRect::new(100, 476, 200, 48), Take::All));
        }
        // 太长的只看前 600 点
        assert_eq!(strips((0, 0), (5000, 0), 1, 1.0, LINE)[0].rect.width, 600);
        // 双击一个词、三击一行
        let [s] = strips((400, 200), (401, 200), 2, 1.0, LINE)[..] else { panic!("该是一条") };
        assert_eq!((s.rect, s.take), (PhysicalRect::new(241, 188, 320, 24), Take::Word));
        assert_eq!(strips((400, 200), (400, 200), 3, 1.0, LINE)[0].take, Take::Line);
        // 双击以后接着拖：按拖选算
        assert_eq!(strips((400, 200), (500, 200), 2, 1.0, LINE)[0].take, Take::All);
        // 选了几行（从下往上选）：先看选区开头那一行，再看结尾那一行
        let [head, tail] = strips((700, 400), (100, 200), 1, 1.0, LINE)[..] else { panic!("该是两条") };
        assert_eq!((head.at, head.rect), ((100, 200), PhysicalRect::new(100, 188, 400, 24)));
        assert_eq!((tail.at, tail.rect), ((700, 400), PhysicalRect::new(300, 388, 400, 24)));
    }
}
