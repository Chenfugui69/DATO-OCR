//! 别的程序里正在打字的那个输入框（输入框旁边的验证码提示用，见 `crate::code_hint`）。
//!
//! 两半：
//! - **盯着焦点换没换**（[`watch`]）：一条自己跑运行循环的线程，只在最前面的那个程序上挂一个 AXObserver，
//!   换了程序就挪过去；不轮询，没有动静时一点事不做。只报"可能换了"，不问是什么。
//! - **问那个输入框**（[`focused`]、[`at`]……）：跨进程的同步调用，对方卡着就得等，所以每个对象都设了超时，
//!   而且只许在验证码提示自己的线程上调，不能在主线程上、也不能占划词的线程。
//!
//! 只要名字、位置和有几个字，不留里面写了什么。都要「辅助功能」权限。

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSNotification, NSNumber, NSObjectProtocol, NSString, NSURL};
use parking_lot::Mutex;

use super::elements::{self, TreeUser};
use super::ffi::{self, CFTypeRef};
use super::geometry::{self, Screen};
use super::hook::Monitors;
use super::util::{on_main, on_main_async, own_pid};
use super::window_enum;
use crate::error::{AppError, AppResult};
use crate::platform::fields::{Asked, Event, Field, FrontApp, Handler, Now, Page, Row};
use crate::platform::PhysicalRect;

type AXObserverRef = *mut c_void;
type AXObserverCallback =
    unsafe extern "C" fn(observer: AXObserverRef, element: CFTypeRef, notification: CFTypeRef, refcon: *mut c_void);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementCopyElementAtPosition(application: CFTypeRef, x: f32, y: f32, element: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(element: CFTypeRef, attribute: CFTypeRef, value: CFTypeRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFTypeRef,
        options: u32,
        values: *mut CFTypeRef,
    ) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn AXValueGetTypeID() -> usize;
    fn AXObserverCreate(pid: i32, callback: AXObserverCallback, observer: *mut AXObserverRef) -> i32;
    fn AXObserverAddNotification(
        observer: AXObserverRef,
        element: CFTypeRef,
        notification: CFTypeRef,
        refcon: *mut c_void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> ffi::CFRunLoopSourceRef;
}

#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
    schedule: *const c_void,
    cancel: *const c_void,
    perform: extern "C" fn(*mut c_void),
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> bool;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFURLGetTypeID() -> usize;
    fn CFRunLoopSourceCreate(
        allocator: *const c_void,
        order: isize,
        context: *mut SourceContext,
    ) -> ffi::CFRunLoopSourceRef;
    fn CFRunLoopSourceSignal(source: ffi::CFRunLoopSourceRef);
    fn CFRunLoopSourceInvalidate(source: ffi::CFRunLoopSourceRef);
    fn CFRunLoopRemoveSource(rl: ffi::CFRunLoopRef, source: ffi::CFRunLoopSourceRef, mode: CFTypeRef);
    fn CFRunLoopWakeUp(rl: ffi::CFRunLoopRef);
}

const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
/// 对方没在规定时间里回话（卡着、忙着）
const AX_CANNOT_COMPLETE: i32 = -25204;
/// 每问一句最多等多久
const ASK_TIMEOUT: f32 = 0.25;
/// 一次检查里所有的问加起来最多这么久
const BUDGET: Duration = Duration::from_millis(400);
/// 浏览器的树打开之后多久再问：Chromium 收到开关后要过 2 秒才真的建
pub const TREE_READY: &[Duration] = &[Duration::from_millis(2300), Duration::from_millis(3500)];

// ───────────────────────── 辅助功能对象 ─────────────────────────

/// 自己持有的一个 CF 对象（多半是别的程序里的一个控件）
struct El(CFTypeRef);

// SAFETY: 辅助功能的对象是不可变的「进程号 + 编号」，系统允许在任何线程上拿它去问；引用计数是原子的。
unsafe impl Send for El {}
unsafe impl Sync for El {}

impl Drop for El {
    fn drop(&mut self) {
        // SAFETY: 构造时拿到的是 +1 的引用
        unsafe { ffi::CFRelease(self.0) };
    }
}

/// 认得出「还是不是那个输入框」。对方重画了页面、换了一个新的，就不相等了
#[derive(Clone)]
pub struct FieldKey(Arc<El>);

