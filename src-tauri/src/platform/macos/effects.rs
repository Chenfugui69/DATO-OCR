//! Tauri 窗口上的原生小动作。
//!
//! AppKit 的窗口只能在主线程碰，而上层的 command 多半跑在工作线程上，所以每个函数都先
//! 切到主线程（已经在主线程就直接执行）。

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::CStr;
use std::ptr::NonNull;
use std::sync::OnceLock;

use block2::RcBlock;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Imp, Sel};
use objc2::{sel, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSAnimatablePropertyContainer, NSAnimationContext, NSApplication, NSAutoresizingMaskOptions,
    NSBezierPath, NSColor, NSEvent, NSImage, NSImageResizingMode, NSPanel,
    NSUserInterfaceItemIdentification, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSGlassEffectView, NSGlassEffectViewStyle, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_foundation::{NSObjectProtocol, NSString, NSTimer};
use objc2_quartz_core::CAMediaTimingFunction;
use tauri::utils::config::WindowEffectsConfig;
use tauri::window::{Effect, EffectState, EffectsBuilder};
use tauri::{
    AppHandle, LogicalPosition, Manager, Runtime, TitleBarStyle, WebviewWindow,
    WebviewWindowBuilder,
};

use super::ffi::CGRect;
use super::geometry;
use super::util::{encode_handle, ns_window, on_main, own_pid};
use crate::error::{AppError, AppResult};
use crate::platform::{FloatingKind, PhysicalRect, WindowPlacement};

/// 截图遮罩的窗口层级：盖住菜单栏（24）、程序坞（20）和别的应用的置顶窗口。
/// 用屏保那一档（1000）；输入法候选窗在更高的层，标注打字时还能看到。
pub const OVERLAY_LEVEL: isize = 1000;
/// 普通浮层（面板、气泡、贴图、提示）：和系统的浮动面板同一档
const PANEL_LEVEL: isize = 3;
/// 要盖住程序坞（20）的浮层：和菜单栏上的状态项同一档
const ABOVE_DOCK_LEVEL: isize = 25;

// ───────────────────────── 浮层 = 不激活应用的面板 ─────────────────────────
//
// Tauri（tao）建出来的是普通窗口：要让它收键盘就得激活整个应用，于是用户正在用的程序被切走、
// 别的应用全屏时窗口出不来、事后还得把焦点还回去。NSPanel 加上"不激活"样式就没有这些问题 ——
// 它能拿键盘焦点而不让应用变成前台，收起时焦点自己回到原来的程序（系统的聚焦搜索就是这样）。
//
// 窗口是不是面板在分配对象的那一刻就定了，而 tao 只会分配它自己的 `TaoWindow`。办法：给
// `TaoWindow` 补一个类方法 `+alloc`，平时照常分配；建浮层之前打个标记，标记在的那一次改成分配
// 我们的面板类。对象从出生起就是面板，之后 tao 该怎么初始化、怎么用都不受影响。
//
// **不要改成"建好之后把对象的类换掉"**（`object_setClass`，tauri-nspanel 插件的做法）。试过：
// WKWebView 和 AppKit 自己都会对窗口挂属性监听（KVO），监听是按对象当时的类登记的，类一换，
// 之后注销监听就抛异常 —— 实测拔掉显示器（销毁那块屏的遮罩）、关掉贴图都因此崩溃。

/// 面板类：父类是 NSPanel，其余照着 `TaoWindow` 来 —— tao 会按名字读写成员变量 `focusable`。
fn panel_class() -> Option<&'static AnyClass> {
    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let mut builder = ClassBuilder::new(c"DatoOcrFloatingPanel", NSPanel::class())?;
        builder.add_ivar::<Bool>(FOCUSABLE);
        // SAFETY: 两个方法的签名都是 `- (BOOL)xxx`，和这里的函数一致。
        unsafe {
            builder.add_method(
                sel!(canBecomeKeyWindow),
                can_become_key as extern "C-unwind" fn(_, _) -> _,
            );
            builder.add_method(
                sel!(canBecomeMainWindow),
                never as extern "C-unwind" fn(_, _) -> _,
            );
            // SAFETY: 签名是 `- (NSRect)constrainFrameRect:(NSRect)rect toScreen:(NSScreen *)screen`。
            builder.add_method(
                sel!(constrainFrameRect:toScreen:),
                unconstrained as extern "C-unwind" fn(_, _, _, _) -> _,
            );
        }
        Some(builder.register())
    })
}

const FOCUSABLE: &CStr = c"focusable";

/// 无边框窗口默认当不了键盘焦点窗口，遮罩和面板要收键盘。和 tao 一样听 `focusable` 的。
/// 浮层想摆哪就摆哪。系统默认会把窗口往下推、不让顶边越过菜单栏（连程序里 `setFrame` 也拦）；
/// 划词面板的窗口顶上有一截看不见的预留区，被这么一拦，面板挪到离屏幕顶还有一截的地方就上不去了，
/// 预留区多高就卡在多高（每次弹出的位置不同、预留区不一样高，卡的位置也就不一样）。
extern "C-unwind" fn unconstrained(
    _this: &AnyObject,
    _: Sel,
    rect: CGRect,
    _screen: *mut AnyObject,
) -> CGRect {
    rect
}

extern "C-unwind" fn can_become_key(this: &AnyObject, _: Sel) -> Bool {
    match this.class().instance_variable(FOCUSABLE) {
        // SAFETY: 这个成员变量是上面按 Bool 类型声明的。
        Some(ivar) => unsafe { *ivar.load::<Bool>(this) },
        None => Bool::YES,
    }
}

extern "C-unwind" fn never(_: &AnyObject, _: Sel) -> Bool {
    Bool::NO
}

thread_local! {
    /// 本线程（主线程）下一次分配 tao 窗口时改成分配面板
    static PANEL_NEXT: Cell<bool> = const { Cell::new(false) };
}

type AllocFn = unsafe extern "C-unwind" fn(&AnyClass, Sel) -> *mut AnyObject;
/// `NSWindow` 原来的（从 NSObject 继承来的）`+alloc`
static ORIGINAL_ALLOC: OnceLock<AllocFn> = OnceLock::new();

