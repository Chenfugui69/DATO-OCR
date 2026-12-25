//! 普通鼠标滚轮的平滑。
//!
//! WKWebView 对普通滚轮没有任何平滑：慢慢拨一格页面只动 4 像素（几乎没反应），拨快一点一帧内直接跳 120。
//! 网页里做平滑要逐个列表接管滚动，嵌套滚动、虚拟列表、键盘、滚动条都得自己重来；而且网页分不出滚轮和触控板。
//! 所以在这里做：进程里装一个本地监听，把普通滚轮的一格换成一串连续的小增量，交回给 WebKit 自己滚。
//! 所有窗口自动生效，滚动本身仍然全是系统行为。
//!
//! 谁不归我们管：
//! - 触控板、妙控鼠标、Mos 这类平滑滚动软件发的（`hasPreciseScrollingDeltas`）：原样放行，不会平滑两遍；
//! - 长截图进行中：滚动归长截图的监听（`hook`）看，一个字节都不改；
//! - 没登记过的窗口（系统的打开 / 保存面板、菜单栏图标……）：原样放行。
//!
//! 换出来的事件是在本进程里直接派给窗口的（`window.sendEvent`），不经过系统的事件流：不需要权限，别的程序看不到，
//! 也不会再走一遍各处的本地监听。
//!
//! 监听在主线程上、每个滚轮事件都走，里面只做加减法：不读设置（用原子变量）、不枚举窗口、不写日志。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventPhase, NSEventType, NSWindow,
    NSWorkspace,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGEvent, CGEventField, CGEventFlags};
use objc2_foundation::NSProcessInfo;
use tauri::WebviewWindow;

use super::frame_link::{self, FrameLink};
use super::util::{ns_window, on_main};
use super::{hook, selection_hook};
use crate::platform::WheelUse;
use crate::spring::Spring;

/// 拨一格走多少像素。网页那边按它算"滚了几格"（`src/lib/wheel.ts` 的 `NOTCH`），两边要一起改
pub const NOTCH: f64 = 60.0;
/// 系统给的加速：一次来了好几行时，多出来的每行再加这么多
const EXTRA_LINE: f64 = 40.0;
/// 两格之间短于这么久（毫秒）时，底量按比例变小：飞轮、高分辨率滚轮一秒来上百个事件，每个都按整格算会飞出去
const FULL_NOTCH_MS: f64 = 50.0;
/// 一个事件最多走这么多
const MAX_PX: f64 = 1200.0;
/// 弹簧的快慢：约 80ms 走一半，约 300ms 停稳
const SPRING_W: f64 = 22.0;

/// 设置 › 通用 里的两项，保存设置时更新
static SMOOTH: AtomicBool = AtomicBool::new(true);
static SPEED: AtomicU32 = AtomicU32::new(100);
/// 换出来的事件对不上原来的窗口（系统改了行为）：以后都原样放行，宁可不平滑也不能滚不动
static BROKEN: AtomicBool = AtomicBool::new(false);

// ───────────────────────── 贴图 ─────────────────────────

/// 贴图窗口上的一次输入，已经换算好（接的人见 `pin_surface::on_input`）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PinInput {
    /// 竖着滚了多少像素，往上为正，一格是 60。`direct`：触控板、平滑滚动软件发的连续小增量，要跟手；
    /// false 是鼠标的一整格，由接的人自己缓动
    Scroll { dy: f64, direct: bool },
    /// 触控板捏合：这一下放大了多少（0.1 = 放大 10%）
    Pinch { by: f64 },
}

/// 贴图窗口的标签、窗口、这次输入、按着的修饰键。在主线程上被调；返回 false = 不要，交给网页
pub type PinHandler = fn(&str, &NSWindow, PinInput, NSEventModifierFlags) -> bool;

static PIN_HANDLER: OnceLock<PinHandler> = OnceLock::new();

