//! 长截图的自动滚动：每一步滚多少、滚完歇多久、什么时候算到底 —— 只做决策，不碰系统，
//! 方便单测。真正发滚轮、抓屏、拼接的是采集线程（`super::auto_step`）。
//!
//! # 步长
//!
//! 拼接器靠"上一帧内容区底部那 40 行"在新帧里找位移（`stitch::find_shift`），所以相邻两帧
//! 至少要重叠一截：能认出的最大位移约是内容区高减去 44 行。连续抓屏时帧和帧之间只差一小段，
//! 但平滑滚动的程序（浏览器）滚轮停了还会多滑一截，帧率低的时候也可能一帧跨一大步，
//! 所以每步只滚内容区的 30%～50%（按速度档），硬上限 60%。
//!
//! 滚轮的一个单位在各程序里滚多少像素不一样（Windows 浏览器一格约 100 逻辑像素，记事本是三行），
//! 先按平台给的估计值算，之后每步用实测的位移校正（宁可估大：估小了会一步滚太远跟丢）。
//!
//! # 到底
//!
//! 连续 `STILL_STEPS` 步画面都没动、长图也没长，再多等 `LAZY_WAIT`（懒加载的页面滚到底才去
//! 拉下一批）补滚一步确认，还是不动才算到底。从开始就一步都没滚动过的，报"滚不动"（可能本来
//! 就在底部，也可能目标程序不接受模拟滚轮）。
//!
//! # 跟丢
//!
//! 滚太远对不上了（`lost`）：先按原量往回滚一步（拼接器的参照帧没变，回到原处就又能对上），
//! 之后步长减半再往下；连着跟丢 `MAX_RETREATS` 次就停下交给用户。

use std::time::Duration;

/// 速度档（设置里的 `longshot.autoScrollSpeed`）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    Slow,
    #[default]
    Medium,
    Fast,
}

impl Speed {
    pub fn parse(s: &str) -> Self {
        match s {
            "slow" => Self::Slow,
            "fast" => Self::Fast,
            _ => Self::Medium,
        }
    }

    /// 每步滚内容区的几成
    fn fraction(self) -> f64 {
        match self {
            Self::Slow => 0.3,
            Self::Medium => 0.4,
            Self::Fast => 0.5,
        }
    }

    /// 画面停稳后再歇多久才滚下一步（快档也留一点：页面要时间把新露出来的图片加载出来）
    pub fn pause(self) -> Duration {
        Duration::from_millis(match self {
            Self::Slow => 450,
            Self::Medium => 220,
            Self::Fast => 120,
        })
    }

    /// 滚完一步后画面静止多久算停稳（交给 `round` 当 `quiet`）
    pub fn settle(self) -> Duration {
        Duration::from_millis(match self {
            Self::Slow => 320,
            Self::Medium => 240,
            Self::Fast => 180,
        })
    }
}

/// 单步最多滚内容区的这么多（见模块文档）
const MAX_FRACTION: f64 = 0.6;
/// 位移小于这么多行算"没动"
const MIN_PROGRESS_PX: i64 = 3;
/// 连续几步没动就去确认是不是到底了
pub const STILL_STEPS: u32 = 2;
/// 确认到底前多等的时间（懒加载）
pub const LAZY_WAIT: Duration = Duration::from_millis(1500);
/// 跟丢后往回滚一步之后歇多久
const RETREAT_PAUSE: Duration = Duration::from_millis(150);
/// 连着跟丢几次就不自动滚了
const MAX_RETREATS: u32 = 2;
/// 跟丢后步长减半，最多减到原来的这么多
const MIN_SHRINK: f64 = 0.125;

/// 一步滚完、画面停稳后看到的结果
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// 视口在长图里往下移了多少行（物理像素，往上为负）
    pub moved: i64,
    /// 长图长了
    pub grew: bool,
    /// 停下时最后一帧没对上
    pub lost: bool,
    /// 长图到了高度上限
    pub full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// 到底了
    Bottom,
    /// 从开始就一步都没滚动过
    NoEffect,
    /// 连着跟丢
    Lost,
    /// 到了高度上限
    Full,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::NoEffect => "noeffect",
            Self::Lost => "lost",
            Self::Full => "full",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// 歇这么久再滚下一步
    Continue(Duration),
    Stop(StopReason),
}

