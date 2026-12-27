//! 别的程序里正在打字的那个输入框（输入框旁边的验证码提示用，见 `crate::code_hint`）。
//!
//! 两半：
//! - **盯着焦点换没换**（[`watch`]）：一条线程上装 `SetWinEventHook`，听前台、焦点变化，以及前台程序的标题变化和控件操作。
//!   不用 UIA 自己的焦点事件：那会让所有程序都多做事。
//! - **问那个输入框**（[`focused`]、[`at`]……）：UIA 都排在自己的一条线程（`code-hint-uia`）上，不和划词共用，
//!   等太久就当对方没回话。
//!
//! 浏览器第一次被 UIA 问到时才建网页的无障碍树（会拖慢网页），所以没说 [`open_tree`] 之前不去问它；
//! 一阵子没人问，Chromium 自己会关掉。只要名字、位置和有几个字，不留里面写了什么。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationTreeWalker, IUIAutomationValuePattern, SetWinEventHook, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
    UIA_ProcessIdPropertyId, UIA_ValuePatternId, UIA_ValueValuePropertyId, UnhookWinEvent, HWINEVENTHOOK,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, InternalGetWindowText, PeekMessageW,
    PostThreadMessageW, TranslateMessage, EVENT_OBJECT_FOCUS, EVENT_OBJECT_INVOKED, EVENT_OBJECT_NAMECHANGE,
    EVENT_SYSTEM_CAPTUREEND, EVENT_SYSTEM_FOREGROUND, MSG, OBJID_WINDOW, PM_NOREMOVE, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

use super::util::{from_wide, handle_of};
use super::window_enum;
use crate::error::{AppError, AppResult};
use crate::platform::fields::{Asked, Event, Field, FrontApp, Handler, Now, Page, Row};
use crate::platform::{PhysicalRect, WindowHandle};

/// 浏览器的树第一次被问到才开始建，过这么久再问
pub const TREE_READY: &[Duration] = &[Duration::from_millis(300), Duration::from_millis(900)];
/// 等 UIA 那条线程最多这么久
const WAIT: Duration = Duration::from_millis(500);
/// 问一句对方最多等多久（毫秒）
const TIMEOUT_MS: u32 = 400;

const EDIT: i32 = 50004;
const COMBO: i32 = 50003;
const SPINNER: i32 = 50016;
const DOCUMENT: i32 = 50030;
const WINDOW: i32 = 50032;

// ───────────────────────── UIA 线程 ─────────────────────────

struct Uia {
    auto: IUIAutomation,
    /// 一次带回来的那几样
    cache: IUIAutomationCacheRequest,
    walker: IUIAutomationTreeWalker,
    /// 只要输入框
    edits: IUIAutomationCondition,
}

type Job = Box<dyn FnOnce(Option<&Uia>) + Send>;

/// 用到才起，不盯了（[`Watch`] 丢掉）就收
static WORKER: Mutex<Option<Sender<Job>>> = Mutex::new(None);

fn init() -> windows::core::Result<Uia> {
    // SAFETY: 本线程专门跑 UIA，已经进了多线程套间。
    unsafe {
        let auto: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        // 对方程序没响应时别等默认的几十秒
        if let Ok(a2) = auto.cast::<IUIAutomation2>() {
            let _ = a2.SetConnectionTimeout(TIMEOUT_MS);
            let _ = a2.SetTransactionTimeout(TIMEOUT_MS);
        }
        let cache = auto.CreateCacheRequest()?;
        for property in [
            UIA_NamePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_ClassNamePropertyId,
            UIA_HelpTextPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsPasswordPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_HasKeyboardFocusPropertyId,
            UIA_ValueValuePropertyId,
        ] {
            cache.AddProperty(property)?;
        }
        cache.AddPattern(UIA_ValuePatternId)?;
        let walker = auto.ControlViewWalker()?;
        let edits = auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(EDIT))?;
        Ok(Uia { auto, cache, walker, edits })
    }
}

