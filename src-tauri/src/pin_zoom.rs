//! 贴图缩放的纯计算：缩到多大、锚点在哪、窗口该摆在哪。不碰窗口、不碰系统，两个平台共用（真正去摆的是 `pin_live`）。
//!
//! 倍数一律按 ln 算，相加就是相乘：滚一格 = 加 ln(1.1)，从 50% 滚到 55% 和从 200% 滚到 220% 手感一样，
//! 滚过去再滚回来正好回到原处。
//!
//! 坐标的单位是"屏幕单位"：macOS 是点，Windows 是物理像素；原点左上、y 向下（见 `platform::pins`）。

use crate::spring::Spring;

/// 滚一格放大多少倍
const PER_NOTCH: f64 = 1.1;
/// 缩放范围（相对原始大小）
const MIN_ZOOM: f64 = 0.1;
const MAX_ZOOM: f64 = 5.0;
/// 放大后长边不超过这么多物理像素：窗口再大系统就不好好画了
const LONGEST: f64 = 16_000.0;
/// 离 100% 这么近（ln）就当成 100%：文字只有在正好 100% 时才一个像素对一个像素
const SNAP: f64 = 0.025;
/// 鼠标滚轮一格是一整下，要有过程；触控板、平滑滚动软件本来就是连续的，只抹掉一点毛刺，要跟手
const W_NOTCH: f64 = 30.0;
const W_DIRECT: f64 = 60.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }

    /// 和另一块重叠的部分；挨着、离着都是 `None`
    pub fn overlap(&self, other: &Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let w = (self.x + self.w).min(other.x + other.w) - x;
        let h = (self.y + self.h).min(other.y + other.h) - y;
        (w > 0.0 && h > 0.0).then_some(Self::new(x, y, w, h))
    }

    /// 露在屏幕里的那部分。跨着几块屏的取露得最多的那块
    pub fn seen_on(&self, screens: &[Self]) -> Option<Self> {
        screens
            .iter()
            .filter_map(|s| self.overlap(s))
            .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h)))
    }

    /// 四周外扩 `margin`，再向外取整。缩放途中图片的边落在小数上，窗口的边只能是整数：差的那点由图层在窗口里
    /// 补，不然每一帧都会抖一个像素。
    /// （Windows 上图片跟着窗口走，两样一起取整，见 `windows/pin_surface.rs` 的 `place`）
    pub fn outer(&self, margin: f64) -> Self {
        let (x0, y0) = ((self.x - margin).floor(), (self.y - margin).floor());
        let x1 = (self.x + self.w + margin).ceil();
        let y1 = (self.y + self.h + margin).ceil();
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// 对齐到整设备像素（`px` = 一个单位几个设备像素）。停下来的那一帧用：图片的边不糊，100% 时一个像素对一个像素
    pub fn snapped(&self, px: f64) -> Self {
        let r = |v: f64| (v * px).round() / px;
        Self::new(
            r(self.x),
            r(self.y),
            r(self.w).max(1.0 / px),
            r(self.h).max(1.0 / px),
        )
    }
}

/// 拖着改大小的是哪个角
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Corner {
    Nw,
    Ne,
    Sw,
    Se,
}

impl Corner {
    /// 往外是哪边：(1, 1) 是右下
    fn outward(self) -> (f64, f64) {
        match self {
            Self::Nw => (-1.0, -1.0),
            Self::Ne => (1.0, -1.0),
            Self::Sw => (-1.0, 1.0),
            Self::Se => (1.0, 1.0),
        }
    }
}

/// 缩放时屏幕上钉住不动的一个点：它在屏幕的哪里、在图里的哪个位置（0..1）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    at: (f64, f64),
    f: (f64, f64),
}

impl Anchor {
    /// 鼠标底下的那个点。鼠标在图外面（四周留给阴影的那圈）时取图上离它最近的点
    pub fn grab(r: Rect, p: (f64, f64)) -> Self {
        let part = |p: f64, start: f64, len: f64| {
            if len > 0.0 {
                ((p - start) / len).clamp(0.0, 1.0)
            } else {
                0.5
            }
        };
        Self::pinned(r, (part(p.0, r.x, r.w), part(p.1, r.y, r.h)))
    }