/// 贴图的缩放由谁接管。登记之后 [`WheelUse::Pin`] 的窗口上的滚轮、捏合直接给它，不再经过网页；
/// 没登记时原样放行。松手后的惯性、横着滚的不给（贴图不该自己接着缩）。设置里的滚动速度不影响它。
pub fn set_pin_handler(handler: PinHandler) {
    let _ = PIN_HANDLER.set(handler);
}

// ───────────────────────── 登记窗口、设置 ─────────────────────────

struct Target {
    label: String,
    usage: WheelUse,
}

thread_local! {
    /// 我们自己的网页窗口（窗口号 → 滚轮在里面干什么用）。只在主线程上用
    static TARGETS: RefCell<HashMap<isize, Target>> = RefCell::new(HashMap::new());
    static GLIDE: RefCell<Option<Glide>> = const { RefCell::new(None) };
    /// 上一个滚轮事件：时刻（秒）、哪个窗口
    static LAST: Cell<(f64, isize)> = const { Cell::new((0.0, 0)) };
}

/// 平滑滚动的开关和速度（百分比）。立即生效；哪个线程都能调
pub fn set_feel(smooth: bool, speed: u32) {
    SMOOTH.store(smooth, Ordering::Relaxed);
    SPEED.store(speed.clamp(50, 200), Ordering::Relaxed);
}

/// 登记一个网页窗口，每个窗口的页面开始加载时调（`lib.rs` 的 `on_page_load`）。重复登记无害
pub fn track(window: &WebviewWindow, usage: WheelUse) {
    let label = window.label().to_string();
    let window = window.clone();
    on_main(move |mtm| {
        if let Some(ns) = ns_window(&window, mtm) {
            register(&ns, label, usage, mtm);
        }
    });
}

fn register(ns: &NSWindow, label: String, usage: WheelUse, mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    TARGETS.with_borrow_mut(|targets| {
        // 顺手清掉已经没了的窗口（贴图来来去去，每张一个窗口号）
        targets.retain(|number, _| app.windowWithWindowNumber(*number).is_some());
        targets.insert(ns.windowNumber(), Target { label, usage });
    });
}

/// 装监听，进程里只装一次、一直留着（启动时调）
pub fn install() {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    on_main(|_| {
        // 鼠标按下、按键：用户在做别的事了，剩下没滚完的不要了（拖滚动条、按方向键不和它打架）
        let mask = NSEventMask::ScrollWheel
            | NSEventMask::Magnify
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown
            | NSEventMask::KeyDown;
        let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: 回调期间事件对象有效；本地监听只在主线程上被调。
            let (e, mtm) = unsafe { (event.as_ref(), MainThreadMarker::new_unchecked()) };
            match handle(e, mtm) {
                Verdict::Pass => event.as_ptr(),
                Verdict::Swallow => std::ptr::null_mut(),
                Verdict::Replace(new) => Retained::autorelease_ptr(new),
            }
        });
        // SAFETY: 返回的是原事件、空，或者一个自动释放的新事件。
        let monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
        match monitor {
            // 一直用到进程退出，句柄不回收
            Some(m) => std::mem::forget(m),
            None => tracing::warn!("滚轮监听没装上，鼠标滚轮不会平滑"),
        }
    });
}

// ───────────────────────── 每个事件 ─────────────────────────

enum Verdict {
    /// 原样放行
    Pass,
    /// 吞掉
    Swallow,
    /// 换成这一个接着往下走（后面的监听、窗口收到的都是它）
    Replace(Retained<NSEvent>),
}