/// 在 UIA 线程上跑 `f`。等太久、线程起不来都是「没回话」
fn ask<T: Send + 'static>(f: impl FnOnce(&Uia) -> Option<T> + Send + 'static) -> Asked<T> {
    let (tx, rx) = mpsc::channel();
    let job: Job = Box::new(move |uia| {
        let _ = tx.send(uia.and_then(f));
    });
    {
        let mut worker = WORKER.lock();
        let sender = worker.get_or_insert_with(start_worker);
        if let Err(unsent) = sender.send(job) {
            // 那条线程没了：重新起一条
            let fresh = start_worker();
            let _ = fresh.send(unsent.0);
            *worker = Some(fresh);
        }
    }
    match rx.recv_timeout(WAIT) {
        Ok(Some(v)) => Asked::Got(v),
        Ok(None) => Asked::Nothing,
        Err(_) => Asked::Stuck,
    }
}

fn start_worker() -> Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>();
    let _ = std::thread::Builder::new().name("code-hint-uia".into()).spawn(move || {
        // SAFETY: 进、出套间都在这条线程上，UIA 的对象在出去之前全放掉。
        unsafe {
            let entered = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let uia = init().map_err(|e| tracing::warn!("验证码提示：UI Automation 用不了：{e}")).ok();
            for job in rx {
                job(uia.as_ref());
            }
            drop(uia);
            if entered {
                CoUninitialize();
            }
        }
    });
    tx
}

// ───────────────────────── 控件 ─────────────────────────

/// UIA 的元素。都是在多线程套间里建的，在哪条线程上用、放掉都行
struct Shared(IUIAutomationElement);

// SAFETY: UIA 的客户端对象是自由线程的，只在多线程套间里用（见 `ask`）；放掉只是减引用计数。
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

/// 认得出「还是不是那个输入框」：UIA 给每个元素一个运行时编号，还在就不变
#[derive(Clone)]
pub struct FieldKey {
    el: Arc<Shared>,
    id: Vec<i32>,
}

impl PartialEq for FieldKey {
    fn eq(&self, other: &Self) -> bool {
        !self.id.is_empty() && self.id == other.id
    }
}

/// 整数数组的内容，读完就销毁
unsafe fn take_ints(array: *mut SAFEARRAY) -> Vec<i32> {
    let mut out = Vec::new();
    if array.is_null() {
        return out;
    }
    // SAFETY: UIA 给的一维 int 数组，归我们销毁。
    unsafe {
        if let (Ok(low), Ok(high)) = (SafeArrayGetLBound(array, 1), SafeArrayGetUBound(array, 1)) {
            let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
            if high >= low && SafeArrayAccessData(array, &mut data).is_ok() {
                out = std::slice::from_raw_parts(data as *const i32, (high - low + 1) as usize).to_vec();
                let _ = SafeArrayUnaccessData(array);
            }
        }
        let _ = SafeArrayDestroy(array);
    }
    out
}

fn text(value: windows::core::Result<BSTR>) -> Option<String> {
    let text: String = value.ok()?.to_string().trim().chars().take(300).collect();
    (!text.is_empty()).then_some(text)
}

fn rect_of(el: &IUIAutomationElement) -> Option<PhysicalRect> {
    // SAFETY: 取缓存里的属性，不跨进程。
    let r: RECT = unsafe { el.CachedBoundingRectangle() }.ok()?;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    (w > 0 && h > 0).then(|| PhysicalRect::new(r.left, r.top, w as u32, h as u32))
}

/// 里面有几个字。内容本身不留
fn length_of(el: &IUIAutomationElement) -> Option<usize> {
    // SAFETY: 同上，值模式和它的值都在缓存里。
    unsafe {
        let value = el.GetCachedPattern(UIA_ValuePatternId).ok()?.cast::<IUIAutomationValuePattern>().ok()?;
        value.CachedValue().ok().map(|v| v.len())
    }
}

fn kind_of(el: &IUIAutomationElement) -> i32 {
    // SAFETY: 同上。
    unsafe { el.CachedControlType() }.map_or(0, |t| t.0)
}

fn key_of(el: IUIAutomationElement) -> FieldKey {
    // SAFETY: 只读查询；数组由 take_ints 销毁。
    let id = unsafe { el.GetRuntimeId().map(|a| take_ints(a)).unwrap_or_default() };
    FieldKey { el: Arc::new(Shared(el)), id }
}