impl PartialEq for FieldKey {
    fn eq(&self, other: &Self) -> bool {
        // SAFETY: 两边都是活着的 CF 对象
        unsafe { CFEqual(self.0 .0, other.0 .0) }
    }
}

fn cf<T>(obj: &T) -> CFTypeRef {
    std::ptr::from_ref(obj).cast()
}

/// 这次检查用掉了多久，有没有碰上不回话的
struct Ask {
    until: Instant,
    stuck: bool,
}

impl Ask {
    fn new() -> Self {
        Self { until: Instant::now() + BUDGET, stuck: false }
    }

    fn over(&self) -> bool {
        self.stuck || Instant::now() >= self.until
    }

    fn note(&mut self, err: i32) -> bool {
        self.stuck |= err == AX_CANNOT_COMPLETE;
        err == 0
    }

    /// 拿到的元素先设好超时：只对这一个对象有效，不设就是系统默认的六秒
    fn own(value: CFTypeRef) -> Option<El> {
        if value.is_null() {
            return None;
        }
        let el = El(value);
        // SAFETY: 只有辅助功能元素才设得了；别的类型不碰
        unsafe {
            if ffi::CFGetTypeID(el.0) == AXUIElementGetTypeID() {
                ffi::AXUIElementSetMessagingTimeout(el.0, ASK_TIMEOUT);
            }
        }
        Some(el)
    }

    fn attr(&mut self, el: &El, name: &str) -> Option<El> {
        if self.over() {
            return None;
        }
        let name = NSString::from_str(name);
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: el 是活着的元素；拿到的是 +1 的引用，交给 El
        let err = unsafe { ffi::AXUIElementCopyAttributeValue(el.0, cf(&*name), &mut value) };
        self.note(err).then(|| Self::own(value)).flatten()
    }

    /// 几个属性一次问完。没有的那几项是「错误」类型的值，取的时候按类型一比就知道
    fn attrs(&mut self, el: &El, names: &[&str]) -> Option<Values> {
        if self.over() {
            return None;
        }
        let names: Vec<Retained<NSString>> = names.iter().map(|n| NSString::from_str(n)).collect();
        let names = NSArray::from_retained_slice(&names);
        let mut values: CFTypeRef = std::ptr::null();
        // SAFETY: 同上
        let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.0, cf(&*names), 0, &mut values) };
        let values = self.note(err).then(|| Self::own(values)).flatten()?;
        // SAFETY: 只比类型
        (unsafe { ffi::CFGetTypeID(values.0) == CFArrayGetTypeID() }).then_some(Values(values))
    }
}

/// [`Ask::attrs`] 的结果，按问的顺序取
struct Values(El);

impl Values {
    fn raw(&self, index: usize) -> Option<CFTypeRef> {
        // SAFETY: 已经确认是数组；越界的不取，空项当没有
        unsafe {
            let inside = (index as isize) < CFArrayGetCount(self.0 .0);
            let value = if inside { CFArrayGetValueAtIndex(self.0 .0, index as isize) } else { std::ptr::null() };
            (!value.is_null()).then_some(value)
        }
    }

    fn text(&self, index: usize) -> Option<String> {
        self.raw(index).and_then(text_of).map(|t| clip(&t)).filter(|t| !t.is_empty())
    }

    /// 一串字（class 列表）
    fn texts(&self, index: usize) -> Vec<String> {
        // SAFETY: 确认是数组才按数组读，里面不是字符串的跳过
        unsafe {
            let Some(list) = self.raw(index).filter(|v| ffi::CFGetTypeID(*v) == CFArrayGetTypeID()) else {
                return Vec::new();
            };
            (0..CFArrayGetCount(list).min(40))
                .map(|i| CFArrayGetValueAtIndex(list, i))
                .filter(|v| !v.is_null())
                .filter_map(text_of)
                .collect()
        }
    }

    fn number(&self, index: usize) -> Option<usize> {
        // SAFETY: 确认是数字才按数字读
        unsafe {
            self.raw(index)
                .filter(|v| ffi::CFGetTypeID(*v) == CFNumberGetTypeID())
                .and_then(|v| usize::try_from((*v.cast::<NSNumber>()).as_isize()).ok())
        }
    }

    fn flag(&self, index: usize) -> bool {
        // SAFETY: 布尔值只有两个单例，比指针
        self.raw(index).is_some_and(|v| std::ptr::eq(v, unsafe { ffi::kCFBooleanTrue }))
    }