extern "C-unwind" fn alloc_window(class: &AnyClass, sel: Sel) -> *mut AnyObject {
    // 钩子装在 NSWindow 上，所有窗口类都会走到这里，只换 tao 的窗口
    let class = if PANEL_NEXT.get() && class.name().to_bytes() == b"TaoWindow" {
        PANEL_NEXT.set(false);
        panel_class().unwrap_or(class)
    } else {
        class
    };
    match ORIGINAL_ALLOC.get() {
        // SAFETY: 原实现就是 `+[NSObject alloc]`，按传进去的类分配对象。
        Some(original) => unsafe { original(class, sel) },
        None => std::ptr::null_mut(),
    }
}

/// 给 `NSWindow` 装上 `+alloc`（只在主线程调用）。不直接装在 tao 的窗口类 `TaoWindow` 上：
/// 那个类要等 tao 建过第一个窗口才存在，而主窗口现在是用到时才建，启动时第一个建的就是截图遮罩，
/// 轮到它时还没有这个类，它就建不成面板了（热键截图后要点一下遮罩才能拖）。
/// NSWindow 自己没有 `+alloc`，加上去不会盖掉别的实现，子类都会走到这里。
fn alloc_hook_installed() -> bool {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    if INSTALLED.get().is_some() {
        return true;
    }
    let window = NSWindow::class();
    let (Some(method), Some(_)) = (window.class_method(sel!(alloc)), panel_class()) else {
        return false;
    };
    // SAFETY: `+alloc` 的签名就是 AllocFn；类方法加在元类上，签名串沿用原方法的。
    let added = unsafe {
        let original: AllocFn = std::mem::transmute::<Imp, AllocFn>(method.implementation());
        let _ = ORIGINAL_ALLOC.set(original);
        let hook: Imp = std::mem::transmute::<AllocFn, Imp>(alloc_window);
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(window.metaclass()).cast_mut(),
            sel!(alloc),
            hook,
            objc2::ffi::method_getTypeEncoding(method),
        )
        .as_bool()
    };
    if added {
        let _ = INSTALLED.set(());
    }
    added
}

fn with_window<R: Send>(
    window: &WebviewWindow,
    f: impl FnOnce(&NSWindow, MainThreadMarker) -> R + Send,
) -> Option<R> {
    let window = window.clone();
    on_main(move |mtm| ns_window(&window, mtm).map(|ns| f(&ns, mtm)))
}

pub fn native_handle(window: &WebviewWindow) -> AppResult<u64> {
    with_window(window, |ns, _| {
        encode_handle(own_pid(), ns.windowNumber() as u32)
    })
    .ok_or_else(|| AppError::msg("窗口已关闭"))
}

/// 句柄 → 本进程的 NSWindow。
pub fn window_of_handle(handle: u64, mtm: MainThreadMarker) -> Option<Retained<NSWindow>> {
    NSApplication::sharedApplication(mtm)
        .windowWithWindowNumber(super::util::handle_window(handle) as isize)
}

/// 建一个浮层窗口：能浮在别的程序（包括全屏的）上面，拿键盘焦点时不把应用切到前台。
pub fn build_floating(
    builder: WebviewWindowBuilder<'_, tauri::Wry, AppHandle>,
    kind: FloatingKind,
) -> AppResult<WebviewWindow> {
    // 建窗在主线程上是同步完成的，标记只对紧接着的这一次分配有效
    let armed = MainThreadMarker::new().is_some() && alloc_hook_installed();
    PANEL_NEXT.set(armed);
    // 浮层不是焦点窗口时点它，第一下就算数（系统默认把第一下拿去激活窗口，不交给页面）
    let built = builder.accept_first_mouse(true).build();
    PANEL_NEXT.set(false);
    let window = built?;

    let label = window.label().to_string();
    with_window(&window, move |ns, _| {
        if is_panel(ns) {
            ns.setStyleMask(ns.styleMask() | NSWindowStyleMask::NonactivatingPanel);
            ns.setHidesOnDeactivate(false);
            tracing::debug!(label, "浮层已建成面板");
        } else {
            tracing::warn!(label, "浮层没能建成面板，收键盘时会把应用切到前台");
        }
        ns.setAnimationBehavior(NSWindowAnimationBehavior::None);
        let mut behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle;
        match kind {
            FloatingKind::Overlay => {
                behavior |= NSWindowCollectionBehavior::Stationary;
                ns.setLevel(OVERLAY_LEVEL);
            }
            FloatingKind::Panel => ns.setLevel(PANEL_LEVEL),
        }
        ns.setCollectionBehavior(behavior);
    });
    Ok(window)
}

/// 窗口上有属性监听时对象的类是 KVO 的动态子类，所以要问"是不是这个类或它的子类"，不能比类名。
fn is_panel(ns: &NSWindow) -> bool {
    panel_class().is_some_and(|class| ns.isKindOfClass(class))
}

/// 窗口的位置（左上角，全局点坐标）和它所在那块屏的可用区域。
/// WKWebView 的 `window.screenX / screenY` 在窗口被程序挪过之后不更新，`screen.availLeft` 也没有，页面读不准。
pub fn window_placement(window: &WebviewWindow) -> Option<WindowPlacement> {
    with_window(window, |ns, _| {
        let frame = geometry::flip(ns.frame());
        let work = ns
            .screen()
            .map(|s| geometry::flip(s.visibleFrame()))
            .unwrap_or(frame);
        WindowPlacement {
            x: frame.origin.x,
            y: frame.origin.y,
            width: frame.size.width,
            height: frame.size.height,
            work_x: work.origin.x,
            work_y: work.origin.y,
            work_width: work.size.width,
            work_height: work.size.height,
        }
    })
}

thread_local! {
    /// 正在跟着鼠标改窗口大小的那个定时器
    static RESIZE_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
}