/// 能打一行字的框才有结果：密码框、按钮、文档都没有
fn describe(el: IUIAutomationElement, pid: i32) -> Option<Field> {
    if !matches!(kind_of(&el), EDIT | COMBO | SPINNER) {
        return None;
    }
    // SAFETY: 取缓存里的属性，不跨进程。
    unsafe {
        if el.CachedIsPassword().is_ok_and(|b| b.as_bool()) || el.CachedProcessId().ok()? != pid {
            return None;
        }
        let rect = rect_of(&el)?;
        let mut ids: Vec<String> = text(el.CachedClassName())
            .map(|c| c.split_whitespace().take(40).map(String::from).collect())
            .unwrap_or_default();
        ids.extend(text(el.CachedAutomationId()));
        let texts = [text(el.CachedName()), text(el.CachedHelpText())].into_iter().flatten().collect();
        let chars = length_of(&el);
        Some(Field { rect, scale: scale_of(rect), ids, texts, chars, key: key_of(el) })
    }
}

fn scale_of(rect: PhysicalRect) -> f64 {
    let (x, y) = (rect.x + rect.width as i32 / 2, rect.y + rect.height as i32 / 2);
    crate::platform::list_monitors()
        .ok()
        .and_then(|all| all.into_iter().find(|m| m.bounds.contains_point(x, y)))
        .map_or(1.0, |m| m.scale_factor)
}

// ───────────────────────── 问 ─────────────────────────

/// Windows 上不用授权
pub fn allowed() -> bool {
    true
}

fn front_window() -> Option<(HWND, i32)> {
    let mut pid = 0u32;
    // SAFETY: 只读查询。
    let window = unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, Some(&mut pid));
        window
    };
    (!window.is_invalid() && pid != 0).then_some((window, pid as i32))
}

pub fn front() -> Option<FrontApp> {
    let (window, pid) = front_window()?;
    let own = pid as u32 == std::process::id();
    let info = window_enum::app_info_of(WindowHandle(handle_of(window)))?;
    let id = info.exe_path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    Some(FrontApp { pid, id, name: info.name, own })
}

pub fn front_pid() -> Option<i32> {
    front_window().map(|(_, pid)| pid)
}

/// 见 `platform::fields::key_pid`
pub fn key_pid() -> Asked<i32> {
    Asked::new(front_pid(), false)
}

/// 最前面那个窗口的标题。用不会给对方发消息的取法：对方卡着也马上有
pub fn title(pid: i32) -> Asked<String> {
    let Some((window, _)) = front_window().filter(|(_, p)| *p == pid) else { return Asked::Nothing };
    let mut buf = [0u16; 512];
    // SAFETY: 缓冲长度由切片带着。
    let len = unsafe { InternalGetWindowText(window, &mut buf) };
    if len <= 0 {
        return Asked::Nothing;
    }
    Asked::Got(from_wide(&buf).trim().chars().take(300).collect())
}

/// 问过（叫醒过）的浏览器
static OPENED: Mutex<Option<HashSet<i32>>> = Mutex::new(None);

pub fn open_tree(pid: i32) -> bool {
    let fresh = OPENED.lock().get_or_insert_with(HashSet::new).insert(pid);
    if fresh {
        // 问一句就开始建了，结果不要
        let _ = focused(pid);
    }
    fresh
}

pub fn close_trees() {
    OPENED.lock().take();
}

pub fn needs_tree(pid: i32, app_id: &str) -> bool {
    /// Chromium 系的浏览器
    const LAZY: &[&str] = &[
        "chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe", "opera.exe", "arc.exe", "chromium.exe", "360chrome.exe",
        "360se.exe", "qqbrowser.exe", "sogouexplorer.exe",
    ];
    LAZY.contains(&app_id) && !OPENED.lock().as_ref().is_some_and(|s| s.contains(&pid))
}

pub fn focused(pid: i32) -> Asked<Field> {
    ask(move |uia| {
        // SAFETY: UIA 查询。
        let el = unsafe { uia.auto.GetFocusedElementBuildCache(&uia.cache) }.ok()?;
        describe(el, pid)
    })
}