pub struct Planner {
    speed: Speed,
    /// 内容区高（物理像素）
    content: u32,
    /// 一格滚轮的量（Windows 120，macOS 1）
    quantum: i32,
    /// 一个滚轮单位大约滚多少物理像素（估计值，按实测校正）
    px_per_unit: f64,
    /// 往下看的滚轮量是负的（两个平台都是）；第一步实测反了就翻过来
    sign: i32,
    flipped: bool,
    /// 跟丢后的步长系数
    shrink: f64,
    still: u32,
    ever_moved: bool,
    retreats: u32,
    /// 下一步是往回滚（跟丢后），带符号的滚轮量
    retreat: Option<i32>,
    /// 上一步发出去的滚轮量（带符号）和它是不是往回滚
    last: i32,
    last_was_retreat: bool,
}

impl Planner {
    /// `unit`：平台的 (一格的量, 一个单位约多少逻辑像素)；`scale`：屏幕缩放
    pub fn new(content: u32, speed: Speed, unit: (i32, f64), scale: f64) -> Self {
        Self {
            speed,
            content: content.max(1),
            quantum: unit.0.max(1),
            px_per_unit: (unit.1 * scale).max(0.01),
            sign: -1,
            flipped: false,
            shrink: 1.0,
            still: 0,
            ever_moved: false,
            retreats: 0,
            retreat: None,
            last: 0,
            last_was_retreat: false,
        }
    }

    /// 拼接器测出固定头尾后内容区会变矮
    pub fn set_content(&mut self, content: u32) {
        self.content = content.max(1);
    }

    /// 下一步发多少滚轮量（带符号，直接交给 `platform::synthesize_scroll`）
    pub fn next_delta(&mut self) -> i32 {
        if let Some(back) = self.retreat.take() {
            self.last = back;
            self.last_was_retreat = true;
            return back;
        }
        let content = f64::from(self.content);
        let target = content * self.speed.fraction() * self.shrink;
        let max_px = content * MAX_FRACTION * self.shrink.max(MIN_SHRINK);
        let q = f64::from(self.quantum);
        let units = target / self.px_per_unit;
        // 按整格取（老程序只认整格）；至少一格。跟丢过、一格又确实太大时才允许不到一格
        let mut amount = ((units / q).round() * q).max(q);
        if amount * self.px_per_unit > max_px {
            let fits = (max_px / self.px_per_unit / q).floor() * q;
            amount = if fits >= q {
                fits
            } else if self.shrink < 1.0 {
                // 不到一格：按四分之一格取整
                let fine = (q / 4.0).max(1.0);
                ((max_px / self.px_per_unit / fine).floor() * fine).max(fine)
            } else {
                q
            };
        }
        let delta = self.sign * (amount.round() as i32).max(1);
        self.last = delta;
        self.last_was_retreat = false;
        delta
    }

    /// 一步滚完、画面停稳后的结果：继续（歇多久）还是停下
    pub fn observe(&mut self, out: Outcome) -> Verdict {
        if out.full {
            return Verdict::Stop(StopReason::Full);
        }
        let was_retreat = self.last_was_retreat;
        if out.lost {
            if was_retreat || self.retreats >= MAX_RETREATS {
                return Verdict::Stop(StopReason::Lost);
            }
            self.retreats += 1;
            self.shrink = (self.shrink * 0.5).max(MIN_SHRINK);
            self.retreat = Some(-self.last);
            return Verdict::Continue(RETREAT_PAUSE);
        }
        if was_retreat {
            // 回到能对上的地方了：接着往下（步长已经减半）
            return Verdict::Continue(RETREAT_PAUSE);
        }
        let units = f64::from(self.last.unsigned_abs().max(1));
        if out.moved <= -MIN_PROGRESS_PX && !self.ever_moved && !self.flipped {
            // 往上走了：这台机器上滚轮方向是反的，翻过来（只翻一次）
            self.flipped = true;
            self.sign = -self.sign;
            self.learn(out.moved.unsigned_abs() as f64 / units);
            return Verdict::Continue(self.speed.pause());
        }
        if out.moved >= MIN_PROGRESS_PX || out.grew {
            self.ever_moved = true;
            self.still = 0;
            self.retreats = 0;
            if out.moved >= MIN_PROGRESS_PX {
                self.learn(out.moved as f64 / units);
            }
            return Verdict::Continue(self.speed.pause());
        }
        self.still += 1;
        if self.still < STILL_STEPS {
            Verdict::Continue(self.speed.pause())
        } else if self.still == STILL_STEPS {
            Verdict::Continue(LAZY_WAIT)
        } else if self.ever_moved {
            Verdict::Stop(StopReason::Bottom)
        } else {
            Verdict::Stop(StopReason::NoEffect)
        }
    }