/// 跟着鼠标改窗口大小 / 挪窗口，直到左键松开。记下按下时的外框和鼠标位置，定时看鼠标挪了多少、
/// 把对应的边（或者整个窗口）跟过去。
///
/// - 改大小：tao 的 `drag_resize_window` 在 macOS 上没实现，无边框的面板系统也不给拖边。
/// - 挪：系统自己的拖动不让窗口顶边越过菜单栏。划词面板的窗口顶上有一截看不见的预留区（`top_inset`），
///   系统拦的是它，于是面板拖到半屏高就上不去了。自己挪的话，让面板本身停在屏幕顶、预留区伸到屏幕外面。
pub fn start_resize_drag(
    window: &WebviewWindow,
    direction: &str,
    min: (f64, f64),
    top_inset: f64,
) -> bool {
    let moving = direction == "Move";
    let (west, east) = (direction.contains("West"), direction.contains("East"));
    let (north, south) = (direction.contains("North"), direction.contains("South"));
    with_window(window, move |ns, _| {
        if let Some(old) = RESIZE_TIMER.take() {
            old.invalidate();
        }
        let start = ns.frame();
        let from = NSEvent::mouseLocation();
        let (min_w, min_h) = (min.0.max(80.0), min.1.max(60.0));
        let target = ns.windowNumber();
        let tick = RcBlock::new(move |_: NonNull<NSTimer>| {
            // SAFETY: 定时器挂在主线程的运行循环上，回调在主线程。
            let mtm = unsafe { MainThreadMarker::new_unchecked() };
            let window = NSApplication::sharedApplication(mtm).windowWithWindowNumber(target);
            let held = NSEvent::pressedMouseButtons() & 1 != 0;
            let Some(ns) = window.filter(|_| held) else {
                if let Some(timer) = RESIZE_TIMER.take() {
                    timer.invalidate();
                }
                return;
            };
            let mouse = NSEvent::mouseLocation();
            let (dx, dy) = (mouse.x - from.x, mouse.y - from.y);
            // 屏幕坐标 y 向上：外框的 origin 是左下角
            let (mut x, mut y) = (start.origin.x, start.origin.y);
            let (mut w, mut h) = (start.size.width, start.size.height);
            if east {
                w = (start.size.width + dx).max(min_w);
            }
            if west {
                w = (start.size.width - dx).max(min_w);
                x = start.origin.x + start.size.width - w;
            }
            if north {
                h = (start.size.height + dy).max(min_h);
            }
            if south {
                h = (start.size.height - dy).max(min_h);
                y = start.origin.y + start.size.height - h;
            }
            if moving {
                x = start.origin.x + dx;
                y = start.origin.y + dy;
                // 面板本身（外框去掉顶上那一截）不超出这块屏可用区域的顶
                if let Some(screen) = ns.screen() {
                    let visible = screen.visibleFrame();
                    let top = visible.origin.y + visible.size.height;
                    y = y.min(top + top_inset - h);
                }
            }
            ns.setFrame_display(geometry::rect(x, y, w, h), true);
        });
        // SAFETY: 回调只碰主线程的数据。
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 120.0, true, &tick)
        };
        RESIZE_TIMER.set(Some(timer));
    });
    true
}

/// 鼠标是不是在窗口上。往外多算一圈：窗口边上拖着改大小的那一圈在窗口外沿。
pub fn cursor_in_window(window: &WebviewWindow) -> bool {
    with_window(window, |ns, _| {
        let (frame, mouse) = (ns.frame(), NSEvent::mouseLocation());
        const EDGE: f64 = 6.0;
        mouse.x >= frame.origin.x - EDGE
            && mouse.x <= frame.origin.x + frame.size.width + EDGE
            && mouse.y >= frame.origin.y - EDGE
            && mouse.y <= frame.origin.y + frame.size.height + EDGE
    })
    .unwrap_or(true)
}

/// 盖住程序坞时面板离屏幕底边留的缝（逻辑像素），和不盖时离程序坞的距离一样。
pub const OVER_DOCK_GAP: f64 = 8.0;

/// 截图遮罩显示着的时候让抓屏看得到（远程控制、屏幕共享的对面才看得到选区和工具条），收起时排除。
/// 我们自己抓屏是在遮罩显示之前，不会把它拍进去；长截图、录 GIF 期间上层会另外排除。
pub fn set_overlay_capturable(window: &WebviewWindow, visible: bool) {
    set_exclude_from_capture(window, !visible);
}

/// 见 `platform::park_overlay`。留在原来那块屏的左上角，缩成 1×1 点，稍等再藏。
/// 先缩后藏：页面要按小尺寸画过一帧，WebKit 才放掉整屏大小的图层；藏着的窗口不画，
/// 直接藏起来再缩的话，那几块缓冲有时一直留着（实测 5K 屏的遮罩截完图停在 230MB）。
/// 1×1 的透明窗口看不见，多留这一会儿没关系。
///
/// 稍后那一下"藏"认的是这次收起的编号，不看窗口大小：以前看"还是不是 1×1"，收起后紧跟着的屏幕参数变化
/// （遮罩一藏菜单栏回来了）会把遮罩重新铺回整屏，这一下就不藏了 —— 结果是一张没有截图会话的遮罩
/// 带着上次的暗色蒙版留在屏幕上，点哪儿、按 Esc 都没反应。真要再截图时 `unpark_overlay` 作废这次收起。
pub fn park_overlay(window: &WebviewWindow) {
    let generation = PARK_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let shrink = |ns: &NSWindow| {
        let mut frame = ns.frame();
        if frame.size.width <= 1.0 && frame.size.height <= 1.0 {
            return;
        }
        frame.origin.y += frame.size.height - 1.0;
        frame.size = objc2_foundation::NSSize::new(1.0, 1.0);
        ns.setFrame_display(frame, false);
    };
    with_window(window, move |ns, _| {
        // 刚摆过的窗口下一轮还会按整屏再摆一次（见 `place_window`），不撤掉的话这里白缩
        PENDING_FRAME.with_borrow_mut(|pending| pending.remove(&ns.windowNumber()));
        PARKED.with_borrow_mut(|parked| parked.insert(ns.windowNumber(), generation));
        // 先一下子变成全透明再缩：直接缩的话，系统会把遮罩上一帧的暗色画面往左上角缩过去，
        // 看着像程序在退出（按 Esc 取消截图时最明显）。下次截图 `unpark_overlay` 再恢复
        ns.setAlphaValue(0.0);
        shrink(ns);
    });
    let window = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        with_window(&window, move |ns, _| {
            // 这中间又开始截图了（unpark 过）就别藏
            let current = PARKED.with_borrow(|parked| parked.get(&ns.windowNumber()).copied());
            if current == Some(generation) {
                shrink(ns);
                ns.orderOut(None);
            }
        });
    });
}