pub fn at(pid: i32, x: i32, y: i32) -> Asked<Field> {
    ask(move |uia| {
        // SAFETY: UIA 查询。
        unsafe {
            let mut el = uia.auto.ElementFromPointBuildCache(POINT { x, y }, &uia.cache).ok()?;
            // 点在占位文字上时命中的是输入框里面的那段字，往上找两层
            for _ in 0..3 {
                if let Some(field) = describe(el.clone(), pid) {
                    return Some(field);
                }
                el = uia.walker.GetParentElementBuildCache(&el, &uia.cache).ok()?;
            }
            None
        }
    })
}

/// 输入框在哪个网页里：往上找「文档」，它的值就是网址
pub fn page_of(key: &FieldKey) -> Asked<Page> {
    /// 网页里一层套一层，套得再深也有个头
    const MAX_DEPTH: usize = 100;
    let start = key.el.clone();
    ask(move |uia| {
        let mut inner = None;
        let mut outer = None;
        let mut el = start.0.clone();
        for _ in 0..MAX_DEPTH {
            // SAFETY: UIA 查询。
            el = match unsafe { uia.walker.GetParentElementBuildCache(&el, &uia.cache) } {
                Ok(parent) => parent,
                // 到顶了：给的是空的，不是出错
                Err(err) if err.code().is_ok() => return Some(page(inner, outer)),
                Err(_) => return None,
            };
            match kind_of(&el) {
                DOCUMENT => {
                    // SAFETY: 值在缓存里。没有地址的也得算一层，不能当它不存在
                    let url = unsafe { el.GetCachedPattern(UIA_ValuePatternId) }
                        .ok()
                        .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
                        .and_then(|v| unsafe { v.CachedValue() }.ok())
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    inner.get_or_insert_with(|| url.clone());
                    outer = Some(url);
                }
                WINDOW => return Some(page(inner, outer)),
                _ => {}
            }
        }
        // 没走到窗口就断了：不知道外面还有没有别家的网页，不能当作没有
        None
    })
}

fn page(inner: Option<String>, outer: Option<String>) -> Page {
    match (inner, outer) {
        (Some(url), Some(top)) => Page::Web { url, top },
        _ => Page::None,
    }
}

/// 它是不是一排小格子里的一个：往上几层里找和它一样大、同一行的输入框
pub fn row_of(field: &Field) -> Option<Row> {
    const LEVELS: usize = 4;
    let me = field.clone();
    ask(move |uia| {
        let mut parent = me.key.el.0.clone();
        for _ in 0..LEVELS {
            // SAFETY: UIA 查询。
            unsafe {
                parent = uia.walker.GetParentElementBuildCache(&parent, &uia.cache).ok()?;
                // 到了整个网页还没找到就算了，再往外找的是别的东西
                if matches!(kind_of(&parent), DOCUMENT | WINDOW) {
                    return None;
                }
                let Ok(list) = parent.FindAllBuildCache(TreeScope_Descendants, &uia.edits, &uia.cache) else { continue };
                let cells: Vec<_> = (0..list.Length().unwrap_or(0).min(80))
                    .filter_map(|i| list.GetElement(i).ok())
                    .filter_map(|el| Some((rect_of(&el).filter(|r| me.same_row(r))?, length_of(&el).unwrap_or(0), el)))
                    .map(|(rect, chars, el)| (key_of(el), rect, chars))
                    .collect();
                if let Some(row) = Row::of(cells, &me.key) {
                    return Some(row);
                }
            }
        }
        None
    })
    .got()
}

pub fn now(key: &FieldKey) -> Asked<Now> {
    let el = key.el.clone();
    ask(move |uia| {
        // SAFETY: UIA 查询；元素没了会返回错误。
        unsafe {
            let el = el.0.BuildUpdatedCache(&uia.cache).ok()?;
            let focused = el.CachedHasKeyboardFocus().is_ok_and(|b| b.as_bool());
            Some(Now { rect: rect_of(&el)?, chars: length_of(&el), focused })
        }
    })
}

pub fn focus(key: &FieldKey) -> bool {
    let el = key.el.clone();
    // SAFETY: 元素没了、不肯要焦点都返回错误。
    ask(move |_| unsafe { el.0.SetFocus() }.ok()).got().is_some()
}

// ───────────────────────── 盯 ─────────────────────────

