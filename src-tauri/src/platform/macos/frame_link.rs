//! 帧时钟：窗口所在的那块屏刷新一次，就在主线程上回调一次。滚轮平滑（`wheel`）和贴图缩放共用。
//!
//! macOS 14 起用系统的 display link：跟着窗口走，窗口在 120Hz 的屏上就一秒 120 次，挪到另一块屏自动换。
//! 13 上没有，退回定时器，间隔取窗口那块屏的刷新率（和 `effects::start_resize_drag` 一样的做法）。
//!
//! 用法（都在主线程）：
//! ```ignore
//! let link = FrameLink::start(&ns_window, mtm, |dt| { /* dt = 离上一帧多少秒 */ });
//! drop(link); // 停
//! ```
//! - 动画停了就把它丢掉，平时不留着空转。**在回调里丢掉自己也可以**（通常就是在最后一帧里丢）。
//! - 回调可能重入（回调里跑起了嵌套的事件循环）：那一帧直接跳过，不会同时跑两个。
//! - 窗口不在任何一块屏上时系统不回调。动画不能指望"它总会来下一帧"：再有输入时看一眼 [`FrameLink::stalled`]，
//!   停摆了就换成 [`FrameLink::start_timer`]。

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::NSWindow;
use objc2_foundation::{NSObjectProtocol, NSRunLoop, NSRunLoopCommonModes, NSTimer};
use objc2_quartz_core::{CADisplayLink, CAFrameRateRange};

/// 这么久没来一帧就算停摆（正常最慢也有几十毫秒一帧）
pub const STALL: Duration = Duration::from_millis(250);
/// 一开始还不知道帧间隔时用的
const DEFAULT_FRAME: f64 = 1.0 / 60.0;

struct Shared {
    tick: RefCell<Box<dyn FnMut(f64)>>,
    /// 上一帧的时刻（秒，时钟由来源定，只用来相减）
    last: Cell<Option<f64>>,
    /// 上一次回调是什么时候（刚建时 = 建的时候）
    alive: Cell<Instant>,
}

impl Shared {
    fn new(tick: Box<dyn FnMut(f64)>) -> Rc<Self> {
        Rc::new(Self {
            tick: RefCell::new(tick),
            last: Cell::new(None),
            alive: Cell::new(Instant::now()),
        })
    }

    fn fire(&self, now: f64, frame: f64) {
        self.alive.set(Instant::now());
        let frame = if frame > 0.0 { frame } else { DEFAULT_FRAME };
        let dt = self
            .last
            .replace(Some(now))
            .map_or(frame, |last| now - last);
        // 回调里又跑起了事件循环、时钟又来了一下：这一帧不要
        if let Ok(mut tick) = self.tick.try_borrow_mut() {
            tick(dt.max(0.0));
        }
    }
}

define_class!(
    /// display link 的回调对象
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "DatoOcrFrameTarget"]
    #[ivars = Rc<Shared>]
    struct FrameTarget;

    unsafe impl NSObjectProtocol for FrameTarget {}

    impl FrameTarget {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            // 自己拿一份：回调里会把 display link 停掉，它一放手，这个对象连同正在跑的回调就可能当场被释放
            let shared = Rc::clone(self.ivars());
            // 按"这一帧什么时候上屏"算间隔，比回调被调到的时刻匀
            shared.fire(link.targetTimestamp(), link.duration());
        }
    }
);

impl FrameTarget {
    fn new(mtm: MainThreadMarker, shared: Rc<Shared>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(shared);
        // SAFETY: NSObject 的 init
        unsafe { msg_send![super(this), init] }
    }
}

enum Source {
    Display(Retained<CADisplayLink>),
    Timer(Retained<NSTimer>),
}

/// 一个走着的帧时钟，丢掉就停。
pub struct FrameLink {
    source: Source,
    shared: Rc<Shared>,
}

impl FrameLink {
    /// 跟着 `ns` 所在的屏走。下一帧开始回调 `tick(离上一帧多少秒)`；第一帧给的是一帧的长度。
    pub fn start(ns: &NSWindow, mtm: MainThreadMarker, tick: impl FnMut(f64) + 'static) -> Self {
        if !ns.respondsToSelector(sel!(displayLinkWithTarget:selector:)) {
            return Self::start_timer(ns, mtm, tick);
        }
        let shared = Shared::new(Box::new(tick));
        let target = FrameTarget::new(mtm, Rc::clone(&shared));
        // SAFETY: 目标对象有 `tick:`，参数就是 display link；display link 自己持有目标对象，停掉时放。
        let link = unsafe {
            let target: &AnyObject = &target;
            ns.displayLinkWithTarget_selector(target, sel!(tick:))
        };
        // 高刷屏：明说要按满刷新率来，不让系统自己往下降
        let max = refresh_rate(ns);
        if max > 60.0 {
            link.setPreferredFrameRateRange(CAFrameRateRange {
                minimum: 60.0,
                maximum: max as f32,
                preferred: max as f32,
            });
        }
        // 通用模式：拖滚动条、开着菜单时主循环在别的模式里，也要照样走
        // SAFETY: 主线程的运行循环，本来就在主线程上。
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        Self {
            source: Source::Display(link),
            shared,
        }
    }

    /// 同 [`start`](Self::start)，用定时器走（macOS 13，或者 display link 停摆了）。
    pub fn start_timer(
        ns: &NSWindow,
        _mtm: MainThreadMarker,
        tick: impl FnMut(f64) + 'static,
    ) -> Self {
        let shared = Shared::new(Box::new(tick));
        let frame = 1.0 / refresh_rate(ns);
        let own = Rc::clone(&shared);
        let origin = Instant::now();
        let block = RcBlock::new(move |_: NonNull<NSTimer>| {
            // 同 `FrameTarget::tick`：回调里停掉定时器时，这个闭包可能跟着被释放
            let shared = Rc::clone(&own);
            shared.fire(origin.elapsed().as_secs_f64(), frame);
        });
        // SAFETY: 回调只碰主线程的数据，定时器挂在主线程的运行循环上。
        let timer = unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(frame, true, &block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        };
        Self {
            source: Source::Timer(timer),
            shared,
        }
    }

    /// 该来的帧一直没来（窗口被挪到了屏幕外、系统不给回调）
    pub fn stalled(&self) -> bool {
        self.shared.alive.get().elapsed() > STALL
    }
}

impl Drop for FrameLink {
    fn drop(&mut self) {
        match &self.source {
            Source::Display(link) => link.invalidate(),
            Source::Timer(timer) => timer.invalidate(),
        }
    }
}

/// 窗口所在那块屏一秒刷新多少次；问不到按 60
fn refresh_rate(ns: &NSWindow) -> f64 {
    ns.screen()
        .map(|s| s.maximumFramesPerSecond())
        .filter(|fps| *fps > 0)
        .map_or(60.0, |fps| fps as f64)
}