/// 遮罩要拿来截图了：作废之前的收起（别让稍后那一下"藏"把正在用的遮罩藏掉）
pub fn unpark_overlay(window: &WebviewWindow) {
    with_window(window, |ns, _| {
        PARKED.with_borrow_mut(|parked| parked.remove(&ns.windowNumber()));
        ns.setAlphaValue(1.0);
    });
}

/// 浮层盖不盖在程序坞上面：程序坞的窗口层级比普通浮层高，要盖住它得再往上提一档。
pub fn set_above_dock(window: &WebviewWindow, above: bool) {
    with_window(window, move |ns, _| {
        ns.setLevel(if above { ABOVE_DOCK_LEVEL } else { PANEL_LEVEL });
    });
}

/// 浮层拿键盘焦点时应用并不在前台（系统的"前台窗口"还是别的程序的），所以看的是它是不是焦点窗口。
pub fn is_foreground(window: &WebviewWindow) -> bool {
    with_window(window, |ns, _| ns.isKeyWindow()).unwrap_or(false)
}

/// 把键盘焦点交给窗口。面板不激活应用；普通窗口照常把应用切到前台。
pub fn take_focus(window: &WebviewWindow) -> AppResult<()> {
    let label = window.label().to_string();
    let panel = with_window(window, move |ns, mtm| {
        let panel = is_panel(ns);
        if panel {
            ns.makeKeyAndOrderFront(None);
            let app_active = NSApplication::sharedApplication(mtm).isActive();
            if ns.isKeyWindow() {
                tracing::debug!(label, app_active, "浮层拿到键盘焦点");
            } else {
                tracing::warn!(label, app_active, "浮层没拿到键盘焦点，稍后再要一次");
                // 刚点完划词按钮、别的程序正在收鼠标事件时，系统有时不给；等这一下过去再要
                let again = window.clone();
                super::util::on_main_async(move |mtm| {
                    if let Some(ns) = ns_window(&again, mtm) {
                        if ns.isVisible() && !ns.isKeyWindow() {
                            ns.makeKeyAndOrderFront(None);
                        }
                    }
                });
            }
        }
        panel
    })
    .ok_or_else(|| AppError::msg("窗口已关闭"))?;
    if !panel {
        window.set_focus()?;
    }
    Ok(())
}

pub fn set_exclude_from_capture(window: &WebviewWindow, exclude: bool) {
    // 调试版量动画帧数时要录得到窗口
    #[cfg(debug_assertions)]
    let exclude = exclude && std::env::var_os("CHENOCR_CAPTURABLE").is_none();
    with_window(window, move |ns, _| {
        ns.setSharingType(if exclude {
            NSWindowSharingType::None
        } else {
            NSWindowSharingType::ReadOnly
        });
    });
}

/// 点它、显示它都不抢键盘焦点：面板只在里面有输入框需要时才成为焦点窗口。
/// 悬浮按钮上的点击另由划词监听吞掉（`selection_hook`）。
pub fn set_no_activate(window: &WebviewWindow) {
    with_window(window, |ns, _| {
        if is_panel(ns) {
            // SAFETY: 已确认对象的类是 NSPanel 的子类。
            let panel: &NSPanel = unsafe { &*std::ptr::from_ref(ns).cast() };
            panel.setBecomesKeyOnlyIfNeeded(true);
        }
    });
}

/// 系统圆角、窗口裁剪都是 Windows 的做法；macOS 上面板的圆角由毛玻璃背板自己裁（见 `set_backdrop`）。
pub fn set_rounded(_window: &WebviewWindow, _rounded: bool) {}

pub fn set_round_region(_window: &WebviewWindow, _radius: u32) {}

// ───────────────────────── 浮动面板的毛玻璃背板 ─────────────────────────
//
// 面板窗口本身全透明，毛玻璃是垫在网页下面的一块 NSVisualEffectView。圆角半径用户可调；面板在窗口里
// 展开 / 收起时背板只铺窗口的一部分，还要跟着页面一起做动画 —— Tauri 的 `set_effects` 建的那块视图
// 永远铺满窗口，所以这块视图自己管。

/// 背板视图的标识，靠它在内容视图的子视图里把背板找出来
const BACKDROP_ID: &str = "DatoOcrBackdrop";

/// 系统有没有液态玻璃（macOS 26 起）。有就用液态玻璃，没有（老系统）就退回经典毛玻璃（NSVisualEffectView），
/// 设置里不再让用户选样式
pub fn liquid_glass_available() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| AnyClass::get(c"NSGlassEffectView").is_some())
}

fn liquid() -> bool {
    liquid_glass_available()
}

/// 老系统（没有液态玻璃）退回用的系统材质。在同一张彩色背景上比过：弹出框（Popover，以前用的）在浅色下发灰、
/// 深色下发闷，HUD 浅色下也是灰的，全屏界面（FullScreenUI）深浅两种外观都透得出鲜亮的颜色、磨砂感也足。
/// 调试版可以用 `CHENOCR_GLASS_MATERIAL=数字` 换着看
fn classic_material() -> NSVisualEffectMaterial {
    #[cfg(debug_assertions)]
    if let Some(n) = std::env::var("CHENOCR_GLASS_MATERIAL").ok().and_then(|v| v.parse::<isize>().ok()) {
        return NSVisualEffectMaterial(n);
    }
    NSVisualEffectMaterial::FullScreenUI
}

/// 液态玻璃只用磨砂那一档（Regular）：背后整片模糊，面板上的字最清楚，和 Paste 一样（2026-11 在同一块桌面上
/// 取色对过，几乎一样）。透亮那一档（Clear，程序坞那种）试过，背后是大块文字时面板上的字不好认，不用
const LIQUID_STYLE: NSGlassEffectViewStyle = NSGlassEffectViewStyle::Regular;

fn find_backdrop(content: &NSView) -> Option<Retained<NSView>> {
    let id = NSString::from_str(BACKDROP_ID);
    content
        .subviews()
        .iter()
        .find(|view| view.identifier().is_some_and(|i| i.isEqualToString(&id)))
}