thread_local! {
    static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
    /// 只听当前前台程序的标题和控件操作，切换程序就换掉。
    static FRONT_HOOKS: Cell<Vec<HWINEVENTHOOK>> = const { Cell::new(Vec::new()) };
}

struct State {
    /// 线程号，0 = 还没起来
    thread: AtomicU32,
    stop: AtomicBool,
}

pub struct Watch(Arc<State>);

impl Drop for Watch {
    fn drop(&mut self) {
        // 只说一声，不等那条线程
        self.0.stop.store(true, Ordering::SeqCst);
        let id = self.0.thread.load(Ordering::SeqCst);
        if id != 0 {
            // SAFETY: 只是往那个线程的消息队列投一条消息；线程不在了就返回失败。
            let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        // UIA 那条线程没活了就自己退
        WORKER.lock().take();
    }
}

/// 盯着焦点。`handler` 在盯的那条线程上被调，必须马上返回
pub fn watch(handler: Handler) -> AppResult<Watch> {
    let state = Arc::new(State { thread: AtomicU32::new(0), stop: AtomicBool::new(false) });
    let own = state.clone();
    std::thread::Builder::new()
        .name("code-hint-focus".into())
        .spawn(move || {
            HANDLER.set(Some(handler));
            // SAFETY: 钩子都在本线程装、本线程卸，消息循环保证回调能被调度。
            unsafe { run(&own) };
        })
        .map_err(|e| AppError::msg(format!("起不来盯输入框的线程：{e}")))?;
    Ok(Watch(state))
}

unsafe fn run(state: &State) {
    // SAFETY: 见 `watch`。
    unsafe {
        let mut msg = MSG::default();
        // 先让线程有消息队列，再公布线程号，不然这时候投过来的 WM_QUIT 会丢
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        state.thread.store(GetCurrentThreadId(), Ordering::SeqCst);
        if state.stop.load(Ordering::SeqCst) {
            return;
        }
        let hook = |event: u32, pid: u32| {
            SetWinEventHook(event, event, None, Some(on_event), pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        };
        let hooks = [hook(EVENT_SYSTEM_FOREGROUND, 0), hook(EVENT_OBJECT_FOCUS, 0)];
        if hooks.iter().any(HWINEVENTHOOK::is_invalid) {
            tracing::warn!("验证码提示：盯焦点的钩子没装全");
        }
        follow_front();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        for hook in hooks.into_iter().chain(FRONT_HOOKS.take()).filter(|h| !h.is_invalid()) {
            let _ = UnhookWinEvent(hook);
        }
    }
}

/// 浏览器在同一页展开下一步时，有时只报按钮激活或鼠标捕获结束，不另装全局鼠标钩子。
fn follow_front() {
    // SAFETY: 都在装钩子的那条线程上。
    unsafe {
        for old in FRONT_HOOKS.take() {
            let _ = UnhookWinEvent(old);
        }
        let Some((_, pid)) = front_window() else { return };
        let events = [EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_INVOKED, EVENT_SYSTEM_CAPTUREEND];
        let hooks = events.into_iter().map(|event| {
            SetWinEventHook(event, event, None, Some(on_event), pid as u32, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        });
        FRONT_HOOKS.set(hooks.filter(|h| !h.is_invalid()).collect());
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, window: HWND, object: i32, _child: i32, _thread: u32, _time: u32) {
    let what = match event {
        EVENT_SYSTEM_FOREGROUND => {
            follow_front();
            Event::App
        }
        EVENT_OBJECT_FOCUS => Event::Focus,
        // 只在已经为验证码打开过无障碍树的程序里补查。普通网页的按键、点击不主动开树。
        EVENT_OBJECT_INVOKED | EVENT_SYSTEM_CAPTUREEND => {
            let Some(pid) = front_pid() else { return };
            if !OPENED.lock().as_ref().is_some_and(|opened| opened.contains(&pid)) {
                return;
            }
            Event::Click
        }
        // SAFETY: 无参数的查询。只要窗口自己的标题，里面的控件改名字不算
        EVENT_OBJECT_NAMECHANGE if object == OBJID_WINDOW.0 && window == unsafe { GetForegroundWindow() } => Event::Title,
        _ => return,
    };
    HANDLER.with_borrow(|h| {
        if let Some(handler) = h {
            handler(what);
        }
    });
}
