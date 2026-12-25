//! 划词面板多大、和它所在的窗口怎么互相换算。都是纯函数，不碰窗口。
//!
//! 窗口比面板大：四周各留 [`PAD`] 的透明边给页面画阴影，顶上还可能多留一截给「问 AI」往上长（预留）。
//! **设置里记的宽高、摆在哪、离屏幕边多远，说的都是面板**，换成窗口、换成收鼠标的那一块、换成毛玻璃的那一块
//! 都从这里走。页面那边的对应写在 `src/views/translate/panel.ts`，改一边要改两边。

use crate::platform::PhysicalRect;

/// 四周留给阴影的透明边（逻辑像素），和页面的 `PAD` 一样。
/// macOS 点在这圈上会落到底下的程序里，可以留宽一点；Windows 做不到，只留够画阴影
pub const PAD: f64 = if cfg!(target_os = "macos") { 40.0 } else { 28.0 };

/// 面板最小多大（和页面的 `MIN_W` / `MIN_H` 一样）
pub const MIN_SIZE: (f64, f64) = (320.0, 200.0);

/// 窗口里的一块：x, y, 宽, 高（物理像素，从窗口左上角量）
type Local = (i32, i32, i32, i32);

/// 摆好的一次：窗口在哪，面板在窗口里的哪一块
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub window: PhysicalRect,
    pub panel: Local,
    pad: i32,
}

impl Frame {
    /// 面板要摆在屏幕的 `panel` 上，顶上再留 `reserve`（逻辑像素）。透明边可以伸到屏幕外面，
    /// 不然面板贴不到屏幕边、离鼠标也会远一截
    pub fn around(panel: PhysicalRect, scale: f64, reserve: f64) -> Self {
        let s = scale.max(0.5);
        let pad = (PAD * s).round() as i32;
        let above = (reserve * s).round() as i32;
        let (w, h) = (panel.width as i32, panel.height as i32);
        Self {
            window: PhysicalRect::new(
                panel.x - pad,
                panel.y - pad - above,
                (w + 2 * pad) as u32,
                (h + 2 * pad + above) as u32,
            ),
            panel: (pad, pad + above, w, h),
            pad,
        }
    }

    /// 窗口里收鼠标、显示出来的那一块。`None` = 整个窗口。
    ///
    /// - macOS 只留面板本身：窗口本来就是透明的，画面不受影响，点在阴影上落到底下的程序里；
    /// - Windows 的窗口区域会真的把画面裁掉，要带上四周的阴影；没有预留就不用裁
    pub fn region(&self, click_through: bool) -> Option<Local> {
        let (x, y, w, h) = self.panel;
        if click_through {
            return Some(self.panel);
        }
        (y > self.pad).then_some((x - self.pad, y - self.pad, w + 2 * self.pad, h + 2 * self.pad))
    }

    /// 毛玻璃铺的那一块：就是面板
    pub fn backdrop(&self) -> (f32, f32, f32, f32) {
        let (x, y, w, h) = self.panel;
        (x as f32, y as f32, w as f32, h as f32)
    }

    /// 窗口里的那几块按另一种缩放写。macOS 收的是「窗口自己的像素」，再除以窗口的缩放变回点；窗口刚挪到缩放
    /// 不同的屏上时，系统报的可能还是上一块屏的缩放，照它报的（`own`）给，除出来才是对的点数
    pub fn local_at(self, scale: f64, own: f64) -> Self {
        let k = own.max(0.5) / scale.max(0.5);
        let px = |v: i32| (f64::from(v) * k).round() as i32;
        let (x, y, w, h) = self.panel;
        Self { window: self.window, panel: (px(x), px(y), px(w), px(h)), pad: px(self.pad) }
    }

    /// 窗口左上角在这里的话，面板的左上角在哪
    pub fn panel_origin(window: (i32, i32), scale: f64, reserve: f64) -> (i32, i32) {
        let zero = Self::around(PhysicalRect::new(0, 0, 1, 1), scale, reserve);
        (window.0 - zero.window.x, window.1 - zero.window.y)
    }
}