/// 先问系统有没有这个类：objc2 的 `downcast_ref` 会先取 `NSGlassEffectView::class()`，类不存在（macOS 26
/// 以前）时直接 panic，release 是 abort，老系统上一挂毛玻璃就崩
fn is_liquid(view: &NSView) -> bool {
    liquid_glass_available() && view.downcast_ref::<NSGlassEffectView>().is_some()
}

fn fill_mask() -> NSAutoresizingMaskOptions {
    NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable
}

/// 毛玻璃背板：`Some(半径)`（物理像素）挂上或者更新半径，`None` 去掉。
/// 样式（液态玻璃 / 经典毛玻璃）换了的话，旧的拆掉按原来的位置换一块新的。
pub fn set_backdrop(window: &WebviewWindow, radius: Option<u32>) -> bool {
    let want_liquid = liquid();
    with_window(window, move |ns, mtm| {
        let Some(content) = ns.contentView() else {
            return false;
        };
        let mut existing = find_backdrop(&content);
        let Some(radius) = radius else {
            if let Some(view) = existing {
                view.removeFromSuperview();
            }
            return true;
        };
        // 样式换了：记下旧背板的位置和伸缩方式，拆掉
        let mut keep = None;
        if let Some(view) = existing.take_if(|v| is_liquid(v) != want_liquid) {
            keep = Some((view.frame(), view.autoresizingMask()));
            view.removeFromSuperview();
        }
        let points = f64::from(radius) / ns.backingScaleFactor().max(1.0);
        let view: Retained<NSView> = match existing {
            Some(view) => view,
            None => {
                let (frame, mask) = keep.unwrap_or((content.bounds(), fill_mask()));
                let view: Retained<NSView> = if want_liquid {
                    let glass = NSGlassEffectView::initWithFrame(mtm.alloc(), frame);
                    glass.setStyle(LIQUID_STYLE);
                    Retained::into_super(glass)
                } else {
                    let vev = NSVisualEffectView::initWithFrame(mtm.alloc(), frame);
                    vev.setMaterial(classic_material());
                    vev.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
                    // 面板不是应用的主窗口，跟着窗口激活状态走的话材质一直是"没激活"的灰
                    vev.setState(NSVisualEffectState::Active);
                    Retained::into_super(vev)
                };
                view.setIdentifier(Some(&NSString::from_str(BACKDROP_ID)));
                view.setAutoresizingMask(mask);
                view.setWantsLayer(true);
                content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
                view
            }
        };
        // 同 `is_liquid`：老系统上不能碰 NSGlassEffectView 的类
        if let Some(glass) = liquid_glass_available()
            .then(|| view.downcast_ref::<NSGlassEffectView>())
            .flatten()
        {
            // 液态玻璃自己按半径画圆角、边缘折射和高光，不用蒙版
            glass.setCornerRadius(points);
            // 但它背后的模糊仍按整块矩形取，圆角外面那一小块会被糊上一层浅灰（浅色背景上看得出一个方角的影子，
            // Paste 也有）。再让图层按同样的圆角把自己裁一刀，模糊就只留在圆角里面
            if let Some(layer) = glass.layer() {
                layer.setCornerRadius(points);
                layer.setMasksToBounds(true);
            }
        } else if let Some(vev) = view.downcast_ref::<NSVisualEffectView>() {
            if let Some(layer) = vev.layer() {
                layer.setCornerRadius(points);
                layer.setMasksToBounds(true);
            }
            // 光靠图层圆角裁不干净：窗口背后的模糊是窗口服务器画的，它按视图的矩形来，四个角上会留下一点方角的
            // 影子（浅色背景上看得出来）。系统给的办法是蒙版图：一张能拉伸的圆角矩形，模糊只画在它盖住的地方
            vev.setMaskImage(rounded_mask(points).as_deref());
        }
        true
    })
    .unwrap_or(false)
}

/// 圆角矩形蒙版：四个角各留一个圆角那么大，中间那一格拉伸，多大的视图都能用。半径为 0 = 不要蒙版。
fn rounded_mask(radius: f64) -> Option<Retained<NSImage>> {
    if radius < 0.5 {
        return None;
    }
    let side = radius * 2.0 + 1.0;
    let draw = RcBlock::new(move |rect: objc2_foundation::NSRect| -> Bool {
        NSColor::blackColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius).fill();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        objc2_foundation::NSSize::new(side, side),
        false,
        &draw,
    );
    image.setCapInsets(objc2_foundation::NSEdgeInsets {
        top: radius,
        left: radius,
        bottom: radius,
        right: radius,
    });
    image.setResizingMode(NSImageResizingMode::Stretch);
    Some(image)
}

/// 窗口大小变了：背板一般靠自动布局跟着变（见 `set_backdrop_rect`）。再兜一层底：背板要是比窗口还大，
/// 裁回窗口里面 —— 背板伸出窗口的话，伸出去的那截连同它的圆角被窗口边切掉，面板的角就成了方的。
pub fn resize_backdrop(window: &WebviewWindow) -> bool {
    with_window(window, |ns, _| {
        let Some(content) = ns.contentView() else {
            return;
        };
        let Some(view) = find_backdrop(&content) else {
            return;
        };
        let bounds = content.bounds();
        let frame = view.frame();
        let x0 = frame.origin.x.max(bounds.origin.x);
        let y0 = frame.origin.y.max(bounds.origin.y);
        let x1 = (frame.origin.x + frame.size.width).min(bounds.origin.x + bounds.size.width);
        let y1 = (frame.origin.y + frame.size.height).min(bounds.origin.y + bounds.size.height);
        if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
            return;
        }
        let fitted = geometry::rect(x0, y0, x1 - x0, y1 - y0);
        if fitted != frame {
            tracing::debug!(label = window.label(), "毛玻璃背板比窗口大，裁回窗口里");
            view.setFrame(fitted);
        }
    });
    true
}

/// 背板淡出 / 淡入（`ms` = 0 立刻）。背板是挂在窗口里的原生视图，页面自己滑走、淡掉时它不跟着动：
/// 剪贴板卡片拖出面板时页面滑下去让开，背板不淡掉的话就剩一块空玻璃留在原地；截图前藏玻璃也走这里
pub fn fade_backdrop(window: &WebviewWindow, visible: bool, ms: u32) {
    let alpha = if visible { 1.0 } else { 0.0 };
    let _ = with_window(window, move |ns, _| {
        let Some(view) = ns.contentView().and_then(|c| find_backdrop(&c)) else {
            return;
        };
        if ms == 0 {
            view.setAlphaValue(alpha);
            return;
        }
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(f64::from(ms) / 1000.0);
        view.animator().setAlphaValue(alpha);
        NSAnimationContext::endGrouping();
    });
}