    fn element(&self, index: usize) -> Option<El> {
        // SAFETY: 数组里的不归我们，retain 一下再交给 El
        unsafe {
            self.raw(index)
                .filter(|v| ffi::CFGetTypeID(*v) == AXUIElementGetTypeID())
                .and_then(|v| Ask::own(ffi::CFRetain(v)))
        }
    }

    fn url(&self, index: usize) -> Option<String> {
        // SAFETY: CFURL 和 NSURL 可以直接互换
        unsafe {
            let v = self.raw(index)?;
            if ffi::CFGetTypeID(v) == CFURLGetTypeID() {
                (*v.cast::<NSURL>()).absoluteString().map(|s| s.to_string())
            } else {
                text_of(v)
            }
        }
    }

    /// 屏幕上的框（`position`、`size` 两项的序号）
    fn rect(&self, position: usize, size: usize, screens: &[Screen]) -> Option<PhysicalRect> {
        let mut p = CGPoint::new(0.0, 0.0);
        let mut s = CGSize::new(0.0, 0.0);
        let read = |v: CFTypeRef, kind: u32, out: *mut c_void| {
            // SAFETY: 确认是 AXValue 才读；输出是对应类型的结构体
            unsafe { ffi::CFGetTypeID(v) == AXValueGetTypeID() && AXValueGetValue(v, kind, out) }
        };
        let ok = read(self.raw(position)?, AX_VALUE_CGPOINT, std::ptr::from_mut(&mut p).cast())
            && read(self.raw(size)?, AX_VALUE_CGSIZE, std::ptr::from_mut(&mut s).cast());
        (ok && s.width > 0.0 && s.height > 0.0)
            .then(|| geometry::rect_to_physical_in(screens, geometry::rect(p.x, p.y, s.width, s.height)))
    }
}

/// CFString 的内容（不接管）；不是字符串给 None
fn text_of(value: CFTypeRef) -> Option<String> {
    // SAFETY: 确认是字符串才读；CFString 和 NSString 可以直接互换
    unsafe { (ffi::CFGetTypeID(value) == ffi::CFStringGetTypeID()).then(|| (*value.cast::<NSString>()).to_string()) }
}

/// 标签再长也只看开头：有的程序把整段说明塞在里面
fn clip(text: &str) -> String {
    text.trim().chars().take(300).collect()
}

fn app_element(pid: i32) -> Option<El> {
    // SAFETY: 进程不在也给一个元素，问的时候才报错
    Ask::own(unsafe { AXUIElementCreateApplication(pid) })
}

// ───────────────────────── 问 ─────────────────────────
//
// 都套着自动释放池：问的是一条一直活着的线程，没有池子的话系统返回的临时对象要攒到线程退出才放。

pub fn allowed() -> bool {
    super::permissions::accessibility_granted()
}

/// 最前面的程序。不跨进程问它，它卡着也马上有
pub fn front() -> Option<FrontApp> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let pid = app.processIdentifier();
        Some(FrontApp {
            pid,
            id: app.bundleIdentifier().map(|s| s.to_string().to_lowercase()).unwrap_or_default(),
            name: app.localizedName().map(|s| s.to_string()).unwrap_or_default(),
            own: pid == own_pid(),
        })
    })
}

pub fn front_pid() -> Option<i32> {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace().frontmostApplication().map(|a| a.processIdentifier())
    })
}

/// 见 `platform::fields::key_pid`。问的是系统，不是哪个程序。
///
/// 在另一条线程上问、等不到就走：「整个系统」那个对象要是设超时，改的是全进程的默认值，划词、截图问别的程序
/// 也跟着变；不设的话碰上卡着的程序要等六秒
pub fn key_pid() -> Asked<i32> {
    let (tx, rx) = std::sync::mpsc::channel();
    let asked = std::thread::Builder::new().name("code-keys".into()).spawn(move || {
        let _ = tx.send(autoreleasepool(|_| {
            let mut ask = Ask::new();
            // SAFETY: 没有前提的构造函数，拿到的是 +1 的引用；不走 Ask::own，那里会给它设超时
            let system = El(unsafe { ffi::AXUIElementCreateSystemWide() });
            let mut pid = 0;
            let app = ask.attr(&system, "AXFocusedApplication");
            // SAFETY: 只读，进程号记在这个对象自己身上，不跨进程；不是元素的返回错误
            let ok = app.is_some_and(|app| unsafe { AXUIElementGetPid(app.0, &mut pid) } == 0 && pid > 0);
            Asked::new(ok.then_some(pid), ask.stuck)
        }));
    });
    if asked.is_err() {
        return Asked::Stuck;
    }
    rx.recv_timeout(Duration::from_secs_f32(ASK_TIMEOUT)).unwrap_or(Asked::Stuck)
}