/// 弹出时顶上要留多少（逻辑像素）：`height` 是面板多高，`chat` 是对话最高多高（设置里的抽屉高度），
/// `room` 是面板上面到可用区域的顶还有多少地方。和页面的 `tallest` 一样：译文至少露出一半
pub fn reserve(height: f64, chat: f64, room: f64) -> f64 {
    let want = (height / 2.0).round().max(110.0) + chat - height;
    let reserve = want.min(room).floor();
    if reserve < 1.0 {
        0.0
    } else {
        reserve
    }
}

// ───────────────────────── 面板该多高 ─────────────────────────

/// 估高度要知道的
pub struct Look<'a> {
    pub text: &'a str,
    /// 面板多宽、译文多大的字（设置里的）
    pub width: f64,
    pub font: f64,
    /// 顶上有没有原文那一栏
    pub show_source: bool,
    /// 每个源一张卡片；`true` = 上次没翻出来，这次先只占标题一行。空的 = 只显示一个结果
    pub cards: &'a [bool],
    /// 用户定的最高多高（设置里填的、拖出来的），0 = 没定
    pub limit: f64,
}

/// 自动高度的上下限
const AUTO_HEIGHT: (f64, f64) = (240.0, 676.0);
/// 一个源最多按几行估：自动高度时 6 行（和页面的 `MAX_LINES` 一样），再长在里面滚；用户自己定了最高多高的，
/// 长文章就按长文章估，给足那么高
const AUTO_LINES: u32 = 6;
const MANY_LINES: u32 = 80;
/// 译文到「问 AI」那条之间留的缝，加上那条自己（40）和它离底边的 8
const BELOW: f64 = 60.0;

/// 按原文大概要占几行、有几个源，估一下面板该多高。
///
/// 数是照样式一项项加出来的（TranslatePopup 的 POPUP_CSS、float.css、ocr.css），改了那边的留白要跟着改；
/// 估多了下面空一截，估少了译文在里面滚，都不会错位
pub fn auto_height(look: &Look) -> f64 {
    let (max_lines, tallest) = if look.limit > 0.0 { (MANY_LINES, look.limit) } else { (AUTO_LINES, AUTO_HEIGHT.1) };
    let guess_lines = |font: f64| guess_lines(look.text, font, look.width - 48.0, max_lines);
    let line = |size: f64, ratio: f64| (size * ratio).round();
    let big = look.font + 2.0;
    let small = (look.font - 1.0).max(12.0);
    let mut h = 12.0 + 28.0 + 12.0;
    if look.show_source {
        // 原文最多两行
        let lines = lines(look.text, 1.0, 13.0, look.width - 72.0, 2);
        h += 8.0 + 14.0 + 18.0 * f64::from(lines);
    }
    if look.cards.is_empty() {
        h += 24.0 + line(big, 1.5) * f64::from(guess_lines(big)) + 12.0 + 28.0;
    }
    for (i, &one_line) in look.cards.iter().enumerate() {
        h += if i > 0 { 6.0 } else { 0.0 };
        h += match (one_line, i) {
            (true, _) => 40.0,
            (false, 0) => 48.0 + line(big, 1.5) * f64::from(guess_lines(big)),
            (false, _) => 42.0 + line(small, 1.55) * f64::from(guess_lines(look.font)),
        };
    }
    (h + BELOW).clamp(AUTO_HEIGHT.0.min(tallest), tallest).round()
}

/// 译文大概几行，和页面的 `guessLines`（waiting.tsx）一样算：汉字一格、西文半格，中译英长六成多，英译中短四成
fn guess_lines(text: &str, font: f64, width: f64, max: u32) -> u32 {
    let ratio = if mostly_cjk(text) { 1.65 } else { 0.6 };
    lines(text, ratio, font, width, max)
}