/// 背板底边离窗口底边还有多远（点）。`y` 是已经换成视图坐标的原点
fn y_px_bottom(y: f64, h: f64, flipped: bool, height: f64) -> f64 {
    if flipped {
        height - (y + h)
    } else {
        y
    }
}

/// 背板只铺在窗口里的一块（物理像素 x, y, w, h，原点在窗口左上角），`ms` > 0 时用和页面一样的
/// 缓动曲线动画过去；`None` = 恢复铺满整个窗口。
pub fn set_backdrop_rect(window: &WebviewWindow, rect: Option<(f32, f32, f32, f32)>, ms: u32) {
    with_window(window, move |ns, _| {
        let Some(content) = ns.contentView() else {
            return;
        };
        let Some(view) = find_backdrop(&content) else {
            return;
        };
        let bounds = content.bounds();
        let flipped = content.isFlipped();
        let (frame, mask) = match rect {
            Some((x, y, w, h)) => {
                let s = ns.backingScaleFactor().max(1.0);
                let (x, y) = (f64::from(x) / s, f64::from(y) / s);
                let (w, h) = ((f64::from(w) / s).max(1.0), (f64::from(h) / s).max(1.0));
                // 视图的原点默认在左下角
                let y = if flipped {
                    y
                } else {
                    bounds.size.height - y - h
                };
                // 窗口变大小时这一块离窗口左上角的距离不变；一直铺到窗口底边 / 右边的，跟着窗口一起伸缩
                // （面板顶上有预留时就是这样：背板从预留下面一直铺到窗口底）。别的情况大小不变，范围由页面管
                let to_bottom = y_px_bottom(y, h, flipped, bounds.size.height).abs() < 0.5;
                let to_right = (x + w - bounds.size.width).abs() < 0.5;
                let vertical = if to_bottom {
                    NSAutoresizingMaskOptions::ViewHeightSizable
                } else if flipped {
                    NSAutoresizingMaskOptions::ViewMaxYMargin
                } else {
                    NSAutoresizingMaskOptions::ViewMinYMargin
                };
                let horizontal = if to_right && x < 0.5 {
                    NSAutoresizingMaskOptions::ViewWidthSizable
                } else {
                    NSAutoresizingMaskOptions::ViewMaxXMargin
                };
                (geometry::rect(x, y, w, h), horizontal | vertical)
            }
            None => (bounds, fill_mask()),
        };
        view.setAutoresizingMask(mask);
        if ms == 0 {
            if let Some(layer) = view.layer() {
                layer.removeAllAnimations();
            }
            view.setFrame(frame);
            return;
        }
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(f64::from(ms) / 1000.0);
        // 和页面里的 cubic-bezier(0.32, 0.72, 0, 1) 一样
        ctx.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(
            0.32, 0.72, 0.0, 1.0,
        )));
        view.animator().setFrame(frame);
        NSAnimationContext::endGrouping();
    });
}

// ───────────────────────── 窗口只留一块 ─────────────────────────
//
// macOS 没有"窗口区域"。窗口本来就是全透明的，留出来的那一截页面不画东西、背板也不铺，看不见；
// 要补的只有"点击穿过去"。做法：盯着鼠标 —— 鼠标在窗口里但不在保留的那一块上，就让整个窗口
// 不收鼠标事件，回到那一块上再恢复。

/// 保留的那一块：离窗口左上角的距离 + 大小（点）
type Region = (f64, f64, f64, f64);

thread_local! {
    /// 窗口号 → 保留的那一块
    static REGIONS: RefCell<HashMap<isize, Region>> = RefCell::new(HashMap::new());
    static REGION_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    /// 连续多少拍没有一个带区域的窗口是显示着的
    static REGION_IDLE: Cell<u32> = const { Cell::new(0) };
}

const REGION_INTERVAL: f64 = 1.0 / 30.0;
/// 带区域的窗口都藏起来这么多拍之后停表；下次设区域（面板每次弹出都会设）再开
const REGION_IDLE_TICKS: u32 = 60;

/// 把窗口限制在一个矩形里（物理像素，相对窗口左上角）：外面的部分点击直接穿过去。`None` = 整个窗口。
pub fn set_rect_region(window: &WebviewWindow, rect: Option<(i32, i32, i32, i32)>) {
    with_window(window, move |ns, mtm| {
        let number = ns.windowNumber();
        match rect {
            Some((x, y, w, h)) => {
                let s = ns.backingScaleFactor().max(1.0);
                let region = (
                    f64::from(x) / s,
                    f64::from(y) / s,
                    f64::from(w) / s,
                    f64::from(h) / s,
                );
                REGIONS.with_borrow_mut(|r| r.insert(number, region));
                REGION_IDLE.set(0);
                watch_regions();
                region_tick(mtm);
            }
            None => {
                if REGIONS.with_borrow_mut(|r| r.remove(&number)).is_some() {
                    ns.setIgnoresMouseEvents(false);
                }
            }
        }
    });
}

/// 窗口当前只保留的那一块（点，相对窗口左上角）；没限制 = `None`。主线程上调用
pub(crate) fn region_of(number: isize) -> Option<Region> {
    REGIONS.with_borrow(|r| r.get(&number).copied())
}

fn watch_regions() {
    if REGION_TIMER.with_borrow(Option::is_some) {
        return;
    }
    let tick = RcBlock::new(|_: NonNull<NSTimer>| {
        // SAFETY: 定时器挂在主线程的运行循环上，回调在主线程。
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        if !region_tick(mtm) {
            if let Some(timer) = REGION_TIMER.take() {
                timer.invalidate();
            }
        }
    });
    // SAFETY: 回调只碰主线程的数据。
    let timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(REGION_INTERVAL, true, &tick)
    };
    REGION_TIMER.set(Some(timer));
}