    pub fn center(r: Rect) -> Self {
        Self::pinned(r, (0.5, 0.5))
    }

    /// 拖一个角时，对角不动
    pub fn opposite(r: Rect, corner: Corner) -> Self {
        let (ox, oy) = corner.outward();
        Self::pinned(r, ((1.0 - ox) / 2.0, (1.0 - oy) / 2.0))
    }

    fn pinned(r: Rect, f: (f64, f64)) -> Self {
        Self {
            at: (r.x + f.0 * r.w, r.y + f.1 * r.h),
            f,
        }
    }

    /// 把钉住的点挪到屏幕上的另一处
    pub fn moved_to(self, at: (f64, f64)) -> Self {
        Self { at, ..self }
    }

    pub fn at(&self) -> (f64, f64) {
        self.at
    }

    /// 图有这么大时该摆在哪
    pub fn place(&self, size: (f64, f64)) -> Rect {
        Rect::new(
            self.at.0 - self.f.0 * size.0,
            self.at.1 - self.f.1 * size.1,
            size.0,
            size.1,
        )
    }
}

/// 能缩到多小、放到多大（ln）。`base`：100% 时的大小，`px`：一个单位几个设备像素，
/// `shortest`：短边最少几个单位。原始大小永远允许：再小、再长的图也得能按 100% 贴着
pub fn limits(base: (f64, f64), px: f64, shortest: f64) -> (f64, f64) {
    let short = base.0.min(base.1).max(1e-6);
    let long = (base.0.max(base.1) * px).max(1e-6);
    let lo = MIN_ZOOM.max(shortest / short).min(1.0);
    let hi = MAX_ZOOM.min(LONGEST / long).max(1.0);
    (lo.ln(), hi.ln())
}

/// 拖角：鼠标从按下的地方挪了 `(dx, dy)`，投到对角线上，往外是放大
pub fn corner_zoom(from: f64, base: (f64, f64), corner: Corner, dx: f64, dy: f64) -> f64 {
    let (ox, oy) = corner.outward();
    let diagonal = base.0 * base.0 + base.1 * base.1;
    if diagonal <= 0.0 {
        return from;
    }
    from + (dx * ox * base.0 + dy * oy * base.1) / diagonal
}

/// 一张贴图的倍数：要去哪、现在走到哪了
#[derive(Clone, Copy, Debug)]
pub struct Zoom {
    /// 滚轮累计出来的目标（ln）。吸附不改它：触控板一次只加一点点，改了就永远粘在 100% 上滚不开
    raw: f64,
    /// 要不要往 100% 上吸。拖角、中途按住停下时是多大就多大，不吸（吸的话图会自己跳一下）
    snap: bool,
    /// 离目标（吸附之后的）还差多少
    spring: Spring,
    w: f64,
    limits: (f64, f64),
}

impl Zoom {
    pub fn new(zoom: f64, limits: (f64, f64)) -> Self {
        let mut z = Self {
            raw: 0.0,
            snap: false,
            spring: Spring::default(),
            w: W_NOTCH,
            limits,
        };
        z.jump(zoom);
        z
    }

    /// 真正要去的地方：离 100% 很近就是 100%
    fn goal(&self) -> f64 {
        if self.snap && self.raw.abs() < SNAP {
            0.0
        } else {
            self.raw
        }
    }

    /// 现在画多大
    pub fn now(&self) -> f64 {
        (self.goal() + self.spring.d).exp()
    }

    /// 停下来时多大
    pub fn target(&self) -> f64 {
        self.goal().exp()
    }

    fn set_goal(&mut self, raw: f64, w: f64) {
        let before = self.goal();
        self.raw = raw.clamp(self.limits.0, self.limits.1);
        self.snap = true;
        self.spring.push(self.goal() - before);
        self.w = w;
    }