/// 最前面那个窗口的标题。浏览器没打开辅助功能树也答得上来
pub fn title(pid: i32) -> Asked<String> {
    autoreleasepool(|_| {
        let mut ask = Ask::new();
        let title = app_element(pid)
            .and_then(|app| ask.attr(&app, "AXFocusedWindow"))
            .and_then(|window| ask.attr(&window, "AXTitle"))
            .and_then(|t| text_of(t.0))
            .map(|t| clip(&t));
        Asked::new(title, ask.stuck)
    })
}

/// 让浏览器建起网页的辅助功能树。返回 true = 刚打开，要过一会儿才问得到（见 [`TREE_READY`]）
pub fn open_tree(pid: i32) -> bool {
    app_element(pid).is_some_and(|app| elements::enable_tree(pid, app.0, TreeUser::Codes))
}

/// 用不着了，没有别人在用的就关回去
pub fn close_trees() {
    elements::release_trees(TreeUser::Codes);
}

/// 不先打开那棵树就什么都问不到的程序（Chromium 系浏览器）；已经有人（划词）打开着的不算
pub fn needs_tree(pid: i32, app_id: &str) -> bool {
    elements::is_chromium(app_id) && !elements::tree_open(pid)
}

/// 键盘焦点在哪个输入框里
pub fn focused(pid: i32) -> Asked<Field> {
    autoreleasepool(|_| {
        let mut ask = Ask::new();
        let field = app_element(pid)
            .and_then(|app| ask.attr(&app, "AXFocusedUIElement"))
            .and_then(|el| describe(&mut ask, el));
        Asked::new(field, ask.stuck)
    })
}

/// 屏幕上这个点下面是哪个输入框。只认这个程序自己露在最上面的窗口
pub fn at(pid: i32, x: i32, y: i32) -> Asked<Field> {
    autoreleasepool(|_| {
        let on_top = window_enum::window_at(x, y).is_some_and(|w| super::util::handle_pid(w.0) == pid);
        if !on_top {
            return Asked::Nothing;
        }
        let mut ask = Ask::new();
        let screens = geometry::screens();
        let at = geometry::rect_to_points_in(&screens, PhysicalRect::new(x, y, 1, 1)).origin;
        let Some(app) = app_element(pid) else { return Asked::Nothing };
        let mut hit: CFTypeRef = std::ptr::null();
        // SAFETY: 只读的命中测试；拿到的是 +1 的引用
        let err = unsafe { AXUIElementCopyElementAtPosition(app.0, at.x as f32, at.y as f32, &mut hit) };
        let mut current = ask.note(err).then(|| Ask::own(hit)).flatten();
        let mut field = None;
        // 点在占位文字上时命中的是输入框里面的那段字，往上找两层
        for _ in 0..3 {
            let Some(el) = current.take() else { break };
            let parent = ask.attr(&el, "AXParent");
            field = describe(&mut ask, el);
            if field.is_some() {
                break;
            }
            current = parent;
        }
        Asked::new(field, ask.stuck)
    })
}

const FIELD_ATTRS: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXPosition",
    "AXSize",
    "AXNumberOfCharacters",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXHelp",
    "AXTitleUIElement",
    "AXDOMIdentifier",
    "AXDOMClassList",
    "AXIdentifier",
];