/// 按鼠标位置更新每个带区域的窗口收不收鼠标事件。返回 false = 没什么可盯的了，可以停表。
fn region_tick(mtm: MainThreadMarker) -> bool {
    let mouse = NSEvent::mouseLocation();
    // 按着鼠标（拖窗口、拖边改大小）的时候不动，免得把正在进行的拖动掐断
    let dragging = NSEvent::pressedMouseButtons() != 0;
    let app = NSApplication::sharedApplication(mtm);
    let mut visible = false;
    let watching = REGIONS.with_borrow_mut(|regions| {
        regions.retain(|&number, &mut (x, y, w, h)| {
            let Some(ns) = app.windowWithWindowNumber(number) else {
                return false;
            };
            if !ns.isVisible() {
                return true;
            }
            visible = true;
            if dragging {
                return true;
            }
            let frame = ns.frame();
            let inside = |left: f64, bottom: f64, w: f64, h: f64| {
                mouse.x >= left && mouse.x < left + w && mouse.y >= bottom && mouse.y < bottom + h
            };
            let in_window = inside(
                frame.origin.x,
                frame.origin.y,
                frame.size.width,
                frame.size.height,
            );
            // 屏幕坐标的原点在左下角
            let top = frame.origin.y + frame.size.height;
            let in_region = inside(frame.origin.x + x, top - y - h, w, h);
            let ignore = in_window && !in_region;
            if ns.ignoresMouseEvents() != ignore {
                ns.setIgnoresMouseEvents(ignore);
            }
            true
        });
        !regions.is_empty()
    });
    let idle = if visible { 0 } else { REGION_IDLE.get() + 1 };
    REGION_IDLE.set(idle);
    watching && idle < REGION_IDLE_TICKS
}

thread_local! {
    /// 刚建好的窗口：下一轮事件循环还要再摆一次的位置（见 `place_window`）
    static PENDING_FRAME: RefCell<HashMap<isize, CGRect>> = RefCell::new(HashMap::new());
    /// 收起中的遮罩（窗口号 → 这次收起的编号），见 `park_overlay`
    static PARKED: RefCell<HashMap<isize, u64>> = RefCell::new(HashMap::new());
}

/// 遮罩收起的编号（每收一次加一）
static PARK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 外框左上角 + 内容区大小（全局点坐标）→ 系统要的窗口外框。
fn frame_for(ns: &NSWindow, points: CGRect) -> CGRect {
    let content = geometry::flip(points);
    let frame = ns.frameRectForContentRect(content);
    // 标题栏叠在内容上的窗口，内容区就是整个外框；按左上角对齐
    geometry::rect(
        frame.origin.x,
        content.origin.y + content.size.height - frame.size.height,
        frame.size.width,
        frame.size.height,
    )
}

/// 面板的滑入滑出在 macOS 上是挪窗口本身：毛玻璃背板是窗口的一部分，页面里的动画带不动它。
pub fn slides_windows(_glass: bool) -> bool {
    true
}

/// 滑入前 / 滑出后待在屏幕底边下面。
pub fn slide_start(rect: PhysicalRect, monitor: &crate::platform::MonitorInfo) -> PhysicalRect {
    PhysicalRect::new(rect.x, monitor.bounds.bottom(), rect.width, rect.height)
}

/// 把窗口从现在的位置滑到 `to`（屏幕物理像素）。
pub fn slide_window(window: &WebviewWindow, to: PhysicalRect, ms: u32) {
    let points = geometry::rect_to_points(to);
    with_window(window, move |ns, _| {
        let frame = frame_for(ns, points);
        NSAnimationContext::beginGrouping();
        let ctx = NSAnimationContext::currentContext();
        ctx.setDuration(f64::from(ms) / 1000.0);
        // 和页面里面板用的缓动（--cn-ease-sheet）一样
        ctx.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(
            0.32, 0.72, 0.0, 1.0,
        )));
        ns.animator().setFrame_display(frame, true);
        NSAnimationContext::endGrouping();
    });
}

/// 应用里选了浅色 / 深色时，原生层（毛玻璃材质、菜单）也得是那个外观，不然系统是深色、应用选了浅色，
/// 毛玻璃还是深色的，上面压着浅色主题的深色字，看不清。选"跟随系统"就交还给系统。
pub fn apply_theme(app: &AppHandle, theme: &str) {
    app.set_theme(match theme {
        "light" => Some(tauri::Theme::Light),
        "dark" => Some(tauri::Theme::Dark),
        _ => None,
    });
}

/// `points`：外框左上角 + 内容区大小，全局点坐标。
fn set_frame(ns: &NSWindow, points: CGRect) {
    // 还有一次没执行的"再摆一次"：让它摆到最新要的位置，别把这次的盖回去
    PENDING_FRAME.with_borrow_mut(|pending| {
        if let Some(slot) = pending.get_mut(&ns.windowNumber()) {
            *slot = points;
        }
    });
    ns.setFrame_display(frame_for(ns, points), true);
}