fn lines(text: &str, ratio: f64, font: f64, width: f64, max: u32) -> u32 {
    let per_line = width.max(120.0) / font;
    let mut n = 0;
    for part in text.trim().split('\n').filter(|p| !p.is_empty()) {
        let em: f64 = part.chars().map(|c| if is_wide(c) { 1.0 } else { 0.5 }).sum();
        n += ((em * ratio / per_line).ceil() as u32).max(1);
        if n >= max {
            return max;
        }
    }
    n.max(1)
}

fn is_wide(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}')
}

fn mostly_cjk(text: &str) -> bool {
    let (mut cjk, mut all) = (0u32, 0u32);
    for c in text.chars().take(400) {
        all += 1;
        cjk += u32::from(is_wide(c));
    }
    f64::from(cjk) > f64::from(all) / 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 透明边只往外撑，面板自己停在要它停的地方；几种缩放都一样
    #[test]
    fn the_panel_stays_where_it_was_asked() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for reserve in [0.0, 120.0, 333.3] {
                // 贴着屏幕左上角：窗口可以伸到屏幕外面
                let panel = PhysicalRect::new(0, 25, 760, 500);
                let f = Frame::around(panel, scale, reserve);
                let (x, y, w, h) = f.panel;
                assert_eq!((f.window.x + x, f.window.y + y), (panel.x, panel.y));
                assert_eq!((w as u32, h as u32), (panel.width, panel.height));
                // 右边、底边的透明边和左边一样宽
                assert_eq!(f.window.right() - panel.right(), x);
                assert_eq!(f.window.bottom() - panel.bottom(), x);
                assert!(f.window.x < 0 && f.window.y < 0);
                assert_eq!(Frame::panel_origin((f.window.x, f.window.y), scale, reserve), (panel.x, panel.y));
            }
        }
    }

    /// 这几个数页面那边也写着一份，改一边忘了另一边，面板就对不上窗口
    #[test]
    fn numbers_match_the_page() {
        let page = include_str!("../../../src/views/translate/panel.ts");
        assert!(page.contains("export const PAD = isMac ? 40 : 28;"));
        assert_eq!(PAD, if cfg!(target_os = "macos") { 40.0 } else { 28.0 });
        assert!(page.contains(&format!("export const MIN_W = {};", MIN_SIZE.0)));
        assert!(page.contains(&format!("export const MIN_H = {};", MIN_SIZE.1)));
        let css = include_str!("../../../src/views/translate/TranslatePopup.tsx");
        assert!(css.contains(&format!(".has-ask .tr-box__cards {{ padding-bottom: {BELOW}px; }}")));
    }

    #[test]
    fn mac_keeps_only_the_panel_clickable() {
        let f = Frame::around(PhysicalRect::new(100, 100, 400, 300), 2.0, 0.0);
        assert_eq!(f.region(true), Some(f.panel));
        let (x, y, w, h) = f.panel;
        assert_eq!(f.backdrop(), (x as f32, y as f32, w as f32, h as f32));
    }

    /// 从 2 倍屏挪到 1 倍屏：窗口还以为自己在 2 倍屏上，给它的像素要跟着乘 2，除回去的点数才对
    #[test]
    fn local_rects_follow_the_window_s_own_scale() {
        let f = Frame::around(PhysicalRect::new(100, 100, 380, 300), 1.0, 50.0);
        let g = f.local_at(1.0, 2.0);
        assert_eq!(g.window, f.window);
        let points = |v: i32| v / 2;
        let (x, y, w, h) = g.panel;
        assert_eq!((points(x), points(y), points(w), points(h)), f.panel);
        assert_eq!(f.local_at(1.0, 1.0), f);
    }

    /// Windows 裁的时候阴影要留着；没有预留就整个窗口都要
    #[test]
    fn windows_never_cuts_the_shadow() {
        let plain = Frame::around(PhysicalRect::new(100, 600, 400, 300), 1.5, 0.0);
        assert_eq!(plain.region(false), None);
        let f = Frame::around(PhysicalRect::new(100, 600, 400, 300), 1.5, 200.0);
        let (x, y, w, h) = f.region(false).unwrap();
        assert_eq!((x, y), (0, 300));
        assert_eq!(w as u32, f.window.width);
        assert_eq!((y + h) as u32, f.window.height);
    }

    #[test]
    fn reserve_leaves_half_the_translation() {
        // 面板 400 高、对话 380：顶上要多 180
        assert_eq!(reserve(400.0, 380.0, 1000.0), 180.0);
        // 上面只有 60 的地方
        assert_eq!(reserve(400.0, 380.0, 60.4), 60.0);
        // 贴着顶、或者面板本来就够高
        assert_eq!(reserve(400.0, 380.0, 0.0), 0.0);
        assert_eq!(reserve(900.0, 380.0, 500.0), 0.0);
        // 很矮的面板：译文至少露出 110
        assert_eq!(reserve(200.0, 380.0, 1000.0), 290.0);
    }

    const EN: &str = "The quick brown fox jumps over the lazy dog. Adjust the settings and this panel follows, at exactly the size you will see when translating.";

    /// 和页面 waiting.test.ts 里同样的几句，行数要一样
    #[test]
    fn lines_match_the_page() {
        let guess_lines = |text: &str, font, width| guess_lines(text, font, width, AUTO_LINES);
        assert_eq!(guess_lines(EN, 17.0, 332.0), 3);
        assert_eq!(guess_lines(EN, 14.0, 332.0), 2);
        assert_eq!(guess_lines("ok", 14.0, 332.0), 1);
        assert_eq!(guess_lines("one\ntwo\n\nthree", 14.0, 332.0), 3);
        assert_eq!(guess_lines(&EN.repeat(50), 14.0, 332.0), 6);
        assert_eq!(guess_lines(&"a\n".repeat(40), 14.0, 332.0), 6);
        assert_eq!(guess_lines("", 14.0, 332.0), 1);
    }

    fn height(text: &str, show_source: bool, cards: &[bool]) -> f64 {
        auto_height(&Look { text, width: 380.0, font: 15.0, show_source, cards, limit: 0.0 })
    }

    /// 用户定过高度的：短的照样矮下来；长文章给足，不会因为"每个源最多估 6 行"反而比他定的矮一半
    #[test]
    fn a_height_the_user_set_is_the_ceiling() {
        let with = |text: &str, cards: &[bool], limit| {
            auto_height(&Look { text, width: 380.0, font: 15.0, show_source: false, cards, limit })
        };
        assert_eq!(with("Flow", &[], 619.0), height("Flow", false, &[]));
        assert_eq!(with(&EN.repeat(9), &[], 619.0), 619.0);
        // 比自动的上限（676）还高也给
        assert_eq!(with(&EN.repeat(20), &[false, true], 900.0), 900.0);
        // 定得比自动的下限还矮：听用户的
        assert_eq!(with(&EN.repeat(9), &[], 200.0), 200.0);
        // 没定的还是老样子
        assert!(height(&EN.repeat(9), false, &[]) < 400.0);
    }

    /// 选的字越短、没翻出来的源越多，面板越矮；下面不空一大截
    #[test]
    fn short_text_and_dead_sources_make_it_shorter() {
        let four = [false; 4];
        // 用户截图里的情形：一个词，四个源里两个没翻出来。以前固定 600
        let shot = height("Flow", true, &[false, true, true, false]);
        assert!((360.0..400.0).contains(&shot), "{shot}");
        assert!(shot < height("Flow", true, &four));
        assert!(height("Flow", true, &four) < height(EN, true, &four));
        assert!(height("Flow", false, &four) < height("Flow", true, &four));
        // 太短太长都有个头
        assert_eq!(height("ok", false, &[true]), 240.0);
        assert_eq!(height(&EN.repeat(9), true, &[false; 8]), 676.0);
        // 只显示一个结果
        assert!((240.0..300.0).contains(&height("Flow", true, &[])));
    }
}