/// 能打一行字的框才有结果：多行文本、密码框、搜索框、按钮都没有
fn describe(ask: &mut Ask, el: El) -> Option<Field> {
    let v = ask.attrs(&el, FIELD_ATTRS)?;
    // `<input type="number">` 是带上下箭头的那种（AXIncrementor），有的网站拿它收验证码
    if !matches!(v.text(0)?.as_str(), "AXTextField" | "AXComboBox" | "AXIncrementor") {
        return None;
    }
    if matches!(v.text(1).as_deref(), Some("AXSecureTextField" | "AXSearchField")) {
        return None;
    }
    let screens = geometry::screens();
    let rect = v.rect(2, 3, &screens)?;
    let scale = scale_of(&screens, rect);
    let mut texts: Vec<String> = (5..=8).filter_map(|i| v.text(i)).collect();
    // 网页里用 <label> 写的名字，浏览器只告诉我们「标题是旁边那个元素」
    if let Some(label) = v.element(9) {
        texts.extend(label_text(ask, &label));
    }
    let mut ids = v.texts(11);
    ids.extend([v.text(10), v.text(12)].into_iter().flatten());
    let chars = match v.number(4) {
        Some(n) => Some(n),
        None => length_of_value(ask, &el),
    };
    Some(Field { rect, scale, ids, texts, chars, key: FieldKey(Arc::new(el)) })
}

fn scale_of(screens: &[Screen], rect: PhysicalRect) -> f64 {
    let (x, y) = (rect.x + rect.width as i32 / 2, rect.y + rect.height as i32 / 2);
    screens.iter().find(|s| s.physical.contains_point(x, y)).or(screens.first()).map_or(1.0, |s| s.scale)
}

/// 有几个字答不上来的程序：看内容有多长，内容本身不要
fn length_of_value(ask: &mut Ask, el: &El) -> Option<usize> {
    let value = ask.attr(el, "AXValue")?;
    // SAFETY: 确认是字符串才量长度
    unsafe {
        (ffi::CFGetTypeID(value.0) == ffi::CFStringGetTypeID())
            .then(|| usize::try_from(ffi::CFStringGetLength(value.0)).unwrap_or(0))
    }
}

/// 标签元素上写的字；自己没有的看它里面第一段
fn label_text(ask: &mut Ask, label: &El) -> Option<String> {
    const NAMES: &[&str] = &["AXValue", "AXTitle", "AXDescription", "AXChildren"];
    let own = |v: &Values| (0..3).find_map(|i| v.text(i));
    let v = ask.attrs(label, NAMES)?;
    if let Some(text) = own(&v) {
        return Some(text);
    }
    let child = first_child(&v, 3)?;
    own(&ask.attrs(&child, NAMES)?)
}

fn first_child(v: &Values, index: usize) -> Option<El> {
    children(v, index, 1).into_iter().next()
}

fn children(v: &Values, index: usize, cap: usize) -> Vec<El> {
    // SAFETY: 确认是数组、里面是元素才拿，各自 retain 一下再交给 El
    unsafe {
        let Some(list) = v.raw(index).filter(|v| ffi::CFGetTypeID(*v) == CFArrayGetTypeID()) else {
            return Vec::new();
        };
        (0..CFArrayGetCount(list).min(cap as isize))
            .map(|i| CFArrayGetValueAtIndex(list, i))
            .filter(|e| !e.is_null() && ffi::CFGetTypeID(*e) == AXUIElementGetTypeID())
            .filter_map(|e| Ask::own(ffi::CFRetain(e)))
            .collect()
    }
}

/// 输入框在哪个网页里：往上找，最里面那层网页和最外面那层网页的地址。找不到网页是普通程序
pub fn page_of(key: &FieldKey) -> Asked<Page> {
    autoreleasepool(|_| {
        /// 网页里一层套一层，套得再深也有个头
        const MAX_DEPTH: usize = 100;
        let mut ask = Ask::new();
        let mut inner = None;
        let mut outer = None;
        let mut done = false;
        let mut current = Some(key.0.clone());
        for _ in 0..MAX_DEPTH {
            let Some(el) = current.take() else { break };
            let Some(v) = ask.attrs(&el, &["AXRole", "AXURL", "AXParent"]) else { break };
            let role = v.text(0).unwrap_or_default();
            if role == "AXWebArea" {
                // 没有地址的网页（刚打开、about:blank 里写出来的）也得算一层，不能当它不存在
                let url = v.url(1).unwrap_or_default();
                inner.get_or_insert_with(|| url.clone());
                outer = Some(url);
            }
            if role == "AXWindow" || role == "AXApplication" {
                done = true;
                break;
            }
            current = v.element(2).map(Arc::new);
        }
        // 没走到窗口就断了：不知道外面还有没有别家的网页，不能当作没有
        if !done {
            return if ask.stuck { Asked::Stuck } else { Asked::Nothing };
        }
        Asked::Got(match (inner, outer) {
            (Some(url), Some(top)) => Page::Web { url, top },
            _ => Page::None,
        })
    })
}