    /// 用实测的"每单位滚了多少像素"校正估计：比估计大就直接取（估小了会滚过头），
    /// 小得多的多半是快到底、没滚满，不采信
    fn learn(&mut self, ratio: f64) {
        if !ratio.is_finite() || ratio <= 0.0 {
            return;
        }
        if ratio > self.px_per_unit {
            self.px_per_unit = ratio;
        } else if ratio > self.px_per_unit * 0.5 {
            self.px_per_unit = (self.px_per_unit + ratio) / 2.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: (i32, f64) = (120, 100.0 / 120.0);
    const MAC: (i32, f64) = (1, 1.0);

    fn moved(px: i64) -> Outcome {
        Outcome {
            moved: px,
            grew: px > 0,
            ..Default::default()
        }
    }

    #[test]
    fn auto_step_is_whole_notches_and_leaves_overlap() {
        // 内容区 900，中速 40% = 360px；一格估 100px → 4 格（四舍五入），不超过 60%
        let mut p = Planner::new(900, Speed::Medium, WIN, 1.0);
        let d = p.next_delta();
        assert_eq!(d % 120, 0);
        assert!(d < 0, "往下看是负的");
        let px = f64::from(d.abs()) * 100.0 / 120.0;
        assert!((900.0 * 0.25..=900.0 * MAX_FRACTION).contains(&px), "{px}");
    }

    #[test]
    fn auto_step_pixels_on_mac() {
        // 2 倍屏：一点 = 2 像素；内容区 1200，慢速 30% = 360px = 180 点
        let mut p = Planner::new(1200, Speed::Slow, MAC, 2.0);
        assert_eq!(p.next_delta(), -180);
        let mut fast = Planner::new(1200, Speed::Fast, MAC, 2.0);
        assert_eq!(fast.next_delta(), -300);
    }

    #[test]
    fn auto_step_capped_when_one_notch_is_too_big() {
        // 内容区很矮（150px），一格就 125px（> 60%）：没跟丢过时还是一格
        let mut p = Planner::new(150, Speed::Medium, WIN, 1.5);
        assert_eq!(p.next_delta(), -120);
        // 跟丢 → 往回滚同样的量 → 之后不到一格
        assert_eq!(
            p.observe(Outcome { lost: true, ..Default::default() }),
            Verdict::Continue(RETREAT_PAUSE)
        );
        assert_eq!(p.next_delta(), 120);
        assert_eq!(p.observe(moved(-125)), Verdict::Continue(RETREAT_PAUSE));
        let d = p.next_delta();
        assert!(d < 0 && d.abs() < 120 && d.abs() % 30 == 0, "{d}");
    }

    #[test]
    fn auto_learns_bigger_wheel_ratio() {
        let mut p = Planner::new(1000, Speed::Medium, WIN, 1.0);
        let first = p.next_delta();
        // 实际每格滚了 200px（比估计大一倍）：下一步要少发
        let px = i64::from(first.abs()) * 200 / 120;
        assert!(matches!(p.observe(moved(px)), Verdict::Continue(_)));
        let second = p.next_delta();
        assert!(second.abs() < first.abs(), "{first} → {second}");
        assert!(f64::from(second.abs()) / 120.0 * 200.0 <= 1000.0 * MAX_FRACTION);
    }

    #[test]
    fn auto_ignores_short_step_near_bottom() {
        let mut p = Planner::new(1000, Speed::Medium, MAC, 1.0);
        let first = p.next_delta();
        // 快到底只滚了一小截：不采信，步长不变
        assert!(matches!(p.observe(moved(50)), Verdict::Continue(_)));
        assert_eq!(p.next_delta(), first);
    }

    #[test]
    fn auto_bottom_needs_confirmation() {
        let mut p = Planner::new(800, Speed::Fast, MAC, 1.0);
        p.next_delta();
        assert_eq!(p.observe(moved(400)), Verdict::Continue(Speed::Fast.pause()));
        p.next_delta();
        // 第一步没动：照常歇
        assert_eq!(p.observe(moved(0)), Verdict::Continue(Speed::Fast.pause()));
        p.next_delta();
        // 连续第二步没动：多等一会儿（懒加载）再确认
        assert_eq!(p.observe(moved(0)), Verdict::Continue(LAZY_WAIT));
        p.next_delta();
        // 抖了一行、长图没长：还是算没动
        let jitter = Outcome { moved: 1, ..Default::default() };
        assert_eq!(p.observe(jitter), Verdict::Stop(StopReason::Bottom));
    }

    #[test]
    fn auto_lazy_load_resets_bottom_count() {
        let mut p = Planner::new(800, Speed::Medium, MAC, 1.0);
        p.next_delta();
        assert!(matches!(p.observe(moved(300)), Verdict::Continue(_)));
        p.next_delta();
        p.observe(moved(0));
        p.next_delta();
        assert_eq!(p.observe(moved(0)), Verdict::Continue(LAZY_WAIT));
        // 等完新内容加载出来了，又滚动了
        p.next_delta();
        assert!(matches!(p.observe(moved(300)), Verdict::Continue(_)));
        p.next_delta();
        assert_eq!(p.observe(moved(0)), Verdict::Continue(Speed::Medium.pause()));
    }

    #[test]
    fn auto_no_effect_when_never_moved() {
        let mut p = Planner::new(800, Speed::Medium, WIN, 1.0);
        for _ in 0..STILL_STEPS {
            p.next_delta();
            assert!(matches!(p.observe(moved(0)), Verdict::Continue(_)));
        }
        p.next_delta();
        assert_eq!(p.observe(moved(0)), Verdict::Stop(StopReason::NoEffect));
    }

    #[test]
    fn auto_stops_when_full() {
        let mut p = Planner::new(800, Speed::Medium, MAC, 1.0);
        p.next_delta();
        assert_eq!(
            p.observe(Outcome { moved: 300, grew: true, full: true, lost: false }),
            Verdict::Stop(StopReason::Full)
        );
    }

    #[test]
    fn auto_lost_retreats_then_gives_up() {
        let mut p = Planner::new(1000, Speed::Fast, MAC, 1.0);
        let first = p.next_delta();
        let lost = Outcome { lost: true, ..Default::default() };
        assert!(matches!(p.observe(lost), Verdict::Continue(_)));
        // 往回滚同样的量
        assert_eq!(p.next_delta(), -first);
        // 往回滚之后还是对不上：停
        assert_eq!(p.observe(lost), Verdict::Stop(StopReason::Lost));

        let mut p = Planner::new(1000, Speed::Fast, MAC, 1.0);
        let first = p.next_delta();
        for _ in 0..MAX_RETREATS {
            p.next_delta();
            assert!(matches!(p.observe(lost), Verdict::Continue(_)));
            p.next_delta();
            assert!(matches!(p.observe(moved(-100)), Verdict::Continue(_)));
        }
        let smaller = p.next_delta();
        assert!(smaller.abs() < first.abs());
        assert_eq!(p.observe(lost), Verdict::Stop(StopReason::Lost));
    }

    #[test]
    fn auto_flips_inverted_wheel_once() {
        let mut p = Planner::new(1000, Speed::Medium, MAC, 1.0);
        let first = p.next_delta();
        // 往上走了：方向反了
        assert!(matches!(p.observe(moved(-400)), Verdict::Continue(_)));
        let second = p.next_delta();
        assert_eq!(second.signum(), -first.signum());
    }

    #[test]
    fn auto_speed_parse() {
        assert_eq!(Speed::parse("slow"), Speed::Slow);
        assert_eq!(Speed::parse("fast"), Speed::Fast);
        assert_eq!(Speed::parse("medium"), Speed::Medium);
        assert_eq!(Speed::parse("???"), Speed::Medium);
        assert!(Speed::Fast.pause() >= Duration::from_millis(100));
    }
}