fn handle(event: &NSEvent, mtm: MainThreadMarker) -> Verdict {
    let kind = event.r#type();
    if kind != NSEventType::ScrollWheel && kind != NSEventType::Magnify {
        stop();
        return Verdict::Pass;
    }
    let number = event.windowNumber();
    let Some(usage) = TARGETS.with_borrow(|t| t.get(&number).map(|t| t.usage)) else {
        return Verdict::Pass;
    };
    if usage == WheelUse::Pin {
        return to_pin(event, number, mtm);
    }
    if kind == NSEventType::Magnify {
        return Verdict::Pass;
    }
    // 长截图要亲眼看到每一个滚轮事件（本地监听谁先谁后没有保证，换掉的话它可能就看不到了）
    if hook::installed() || BROKEN.load(Ordering::Relaxed) {
        stop();
        return Verdict::Pass;
    }
    if is_precise(event) {
        // 换到触控板上了：我们剩下的那点别再插进去
        stop();
        return Verdict::Pass;
    }
    let lines = (event.scrollingDeltaX(), event.scrollingDeltaY());
    if lines == (0.0, 0.0) {
        return Verdict::Pass;
    }
    let since = since_last(event, number);
    let px = (notch_px(lines.0, since), notch_px(lines.1, since));

    // 一格一档的地方（切元素层级、调粗细）：换算好当场给，不缓动、也不跟滚动速度走
    if usage == WheelUse::Step {
        return replace(event, px);
    }
    let smooth = SMOOTH.load(Ordering::Relaxed);
    if !smooth {
        // 关了就和系统原来一样。只有拿滚轮当缩放、调粗细用的窗口还要换算：原来慢拨一格只有 4 像素，几乎不动
        return if usage == WheelUse::Zoom {
            replace(event, px)
        } else {
            Verdict::Pass
        };
    }
    let speed = f64::from(SPEED.load(Ordering::Relaxed)) / 100.0;
    let px = (px.0 * speed, px.1 * speed);
    if reduce_motion() {
        return replace(event, px);
    }
    if glide(event, number, px, mtm) {
        // 事件到不了划词监听了，替它把小圆点收起来
        selection_hook::own_window_scrolled();
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

/// 触控板、妙控鼠标、平滑滚动软件：增量是精确的像素，或者带着手势阶段
fn is_precise(event: &NSEvent) -> bool {
    event.hasPreciseScrollingDeltas()
        || event.phase() != NSEventPhase::None
        || event.momentumPhase() != NSEventPhase::None
}

/// 离上一个滚轮事件多少毫秒；换了窗口、第一次都算很久
fn since_last(event: &NSEvent, number: isize) -> f64 {
    // 别的程序合成的事件可能不带时刻
    let now = match event.timestamp() {
        t if t > 0.0 => t,
        _ => NSProcessInfo::processInfo().systemUptime(),
    };
    let (last, window) = LAST.replace((now, number));
    if window == number && now >= last {
        (now - last) * 1000.0
    } else {
        f64::INFINITY
    }
}

/// 系统给的行数 → 走多少像素（正负照旧）。`since_ms`：离上一个事件多久。
///
/// 慢拨一格系统只给 0.1 行，统一按一整格 60 算；拨快了系统会加速（一次好几行），在一格的基础上往上加。
fn notch_px(lines: f64, since_ms: f64) -> f64 {
    if lines == 0.0 {
        return 0.0;
    }
    let base = NOTCH * (since_ms / FULL_NOTCH_MS).clamp(0.0, 1.0);
    let count = lines.abs();
    let px = if count <= 1.0 {
        base
    } else {
        base.max(NOTCH + (count - 1.0) * EXTRA_LINE)
    };
    px.min(MAX_PX).copysign(lines)
}

/// 系统开着"减少动态效果"：只换算，不缓动。每格滚轮问一次，是读一个已经缓存好的值
fn reduce_motion() -> bool {
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

fn to_pin(event: &NSEvent, number: isize, mtm: MainThreadMarker) -> Verdict {
    let Some(handler) = PIN_HANDLER.get() else {
        return Verdict::Pass;
    };
    let input = if event.r#type() == NSEventType::Magnify {
        PinInput::Pinch {
            by: event.magnification(),
        }
    } else if event.momentumPhase() != NSEventPhase::None || event.scrollingDeltaY() == 0.0 {
        return Verdict::Swallow;
    } else if is_precise(event) {
        PinInput::Scroll {
            dy: event.scrollingDeltaY(),
            direct: true,
        }
    } else {
        PinInput::Scroll {
            dy: notch_px(event.scrollingDeltaY(), since_last(event, number)),
            direct: false,
        }
    };
    let (Some(ns), Some(label)) = (
        event.window(mtm),
        TARGETS.with_borrow(|t| t.get(&number).map(|t| t.label.clone())),
    ) else {
        return Verdict::Pass;
    };
    if handler(&label, &ns, input, event.modifierFlags()) {
        selection_hook::own_window_scrolled();
        Verdict::Swallow
    } else {
        Verdict::Pass
    }
}

// ───────────────────────── 换事件 ─────────────────────────

/// 照着 `source` 做一个连续滚动事件，滚 `x`、`y` 像素。
///
/// 一定要从原事件拷：自己新建的事件不带窗口，窗口内的坐标是错的，滚到别的地方去。
/// 不带手势阶段：带了的话漏发一个"结束"页面就一直以为手还在触控板上，还会触发到头回弹。
/// （`input.rs` 里说不带阶段的网页不理，那是经系统发给别的程序；在自己进程里直接派给窗口是认的。）
fn make_event(source: &CGEvent, x: i64, y: i64) -> Option<Retained<NSEvent>> {
    let copy = CGEvent::new_copy(Some(source))?;
    let event = Some(&*copy);
    let int = |field, value| CGEvent::set_integer_value_field(event, field, value);
    int(CGEventField::ScrollWheelEventIsContinuous, 1);
    int(CGEventField::ScrollWheelEventDeltaAxis1, 0);
    int(CGEventField::ScrollWheelEventDeltaAxis2, 0);
    int(CGEventField::ScrollWheelEventPointDeltaAxis1, y);
    int(CGEventField::ScrollWheelEventPointDeltaAxis2, x);
    CGEvent::set_double_value_field(
        event,
        CGEventField::ScrollWheelEventFixedPtDeltaAxis1,
        y as f64 / 10.0,
    );
    CGEvent::set_double_value_field(
        event,
        CGEventField::ScrollWheelEventFixedPtDeltaAxis2,
        x as f64 / 10.0,
    );
    int(CGEventField::ScrollWheelEventScrollPhase, 0);
    int(CGEventField::ScrollWheelEventMomentumPhase, 0);
    // 按着 Shift 滚，AppKit 会把竖的换成横的。从原事件读出来的已经换过了，标志留着会再换一次
    let flags = CGEvent::flags(event);
    CGEvent::set_flags(event, flags - CGEventFlags::MaskShift);
    // 时刻换成现在的：一格的尾巴有两三百毫秒，页面按事件时刻算快慢时别都挤在同一刻
    let now = NSProcessInfo::processInfo().systemUptime();
    CGEvent::set_timestamp(event, (now * 1e9) as u64);
    NSEvent::eventWithCGEvent(&copy)
}

/// 换成一个总量正确的连续事件，当场生效。做不出来就放行原来的
fn replace(event: &NSEvent, px: (f64, f64)) -> Verdict {
    stop();
    let whole = |v: f64| {
        let r = v.round() as i64;
        // 高分辨率滚轮一次可能不到一个像素，别丢掉
        if r == 0 && v != 0.0 {
            v.signum() as i64
        } else {
            r
        }
    };
    let new = event
        .CGEvent()
        .and_then(|cg| make_event(&cg, whole(px.0), whole(px.1)));
    match new {
        Some(new) if same_place(event, &new) => Verdict::Replace(new),
        _ => {
            give_up();
            Verdict::Pass
        }
    }
}

/// 新事件和原来的指着同一个窗口的同一个地方
fn same_place(old: &NSEvent, new: &NSEvent) -> bool {
    let (a, b) = (old.locationInWindow(), new.locationInWindow());
    old.windowNumber() == new.windowNumber() && (a.x - b.x).abs() < 1.0 && (a.y - b.y).abs() < 1.0
}

fn give_up() {
    if !BROKEN.swap(true, Ordering::Relaxed) {
        tracing::warn!("换出来的滚轮事件和原来的对不上，不再平滑，滚轮交还给系统");
    }
}

// ───────────────────────── 缓动 ─────────────────────────

/// 一个方向上没滚完的路。系统的字段是整数像素，不到一个像素的攒着，停下时补齐，总量一点不差
#[derive(Clone, Copy, Debug, Default)]
struct Axis {
    spring: Spring,
    carry: f64,
}

impl Axis {
    /// 又拨了一下。方向反了：剩下的不要，立刻掉头
    fn push(&mut self, px: f64) {
        let left = -self.spring.d + self.carry;
        if px != 0.0 && (left * px < 0.0 || self.spring.v * px < 0.0) {
            *self = Self::default();
        }
        self.spring.push(px);
    }

    fn resting(&self) -> bool {
        self.spring == Spring::default() && self.carry == 0.0
    }

    /// 走一帧，返回这一帧滚几个像素
    fn step(&mut self, dt: f64) -> i64 {
        if self.resting() {
            return 0;
        }
        self.carry += self.spring.step(SPRING_W, dt);
        if self.spring.settled(0.5, 10.0) {
            let rest = (self.carry - self.spring.d).round();
            *self = Self::default();
            return rest as i64;
        }
        let out = self.carry.trunc();
        self.carry -= out;
        out as i64
    }
}

/// 正在进行的平滑滚动
struct Glide {
    window: isize,
    /// 最近一格的原事件：位置、修饰键都从它那里拷
    source: CFRetained<CGEvent>,
    modifiers: NSEventModifierFlags,
    x: Axis,
    y: Axis,
    link: FrameLink,
}

/// 只看这几个修饰键变没变（别的位每次都可能不一样）
fn modifiers(event: &NSEvent) -> NSEventModifierFlags {
    event.modifierFlags()
        & (NSEventModifierFlags::Shift
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Command)
}

/// 把这一格加进动画里，没在动就开始。返回 false = 没法平滑，让原事件过去
fn glide(event: &NSEvent, number: isize, px: (f64, f64), mtm: MainThreadMarker) -> bool {
    let Some(source) = event.CGEvent().and_then(|cg| CGEvent::new_copy(Some(&cg))) else {
        return false;
    };
    let modifiers = modifiers(event);
    let running = GLIDE.with_borrow_mut(|slot| {
        let Some(g) = slot
            .as_mut()
            // 换了窗口、按上或松开了 ⌘：意思变了（滚动变缩放），没滚完的不能接着算
            .filter(|g| g.window == number && g.modifiers == modifiers && !g.link.stalled())
        else {
            return false;
        };
        g.source = source.clone();
        g.x.push(px.0);
        g.y.push(px.1);
        true
    });
    if running {
        return true;
    }
    // 上一段停摆了（时钟不走）：这次改用定时器
    let stalled = GLIDE
        .take()
        .is_some_and(|g| g.window == number && g.link.stalled());

    let Some(ns) = event.window(mtm) else {
        return false;
    };
    // 开始之前先试一个：对不上窗口的话这一格就别吞，吞了页面就滚不动了
    if !make_event(&source, 0, 1).is_some_and(|probe| same_place(event, &probe)) {
        give_up();
        return false;
    }
    let link = if stalled {
        FrameLink::start_timer(&ns, mtm, tick)
    } else {
        FrameLink::start(&ns, mtm, tick)
    };
    let (mut x, mut y) = (Axis::default(), Axis::default());
    x.push(px.0);
    y.push(px.1);
    GLIDE.set(Some(Glide {
        window: number,
        source,
        modifiers,
        x,
        y,
        link,
    }));
    true
}

/// 一帧：往窗口里派这一帧该滚的量
fn tick(dt: f64) {
    // 中间断了很久（窗口藏起来又打开，系统在它藏着时不给回调）：剩下的早就不该滚了
    if dt > frame_link::STALL.as_secs_f64() {
        return stop();
    }
    // 先把要派的东西拿出来、放开借用，再派：派事件时窗口里会发生什么不归我们管（可能关窗、可能又来一格）
    let step = GLIDE.with_borrow_mut(|slot| {
        let g = slot.as_mut()?;
        let (x, y) = (g.x.step(dt), g.y.step(dt));
        let event = ((x, y) != (0, 0))
            .then(|| make_event(&g.source, x, y))
            .flatten();
        Some((g.window, event, g.x.resting() && g.y.resting()))
    });
    let Some((number, event, done)) = step else {
        return;
    };
    if done {
        stop();
    }
    // SAFETY: 帧时钟在主线程上回调。
    let mtm = unsafe { MainThreadMarker::new_unchecked() };
    // 每帧按窗口号重新取：中途关掉、藏起来的窗口不能再派
    let window = NSApplication::sharedApplication(mtm)
        .windowWithWindowNumber(number)
        .filter(|ns| ns.isVisible());
    match (window, event) {
        (Some(ns), Some(event)) => ns.sendEvent(&event),
        (None, _) => stop(),
        _ => {}
    }
}

/// 没滚完的不要了
fn stop() {
    // 先从格子里拿出来再丢：丢的时候会停帧时钟
    drop(GLIDE.take());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 慢拨一格系统给 0.1 行，走一整格；系统加速后的多行在一格上往上加；有上限
    #[test]
    fn one_slow_notch_is_sixty_pixels() {
        assert_eq!(notch_px(-0.1, f64::INFINITY), -60.0);
        assert_eq!(notch_px(1.0, 200.0), 60.0);
        assert_eq!(notch_px(3.0, 200.0), 140.0);
        assert_eq!(notch_px(-3.0, 1.0), -140.0);
        assert_eq!(notch_px(100.0, 200.0), 1200.0);
        assert_eq!(notch_px(0.0, 200.0), 0.0);
    }

    /// 飞轮、高分辨率滚轮：事件越密，每个走得越少，合起来的速度不变
    #[test]
    fn dense_events_do_not_run_away() {
        assert_eq!(notch_px(-0.1, 10.0), -12.0);
        assert_eq!(notch_px(-0.1, 5.0), -6.0);
        assert_eq!(notch_px(-0.1, 0.0), 0.0f64.copysign(-1.0));
    }

    fn drain(axis: &mut Axis, dt: f64) -> (i64, u32) {
        let (mut total, mut frames) = (0, 0);
        while !axis.resting() {
            total += axis.step(dt);
            frames += 1;
            assert!(frames < 1000, "停不下来");
        }
        (total, frames)
    }

    /// 一格总量正好 60，连着三格正好 180，什么刷新率都一样
    #[test]
    fn a_notch_adds_up_exactly() {
        for hz in [60.0, 120.0, 165.0] {
            let mut a = Axis::default();
            a.push(-60.0);
            assert_eq!(drain(&mut a, 1.0 / hz).0, -60, "{hz}Hz");

            let mut a = Axis::default();
            let mut total = 0;
            for _ in 0..3 {
                a.push(60.0);
                for _ in 0..5 {
                    total += a.step(1.0 / hz);
                }
            }
            assert_eq!(total + drain(&mut a, 1.0 / hz).0, 180, "{hz}Hz");
        }
    }

    /// 反着拨：剩下的不要，第一帧就往新方向走
    #[test]
    fn reversing_turns_at_once() {
        let mut a = Axis::default();
        a.push(-300.0);
        for _ in 0..4 {
            assert!(a.step(1.0 / 60.0) <= 0);
        }
        a.push(60.0);
        assert!(a.step(1.0 / 60.0) >= 0);
        assert!(a.spring.v > 0.0);
    }

    /// 有过程：一格分成十几帧走，单帧不超过四分之一格
    #[test]
    fn a_notch_is_spread_over_frames() {
        let mut a = Axis::default();
        a.push(60.0);
        let mut steps = Vec::new();
        while !a.resting() {
            steps.push(a.step(1.0 / 60.0));
        }
        assert!((10..=25).contains(&steps.len()), "{steps:?}");
        assert!(steps.iter().all(|s| (0..=15).contains(s)), "{steps:?}");
    }
}