/// 它是不是一排小格子里的一个：往上几层里找和它一样大、同一行的文本框
pub fn row_of(field: &Field) -> Option<Row> {
    autoreleasepool(|_| {
        const NAMES: &[&str] = &["AXRole", "AXPosition", "AXSize", "AXNumberOfCharacters", "AXChildren"];
        /// 最多往上找几层、一共看多少个元素
        const LEVELS: usize = 4;
        const LOOK: usize = 80;
        let mut ask = Ask::new();
        let screens = geometry::screens();
        let mut parent = ask.attr(&field.key.0, "AXParent")?;
        for _ in 0..LEVELS {
            let mut cells: Vec<(FieldKey, PhysicalRect, usize)> = Vec::new();
            let mut looked = 0;
            // 一层层往里找：格子外面常各包着一两层
            let mut queue: Vec<(El, usize)> = children(&ask.attrs(&parent, NAMES)?, 4, LOOK).into_iter().map(|e| (e, 0)).collect();
            while let Some((el, depth)) = queue.pop() {
                looked += 1;
                if looked > LOOK || ask.over() {
                    break;
                }
                let Some(v) = ask.attrs(&el, NAMES) else { continue };
                if matches!(v.text(0).as_deref(), Some("AXTextField" | "AXIncrementor")) {
                    if let Some(rect) = v.rect(1, 2, &screens).filter(|r| field.same_row(r)) {
                        cells.push((FieldKey(Arc::new(el)), rect, v.number(3).unwrap_or(0)));
                    }
                } else if depth < 3 {
                    queue.extend(children(&v, 4, LOOK).into_iter().map(|e| (e, depth + 1)));
                }
            }
            if let Some(row) = Row::of(cells, &field.key) {
                return Some(row);
            }
            parent = ask.attr(&parent, "AXParent")?;
        }
        None
    })
}

/// 输入框现在怎么样了。问不到（没了、程序退了）是 `Nothing`
pub fn now(key: &FieldKey) -> Asked<Now> {
    autoreleasepool(|_| {
        let mut ask = Ask::new();
        let got = ask.attrs(&key.0, &["AXPosition", "AXSize", "AXNumberOfCharacters", "AXFocused"]).and_then(|v| {
            let rect = v.rect(0, 1, &geometry::screens())?;
            let chars = v.number(2).or_else(|| length_of_value(&mut ask, &key.0));
            Some(Now { rect, chars, focused: v.flag(3) })
        });
        Asked::new(got, ask.stuck)
    })
}

/// 把键盘焦点放进这个输入框
pub fn focus(key: &FieldKey) -> bool {
    let name = NSString::from_str("AXFocused");
    // SAFETY: 元素活着；不支持就返回错误
    unsafe { AXUIElementSetAttributeValue(key.0 .0, cf(&*name), ffi::kCFBooleanTrue) == 0 }
}

// ───────────────────────── 盯 ─────────────────────────

/// 能跨线程带的运行循环和它的唤醒源
struct Waker {
    run_loop: usize,
    source: usize,
}

struct Shared {
    /// 现在该盯哪个程序
    pid: AtomicI32,
    stop: AtomicBool,
    waker: Mutex<Option<Waker>>,
    handler: Handler,
}

impl Shared {
    fn wake(&self) {
        // 锁着叫：那条线程退出前会先把它拿走再释放，不会叫到已经释放的
        if let Some(w) = self.waker.lock().as_ref() {
            // SAFETY: 两个对象在 waker 里放着的时候一直活着；这两个函数任何线程都能调
            unsafe {
                CFRunLoopSourceSignal(w.source as ffi::CFRunLoopSourceRef);
                CFRunLoopWakeUp(w.run_loop as ffi::CFRunLoopRef);
            }
        }
    }
}

/// 通知的登记凭证。只在主线程上用，这里只是带着它跨线程
struct Token(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: 只在主线程上创建和注销。
unsafe impl Send for Token {}

pub struct Watch {
    shared: Arc<Shared>,
    monitors: Option<Monitors>,
    token: Option<Token>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        // 只说一声，不等那条线程：它可能正在问一个卡着的程序
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake();
        if let Some(monitors) = self.monitors.take() {
            monitors.remove();
        }
        if let Some(token) = self.token.take() {
            on_main_async(move |_| {
                let this = token;
                // SAFETY: 凭证是 addObserver 返回的，注销一次。
                unsafe { NSWorkspace::sharedWorkspace().notificationCenter().removeObserver((*this.0).as_ref()) };
            });
        }
    }
}