    /// 滚了几格（可以是零点几格），往上为正。`direct`：连续的小增量，要跟手
    pub fn roll(&mut self, notches: f64, direct: bool) {
        self.set_goal(
            self.raw + notches * PER_NOTCH.ln(),
            if direct { W_DIRECT } else { W_NOTCH },
        );
    }

    /// 触控板捏合：这一下放大了多少（0.1 = 10%）
    pub fn pinch(&mut self, by: f64) {
        if by > -1.0 {
            self.set_goal(self.raw + by.ln_1p(), W_DIRECT);
        }
    }

    /// 走过去（菜单里的"恢复原始大小"）
    pub fn go(&mut self, zoom: f64) {
        if zoom > 0.0 {
            self.set_goal(zoom.ln(), W_NOTCH);
        }
    }

    /// 一步到位，说多大就多大（拖角、恢复关掉的贴图）
    pub fn jump(&mut self, zoom: f64) {
        self.spring = Spring::default();
        self.snap = false;
        if zoom > 0.0 {
            self.raw = zoom.ln().clamp(self.limits.0, self.limits.1);
        }
    }

    /// 没走完的不走了，就停在现在的大小
    pub fn halt(&mut self) {
        self.jump(self.now());
    }

    /// 没走完的一步走完（系统开着"减少动态效果"、收成小圆点之前）
    pub fn finish(&mut self) {
        self.spring = Spring::default();
    }

    /// 图转了方向：范围变了
    pub fn set_limits(&mut self, limits: (f64, f64)) {
        self.limits = limits;
        let raw = self.raw.clamp(limits.0, limits.1);
        // 原来的大小超出新范围了：直接收进来，不做动画
        if raw != self.raw {
            self.raw = raw;
            self.spring = Spring::default();
        }
    }

    /// 挪到了缩放不同的屏上：范围跟着变，但现在的大小一定留在范围里，不能因为换了块屏图就自己变大变小
    pub fn widen_limits(&mut self, limits: (f64, f64)) {
        self.limits = (limits.0.min(self.raw), limits.1.max(self.raw));
    }

