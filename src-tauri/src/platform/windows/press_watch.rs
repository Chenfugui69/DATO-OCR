//! 盯着鼠标按下和切换程序，给"点外面收起"用（见 `crate::outside`）。
//!
//! 专用线程上两样东西，只在有浮层开着时存在：
//! - `WH_MOUSE_LL`：看左 / 右 / 中键按在哪个窗口上。只看不吞，一律交给下一个钩子；
//! - `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`：前台换成了别的程序。Alt+Tab、Win 键没有鼠标按下；
//!   点到管理员权限的窗口时低级钩子可能收不到，也靠它。
//!
//! 装和卸都不等那个线程（主线程不等别的线程）：装的时候线程自己把钩子装好，卸的时候投一条 WM_QUIT 就走。
//! 旧线程晚退出一会儿、多报一两下没关系，上层的表里已经没有那个浮层了。

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetAncestor, GetForegroundWindow, GetMessageW,
    GetWindowLongPtrW, GetWindowThreadProcessId, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WindowFromPoint,
    EVENT_SYSTEM_FOREGROUND, GA_ROOT, GA_ROOTOWNER, GWL_EXSTYLE, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE,
    WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_QUIT, WM_RBUTTONDOWN, WS_EX_NOACTIVATE,
};

use super::input::SYNTH_MARK;
use super::util::handle_of;
use crate::error::AppResult;
use crate::platform::Press;

type Handler = fn(Press);

thread_local! {
    /// 报给谁。两个钩子的回调都在装它们的线程上跑
    static HANDLER: Cell<Option<Handler>> = const { Cell::new(None) };
}

struct Shared {
    /// 监听线程的线程号，0 = 还没起来
    thread: AtomicU32,
    /// 不要了。线程还没起来就被丢掉时，靠它让线程一起来就退
    stop: AtomicBool,
}

pub struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::SeqCst);
        let id = self.0.thread.load(Ordering::SeqCst);
        if id != 0 {
            // SAFETY: 只是往那个线程的消息队列投一条消息；线程不在了就返回失败。
            let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
    }
}

pub fn install(handler: Handler) -> AppResult<Guard> {
    let shared = Arc::new(Shared {
        thread: AtomicU32::new(0),
        stop: AtomicBool::new(false),
    });
    let own = Arc::clone(&shared);
    std::thread::Builder::new()
        .name("press-watch".into())
        .spawn(move || {
            HANDLER.set(Some(handler));
            // SAFETY: 两个钩子都在本线程装、本线程卸，消息循环保证回调能被调度。
            unsafe { run(&own) }
        })?;
    Ok(Guard(shared))
}

unsafe fn run(shared: &Shared) {
    // SAFETY: 见 `install`。
    unsafe {
        let mut msg = MSG::default();
        // 先让线程有消息队列，再公布线程号，不然这时候投过来的 WM_QUIT 会丢
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        shared.thread.store(GetCurrentThreadId(), Ordering::SeqCst);
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let module = GetModuleHandleW(None).ok().map(|m| m.into());
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        if let Err(err) = &mouse {
            tracing::warn!("点外面收起：鼠标钩子没装上：{err}");
        }
        let foreground = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        if foreground.is_invalid() {
            tracing::warn!("点外面收起：前台变化的监听没装上");
        }
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(hook) = mouse {
            let _ = UnhookWindowsHookEx(hook);
        }
        if !foreground.is_invalid() {
            let _ = UnhookWinEvent(foreground);
        }
    }
}

fn report(at: Instant, on: Vec<u64>) {
    if let Some(handler) = HANDLER.get() {
        handler(Press { at, on });
    }
}

fn is_ours(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: 只读查询。
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid == GetCurrentProcessId()
    }
}

/// 按在 `pt` 上的是哪个窗口。`None` = 不算数（点了也不会换焦点的辅助窗口）；空的 = 别的程序
fn pressed_on(pt: POINT) -> Option<Vec<u64>> {
    // SAFETY: 都是只读查询，不给别的程序的窗口发消息。
    unsafe {
        let hit = WindowFromPoint(pt);
        if hit.is_invalid() {
            return Some(Vec::new());
        }
        let root = GetAncestor(hit, GA_ROOT);
        let root = if root.is_invalid() { hit } else { root };
        // 网页里弹出来的小窗口（下拉、提示）是浏览器进程的单独窗口，往上找主人才是我们的面板
        let owner = GetAncestor(hit, GA_ROOTOWNER);
        if is_ours(root) || (!owner.is_invalid() && is_ours(owner)) {
            return Some(vec![handle_of(root), handle_of(owner)]);
        }
        // 输入法的候选框、屏幕键盘：点了不抢焦点，用户是在往我们的输入框里打字，不是走开了。
        // 真的走开了的，前台会变，另一条路会报
        let style = GetWindowLongPtrW(root, GWL_EXSTYLE) as u32;
        if style & WS_EX_NOACTIVATE.0 != 0 {
            return None;
        }
        Some(Vec::new())
    }
}

/// 见 `platform::cursor_on_helper`
pub fn cursor_on_helper() -> bool {
    super::input::cursor_position().is_some_and(|(x, y)| pressed_on(POINT { x, y }).is_none())
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wparam.0 as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        )
    {
        // SAFETY: WH_MOUSE_LL 的 lparam 指向 MSLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        // 我们自己模拟的点击不算
        if info.dwExtraInfo != SYNTH_MARK {
            if let Some(on) = pressed_on(info.pt) {
                report(Instant::now(), on);
            }
        }
    }
    // SAFETY: 原样交给下一个钩子。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn foreground_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    time: u32,
) {
    // 通知是排队来的，来的时候前台可能已经又换成我们的了（浮层刚拿到焦点），只认现在还在别人那儿的
    // SAFETY: 无参数的查询。
    let (now, tick) = unsafe { (GetForegroundWindow(), GetTickCount()) };
    if hwnd.is_invalid() || now.is_invalid() || is_ours(hwnd) || is_ours(now) {
        return;
    }
    // 按事件发生的时刻算，不按收到的时刻：浮层显示之前的变化不算点了外面
    let age = Duration::from_millis(u64::from(tick.wrapping_sub(time)));
    let at = Instant::now();
    report(at.checked_sub(age).unwrap_or(at), Vec::new());
}