/// 盯着焦点。`handler` 会在主线程、盯焦点的线程上被调，必须马上返回
pub fn watch(handler: Handler) -> AppResult<Watch> {
    let shared = Arc::new(Shared {
        pid: AtomicI32::new(front_pid().unwrap_or(0)),
        stop: AtomicBool::new(false),
        waker: Mutex::new(None),
        handler,
    });
    let own = shared.clone();
    std::thread::Builder::new()
        .name("code-hint-ax".into())
        .spawn(move || run(&own))
        .map_err(|e| AppError::msg(format!("起不来盯输入框的线程：{e}")))?;

    let (activated, clicked) = (shared.clone(), shared.clone());
    let (token, monitors) = on_main(move |_| {
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            // SAFETY: 回调期间通知对象有效；键是系统的常量。
            let pid = unsafe { note.as_ref() }
                .userInfo()
                .and_then(|info| info.objectForKey(unsafe { NSWorkspaceApplicationKey }))
                .and_then(|app| app.downcast::<NSRunningApplication>().ok())
                .map(|app| app.processIdentifier());
            if let Some(pid) = pid {
                activated.pid.store(pid, Ordering::SeqCst);
                activated.wake();
                (activated.handler)(Event::App);
            }
        });
        // SAFETY: 不指定对象和队列，回调在发通知的线程（主线程）上执行。
        let token = unsafe {
            NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &block,
            )
        };
        // 有的程序换了焦点不说一声：点了鼠标就补查一次。只听松开，不听移动，平时不费事
        let mouse = RcBlock::new(move |_: NonNull<NSEvent>| (clicked.handler)(Event::Click));
        let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseUp, &mouse);
        (Token(token), Monitors(monitor.into_iter().collect()))
    });
    Ok(Watch { shared, monitors: Some(monitors), token: Some(token) })
}

extern "C" fn nothing(_: *mut c_void) {}

/// 盯着的那个程序
struct Attached {
    pid: i32,
    observer: El,
    app: El,
    /// 标题的变化要挂在窗口上听
    window: Option<El>,
}