    /// 走一帧。返回 true = 到了
    pub fn step(&mut self, dt: f64) -> bool {
        self.spring.step(self.w, dt);
        let done = self.spring.settled(0.0005, 0.005);
        if done {
            self.spring = Spring::default();
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: (f64, f64) = (-10.0, 10.0);

    fn settle(z: &mut Zoom, hz: f64) -> u32 {
        let mut frames = 0;
        while !z.step(1.0 / hz) {
            frames += 1;
            assert!(frames < 1000, "停不下来");
        }
        frames
    }

    /// 一格 10%；滚过去再滚回来，正好回到 100%；什么刷新率都一样
    #[test]
    fn a_notch_is_ten_percent_and_comes_back() {
        for hz in [60.0, 120.0, 165.0] {
            let mut z = Zoom::new(1.0, WIDE);
            z.roll(1.0, false);
            settle(&mut z, hz);
            assert!((z.now() - 1.1).abs() < 1e-9, "{hz}Hz {}", z.now());
            z.roll(-1.0, false);
            settle(&mut z, hz);
            assert_eq!(z.now(), 1.0, "{hz}Hz");
        }
    }

    /// Mos 这类软件把一格拆成几十个小事件：合起来还是一格，不会一滚就冲到头
    #[test]
    fn many_small_events_add_up_to_one_notch() {
        let mut z = Zoom::new(1.0, WIDE);
        for _ in 0..40 {
            z.roll(1.0 / 40.0, true);
            z.step(1.0 / 120.0);
        }
        settle(&mut z, 120.0);
        assert!((z.now() - 1.1).abs() < 1e-6, "{}", z.now());
    }

    /// 同样长的时间切成多少帧，走到同一个地方
    #[test]
    fn frame_rate_does_not_change_the_path() {
        let run = |frames: u32| {
            let mut z = Zoom::new(1.0, WIDE);
            z.roll(3.0, false);
            for _ in 0..frames {
                z.step(0.1 / f64::from(frames));
            }
            z.now()
        };
        let base = run(6);
        for frames in [3, 12, 17, 60] {
            assert!((run(frames) - base).abs() < 1e-9, "{frames} 帧");
        }
        assert!(base > 1.1 && base < 1.1f64.powi(3), "{base}");
    }

    /// 靠近 100% 吸过去，但触控板一点一点滚能滚开
    #[test]
    fn it_snaps_to_full_size_without_sticking() {
        let mut z = Zoom::new(0.9, WIDE);
        // 滚到 99% 附近：吸到 100%
        z.go(0.99);
        settle(&mut z, 60.0);
        assert_eq!(z.now(), 1.0);
        // 每次只加 0.2% 左右，迟早要离开 100%
        for _ in 0..30 {
            z.roll(0.02, true);
        }
        settle(&mut z, 60.0);
        assert!(z.now() > 1.04, "粘在 100% 了：{}", z.now());
    }

    #[test]
    fn the_range_is_clamped_and_turns_at_once() {
        // 400×300 点、2 倍屏
        let range = limits((400.0, 300.0), 2.0, 24.0);
        let mut z = Zoom::new(1.0, range);
        z.roll(100.0, false);
        assert!((z.target() - 5.0).abs() < 1e-9);
        // 到头之后多滚的不攒着，反着滚一格马上往回走
        z.roll(-1.0, false);
        assert!((z.target() - 5.0 / 1.1).abs() < 1e-9);
        z.roll(-100.0, false);
        assert!((z.target() - 0.1).abs() < 1e-9);

        // 长图：放大到长边 16000 像素为止
        let (_, hi) = limits((600.0, 4000.0), 2.0, 24.0);
        assert!((hi.exp() - 2.0).abs() < 1e-9);
        // 本来就超过 16000、本来就比 24 还小的：100% 总是允许
        let (lo, hi) = limits((10.0, 20_000.0), 2.0, 24.0);
        assert_eq!((lo, hi), (0.0, 0.0));
    }

    /// 连着缩放、中途换锚点，锚点底下的那一点一直不动
    #[test]
    fn the_anchor_never_drifts() {
        let base = (400.0, 300.0);
        let mut z = Zoom::new(1.0, WIDE);
        let mut rect = Rect::new(100.0, 200.0, 400.0, 300.0);
        for (point, notches) in [
            ((150.0, 220.0), 4.0),
            ((300.0, 400.0), -7.0),
            ((90.0, 500.0), 2.0),
        ] {
            let anchor = Anchor::grab(rect, point);
            let part = |r: Rect| ((anchor.at().0 - r.x) / r.w, (anchor.at().1 - r.y) / r.h);
            let before = part(rect);
            z.roll(notches, false);
            for _ in 0..9 {
                z.step(1.0 / 60.0);
                rect = anchor.place((base.0 * z.now(), base.1 * z.now()));
                let now = part(rect);
                assert!((now.0 - before.0).abs() < 1e-9 && (now.1 - before.1).abs() < 1e-9);
            }
        }
    }

    /// 换锚点的那一刻图不跳：鼠标在图外面也不跳
    #[test]
    fn grabbing_does_not_move_the_picture() {
        let r = Rect::new(10.0, 20.0, 300.0, 100.0);
        for p in [(0.0, 0.0), (160.0, 70.0), (999.0, -5.0)] {
            let back = Anchor::grab(r, p).place((r.w, r.h));
            assert!(
                (back.x - r.x).abs() < 1e-9 && (back.y - r.y).abs() < 1e-9,
                "{p:?} {back:?}"
            );
        }
    }

    #[test]
    fn dragging_a_corner_keeps_the_opposite_one() {
        let base = (400.0, 300.0);
        let r = Rect::new(100.0, 100.0, 400.0, 300.0);
        for (corner, dx, dy, fixed) in [
            (Corner::Se, 40.0, 30.0, (100.0, 100.0)),
            (Corner::Nw, -40.0, -30.0, (500.0, 400.0)),
            (Corner::Ne, 40.0, -30.0, (100.0, 400.0)),
            (Corner::Sw, -40.0, 30.0, (500.0, 100.0)),
        ] {
            let z = corner_zoom(1.0, base, corner, dx, dy);
            assert!((z - 1.1).abs() < 1e-9, "{corner:?} {z}");
            let anchor = Anchor::opposite(r, corner);
            assert_eq!(anchor.at(), fixed, "{corner:?}");
            let next = anchor.place((base.0 * z, base.1 * z));
            let far = |r: Rect| {
                let (ox, oy) = corner.outward();
                (
                    if ox > 0.0 { r.x } else { r.x + r.w },
                    if oy > 0.0 { r.y } else { r.y + r.h },
                )
            };
            assert!((far(next).0 - fixed.0).abs() < 1e-9 && (far(next).1 - fixed.1).abs() < 1e-9);
        }
    }

    /// 窗口外框总是整数，而且装得下图和四周的边
    #[test]
    fn the_window_is_whole_and_holds_the_picture() {
        let r = Rect::new(100.3, 50.7, 200.45, 80.2);
        let o = r.outer(12.0);
        for v in [o.x, o.y, o.w, o.h] {
            assert_eq!(v, v.round());
        }
        assert!(o.x <= r.x - 12.0 && o.y <= r.y - 12.0);
        assert!(o.x + o.w >= r.x + r.w + 12.0 && o.y + o.h >= r.y + r.h + 12.0);

        let s = r.snapped(2.0);
        for v in [s.x, s.y, s.w, s.h] {
            assert_eq!(v * 2.0, (v * 2.0).round());
        }
        // 100% 时大小本来就是整像素，对齐不改它
        let full = Rect::new(0.2, 0.2, 401.5, 300.0).snapped(2.0);
        assert_eq!((full.w, full.h), (401.5, 300.0));
    }

    /// 放到 3 倍之后拖到像素密一倍的屏上：上限变成 2 倍，图还是 3 倍；往回滚照样能缩
    #[test]
    fn another_screen_never_changes_the_size() {
        let base = (600.0, 4000.0);
        let mut z = Zoom::new(3.0, limits(base, 1.0, 24.0));
        z.widen_limits(limits(base, 2.0, 24.0));
        assert!((z.now() - 3.0).abs() < 1e-9 && (z.target() - 3.0).abs() < 1e-9);
        z.roll(-1.0, false);
        assert!((z.target() - 3.0 / 1.1).abs() < 1e-9);
    }

    #[test]
    fn the_part_on_screen() {
        let screens = [
            Rect::new(0.0, 25.0, 1000.0, 700.0),
            Rect::new(1000.0, 0.0, 800.0, 600.0),
        ];
        // 左上角在屏幕外面：露出来的从屏幕边上开始
        assert_eq!(
            Rect::new(-200.0, -100.0, 900.0, 5000.0).seen_on(&screens),
            Some(Rect::new(0.0, 25.0, 700.0, 700.0))
        );
        // 跨两块屏：算露得多的那块
        assert_eq!(
            Rect::new(900.0, 100.0, 400.0, 100.0).seen_on(&screens),
            Some(Rect::new(1000.0, 100.0, 300.0, 100.0))
        );
        // 那块屏已经拔掉了
        assert_eq!(Rect::new(5000.0, 0.0, 100.0, 100.0).seen_on(&screens), None);
    }

    /// 中途按下鼠标：停在现在的大小，不跳到目标
    #[test]
    fn halting_stays_where_it_is() {
        let mut z = Zoom::new(1.0, WIDE);
        z.roll(5.0, false);
        z.step(1.0 / 60.0);
        z.step(1.0 / 60.0);
        let now = z.now();
        z.halt();
        assert!((z.now() - now).abs() < 1e-9);
        assert!(z.step(1.0 / 60.0));
        assert!((z.now() - now).abs() < 1e-9);
        // 停在 100% 附近、拖角拖到 100% 附近：是多大就多大，不自己吸过去
        z.jump(1.01);
        assert!((z.now() - 1.01).abs() < 1e-9);
        z.set_limits(limits((400.0, 300.0), 2.0, 24.0));
        assert!((z.now() - 1.01).abs() < 1e-9);
    }
}