/// 一次同时改位置和大小（屏幕物理像素），同步生效。
/// Tauri 自己的 `set_position` / `set_size` 在 macOS 上是排到下一轮事件循环才执行的，
/// 紧跟着 `show()` 的话窗口会先在旧位置闪一下。
pub fn set_bounds(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> AppResult<()> {
    let points = geometry::rect_to_points(PhysicalRect::new(x, y, width, height));
    with_window(window, move |ns, _| set_frame(ns, points))
        .ok_or_else(|| AppError::msg("窗口已关闭"))
}

pub fn place_window(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> AppResult<()> {
    // 刚建好的窗口：tao 把建窗时给的位置排在下一轮事件循环才应用，会盖掉这里刚摆好的。
    // 上层给它的位置是按"物理 ÷ 本屏缩放"算的，在缩放不同的副屏上并不对，所以下一轮再摆一次
    // （这中间要是又有人挪了窗口，摆的是最新要的那个位置，见 `set_frame`）
    let points = geometry::rect_to_points(PhysicalRect::new(x, y, width, height));
    with_window(window, move |ns, _| {
        set_frame(ns, points);
        PENDING_FRAME.with_borrow_mut(|pending| pending.insert(ns.windowNumber(), points));
    })
    .ok_or_else(|| AppError::msg("窗口已关闭"))?;
    let window = window.clone();
    super::util::on_main_async(move |mtm| {
        let Some(ns) = ns_window(&window, mtm) else {
            return;
        };
        let latest = PENDING_FRAME.with_borrow_mut(|pending| pending.remove(&ns.windowNumber()));
        if let Some(points) = latest {
            set_frame(&ns, points);
        }
    });
    Ok(())
}

/// 同上，单位是逻辑像素（前端 `window.screenX` 那一套，在 macOS 上就是全局点坐标）。
pub fn set_bounds_logical(
    window: &WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> AppResult<()> {
    let points = geometry::rect(x, y, width.max(1.0), height.max(1.0));
    with_window(window, move |ns, _| set_frame(ns, points))
        .ok_or_else(|| AppError::msg("窗口已关闭"))
}

pub fn hide_window(window: &WebviewWindow) {
    with_window(window, |ns, _| ns.orderOut(None));
}

/// 显示在最前但不拿键盘焦点（toast、划词悬浮按钮）。
pub fn show_without_activate(window: &WebviewWindow) -> AppResult<()> {
    with_window(window, |ns, _| ns.orderFrontRegardless())
        .ok_or_else(|| AppError::msg("窗口已关闭"))
}

/// "正经窗口"（主窗口之外的识字、编辑、AI 窗口）的外框：用系统标题栏，红黄绿灯叠在页面上。
pub fn frame_window<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    builder
        .decorations(true)
        .title_bar_style(TitleBarStyle::Overlay)
        .hidden_title(true)
        // 页面自己画的标题栏高 44，红黄绿灯在里面垂直居中
        .traffic_light_position(LogicalPosition::new(16.0, 24.0))
}

/// 主窗口这类窗口的系统材质：侧边栏那种半透明模糊。
pub fn window_effects(glass: bool) -> Option<WindowEffectsConfig> {
    glass.then(|| {
        EffectsBuilder::new()
            .effect(Effect::Sidebar)
            .state(EffectState::FollowsWindowActiveState)
            .build()
    })
}

/// 结束窗口的网页进程（WKWebView 的私有方法 `_killWebContentProcess`，系统版本没有就返回 false）。
/// 网页卡在死循环里时，重新加载要先交给那个忙着的进程处理，排不上；直接结束进程最干脆，
/// 之后 WebKit 回调"网页进程没了"，`lib.rs` 那边接着重新加载。
pub fn kill_web_content(window: &WebviewWindow) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let result = window.with_webview(move |webview| {
        use objc2::msg_send;
        let wk = webview.inner().cast::<AnyObject>();
        let mut killed = false;
        if !wk.is_null() {
            // SAFETY: 在主线程上（with_webview 保证），视图是活的；私有方法先问过有没有再调。
            unsafe {
                // 先拿网页进程号直接结束（`_killWebContentProcess` 实测对卡在死循环里的进程不起作用，
                // 它是发消息让那个进程自己退，进程忙着排不上）
                let has_pid: bool = msg_send![wk, respondsToSelector: sel!(_webProcessIdentifier)];
                if has_pid {
                    let pid: i32 = msg_send![wk, _webProcessIdentifier];
                    if pid > 0 && pid != std::process::id() as i32 {
                        killed = kill(pid, SIGKILL) == 0;
                        tracing::info!(pid, killed, "结束卡死的网页进程");
                    }
                }
                if !killed {
                    let responds: bool = msg_send![wk, respondsToSelector: sel!(_killWebContentProcess)];
                    if responds {
                        let _: () = msg_send![wk, _killWebContentProcess];
                        killed = true;
                    }
                }
            }
        }
        let _ = tx.send(killed);
    });
    result.is_ok() && rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap_or(false)
}

/// 让这个窗口里的页面按屏幕的刷新率刷新（120Hz、165Hz）。
///
/// 系统的网页内核默认把页面的刷新压在 60 帧上下（"Prefer Page Rendering Updates near 60fps"，省电）：
/// 120Hz 的屏上是 60 帧，165Hz 的屏上是 55 帧。截图时拖选区框，鼠标指针是按屏幕刷新率走的，
/// 框却只有它一半、三分之一的帧率，看着就是"跟不上手、不顺滑"。
///
/// 这个开关没有公开的接口，只有内核自己的功能开关表（`+[WKPreferences _features]`）里有；找不到
/// （系统版本不带）就什么都不做，页面照旧 60 帧。
pub fn unlock_frame_rate(window: &WebviewWindow) {
    const FEATURE: &str = "PreferPageRenderingUpdatesNear60FPSEnabled";
    let label = window.label().to_string();
    let result = window.with_webview(move |webview| {
        use objc2::msg_send;
        use objc2_foundation::NSArray;
        let wk = webview.inner().cast::<AnyObject>();
        if wk.is_null() {
            return;
        }
        // SAFETY: 在主线程上（with_webview 保证），对象都是活的；每个私有方法先问过"有没有"再调。
        unsafe {
            let Some(prefs_class) = AnyClass::get(c"WKPreferences") else {
                return;
            };
            let responds: bool = msg_send![prefs_class, respondsToSelector: sel!(_features)];
            if !responds {
                return;
            }
            let config: *mut AnyObject = msg_send![wk, configuration];
            if config.is_null() {
                return;
            }
            let prefs: *mut AnyObject = msg_send![config, preferences];
            if prefs.is_null() {
                return;
            }
            let can_set: bool = msg_send![prefs, respondsToSelector: sel!(_setEnabled:forFeature:)];
            if !can_set {
                return;
            }
            let features: Option<Retained<NSArray<AnyObject>>> = msg_send![prefs_class, _features];
            let Some(features) = features else {
                return;
            };
            for feature in features.iter() {
                let key: Option<Retained<NSString>> = msg_send![&*feature, key];
                if key.is_some_and(|k| k.to_string() == FEATURE) {
                    let _: () = msg_send![prefs, _setEnabled: false, forFeature: &*feature];
                    tracing::debug!(%label, "页面刷新不再限制在 60 帧");
                    return;
                }
            }
            tracing::debug!(%label, "这个系统的网页内核没有 60 帧的开关，页面刷新率不变");
        }
    });
    if let Err(err) = result {
        tracing::debug!("拿不到网页视图，页面刷新率不变：{err}");
    }
}