thread_local! {
    /// 换了窗口：标题要重新挂
    static WINDOW_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 三种通知都走这里，`refcon` 是哪一种
unsafe extern "C" fn observed(_: AXObserverRef, _: CFTypeRef, _: CFTypeRef, refcon: *mut c_void) {
    // SAFETY: refcon 是 `attach` 里给的 Notice，活得比观察者久
    let notice = unsafe { &*refcon.cast::<Notice>() };
    if notice.window {
        WINDOW_CHANGED.set(true);
    }
    (notice.shared.handler)(notice.event);
}

struct Notice {
    shared: Arc<Shared>,
    event: Event,
    window: bool,
}

fn run(shared: &Arc<Shared>) {
    let notices = [
        Notice { shared: shared.clone(), event: Event::Focus, window: false },
        Notice { shared: shared.clone(), event: Event::Focus, window: true },
        Notice { shared: shared.clone(), event: Event::Title, window: false },
    ];
    let mut context = SourceContext {
        version: 0,
        info: std::ptr::null_mut(),
        retain: std::ptr::null(),
        release: std::ptr::null(),
        copy_description: std::ptr::null(),
        equal: std::ptr::null(),
        hash: std::ptr::null(),
        schedule: std::ptr::null(),
        cancel: std::ptr::null(),
        perform: nothing,
    };
    // SAFETY: 运行循环是本线程的；唤醒源自己建、自己释放，释放前先从 waker 里拿走
    let (run_loop, source) = unsafe {
        let source = CFRunLoopSourceCreate(std::ptr::null(), 0, &mut context);
        if source.is_null() {
            tracing::warn!("验证码提示：建不出唤醒源，不盯了");
            return;
        }
        let run_loop = ffi::CFRunLoopGetCurrent();
        ffi::CFRunLoopAddSource(run_loop, source, ffi::kCFRunLoopDefaultMode);
        (run_loop, source)
    };
    *shared.waker.lock() = Some(Waker { run_loop: run_loop as usize, source: source as usize });

    let mut attached: Option<Attached> = None;
    let mut retries = 0;
    while !shared.stop.load(Ordering::SeqCst) {
        let pid = shared.pid.load(Ordering::SeqCst);
        if attached.as_ref().map(|a| a.pid) != Some(pid) {
            detach(run_loop, attached.take());
            attached = attach(run_loop, pid, &notices);
            // 刚打开的程序还答不上话，过一会儿再挂，几次都不行就算了（点鼠标、切程序还会补查）
            retries = if attached.is_some() || pid == own_pid() { 0 } else { retries + 1 };
        } else if WINDOW_CHANGED.take() {
            if let Some(a) = attached.as_mut() {
                follow_title(a, &notices[2]);
            }
        }
        let wait = if attached.is_none() && (1..=3).contains(&retries) { 1.0 } else { 86_400.0 };
        // SAFETY: 跑本线程自己的运行循环；处理完一个来源就回来
        autoreleasepool(|_| unsafe { ffi::CFRunLoopRunInMode(ffi::kCFRunLoopDefaultMode, wait, true) });
        // 挂不上的程序，换了别的程序才重新数
        if attached.is_none() && shared.pid.load(Ordering::SeqCst) != pid {
            retries = 0;
        }
    }

    detach(run_loop, attached.take());
    shared.waker.lock().take();
    // SAFETY: 没有别人拿着它了
    unsafe {
        CFRunLoopSourceInvalidate(source);
        ffi::CFRelease(source.cast_const());
    }
}

fn attach(run_loop: ffi::CFRunLoopRef, pid: i32, notices: &[Notice; 3]) -> Option<Attached> {
    if pid <= 0 || pid == own_pid() {
        return None;
    }
    let app = app_element(pid)?;
    // SAFETY: 观察者交给 El 持有；它的来源挂在本线程的运行循环上，detach 时先摘下来
    let observer = unsafe {
        let mut observer: AXObserverRef = std::ptr::null_mut();
        if AXObserverCreate(pid, observed, &mut observer) != 0 || observer.is_null() {
            return None;
        }
        El(observer.cast_const())
    };
    // 焦点换了听不到的话，盯着它就没有意义
    if !listen(&observer, &app, "AXFocusedUIElementChanged", &notices[0]) {
        return None;
    }
    listen(&observer, &app, "AXFocusedWindowChanged", &notices[1]);
    // SAFETY: 同上
    unsafe {
        let source = AXObserverGetRunLoopSource(observer.0.cast_mut());
        ffi::CFRunLoopAddSource(run_loop, source, ffi::kCFRunLoopDefaultMode);
    }
    let mut attached = Attached { pid, observer, app, window: None };
    WINDOW_CHANGED.set(false);
    follow_title(&mut attached, &notices[2]);
    Some(attached)
}

fn follow_title(a: &mut Attached, notice: &Notice) {
    a.window = Ask::new().attr(&a.app, "AXFocusedWindow");
    if let Some(window) = &a.window {
        listen(&a.observer, window, "AXTitleChanged", notice);
    }
}

fn listen(observer: &El, el: &El, name: &str, notice: &Notice) -> bool {
    /// 已经挂过了（在两个窗口之间来回切）
    const ALREADY: i32 = -25209;
    let name = NSString::from_str(name);
    let refcon = std::ptr::from_ref(notice).cast_mut().cast();
    // SAFETY: notice 活到线程结束，比观察者久
    let err = unsafe { AXObserverAddNotification(observer.0.cast_mut(), el.0, cf(&*name), refcon) };
    err == 0 || err == ALREADY
}

fn detach(run_loop: ffi::CFRunLoopRef, attached: Option<Attached>) {
    if let Some(a) = attached {
        // SAFETY: 来源归观察者所有；从本线程的运行循环上摘下来，之后观察者随 El 释放，通知自动注销
        unsafe {
            let source = AXObserverGetRunLoopSource(a.observer.0.cast_mut());
            CFRunLoopRemoveSource(run_loop, source, ffi::kCFRunLoopDefaultMode);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没有「辅助功能」权限（跑测试时多半没有）也要马上答一句不知道，不等、不崩
    #[test]
    fn asking_who_has_the_keyboard_is_quick() {
        let from = Instant::now();
        for _ in 0..20 {
            assert!(key_pid().got().is_none_or(|pid| pid > 0));
        }
        assert!(from.elapsed() < Duration::from_secs(6));
    }
}
