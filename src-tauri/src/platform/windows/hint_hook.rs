//! 验证码小条上的点击（见 `platform::set_click_areas`）。
//!
//! 小条的窗口整个是鼠标穿透的，点得到靠这里：亮着的时候装一个 `WH_MOUSE_LL`，点在小条上的按下、松开都吞掉，
//! 再告诉上层点了第几块。这么做是因为 WebView2 在不激活的窗口里被点时可能把键盘焦点抢走，
//! 用户的光标就从输入框里没了 —— 和划词按钮（`selection_hook`）是同一个办法。
//! 收起就卸掉，平时没有这个钩子。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_MOUSE_LL, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use super::input::SYNTH_MARK;
use crate::platform::ClickAreas;

struct Live {
    app: AppHandle,
    areas: ClickAreas,
    pressed: fn(&AppHandle, usize),
    /// 吞掉了哪个键的按下，对应的松开也要吞（按左、右、中键分位）
    held: u32,
    hook: Arc<Hook>,
}

struct Hook {
    /// 钩子线程的线程号，0 = 还没起来
    thread: AtomicU32,
    stop: AtomicBool,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

pub fn set(window: &WebviewWindow, areas: Option<&ClickAreas>, pressed: fn(&AppHandle, usize)) {
    let _ = window.set_ignore_cursor_events(true);
    let mut live = LIVE.lock();
    let Some(areas) = areas else {
        if let Some(old) = live.take() {
            stop(&old.hook);
        }
        return;
    };
    if let Some(now) = live.as_mut() {
        now.areas = areas.clone();
        return;
    }
    let hook = Arc::new(Hook { thread: AtomicU32::new(0), stop: AtomicBool::new(false) });
    *live = Some(Live { app: window.app_handle().clone(), areas: areas.clone(), pressed, held: 0, hook: hook.clone() });
    drop(live);
    let spawned = std::thread::Builder::new().name("code-hint-mouse".into()).spawn(move || {
        // SAFETY: 钩子在本线程装、本线程卸，消息循环保证回调能被调度。
        unsafe { run(&hook) }
    });
    if spawned.is_err() {
        LIVE.lock().take();
    }
}

/// 只说一声，不等那条线程（这里是 UI 线程）
fn stop(hook: &Hook) {
    hook.stop.store(true, Ordering::SeqCst);
    let id = hook.thread.load(Ordering::SeqCst);
    if id != 0 {
        // SAFETY: 只是往那个线程的消息队列投一条消息；线程不在了就返回失败。
        let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

unsafe fn run(hook: &Hook) {
    // SAFETY: 见 `set`。
    unsafe {
        let mut msg = MSG::default();
        // 先让线程有消息队列，再公布线程号，不然这时候投过来的 WM_QUIT 会丢
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        hook.thread.store(GetCurrentThreadId(), Ordering::SeqCst);
        if hook.stop.load(Ordering::SeqCst) {
            return;
        }
        let module = GetModuleHandleW(None).ok().map(|m| m.into());
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        if let Err(err) = &mouse {
            tracing::warn!("验证码小条：鼠标钩子没装上，点不到：{err}");
        }
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Ok(h) = mouse {
            let _ = UnhookWindowsHookEx(h);
        }
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: WH_MOUSE_LL 的 lparam 指向 MSLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if info.dwExtraInfo != SYNTH_MARK && swallow(wparam.0 as u32, info.pt.x, info.pt.y) {
            return LRESULT(1);
        }
    }
    // SAFETY: 原样交给下一个钩子。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 返回 true = 吞掉。钩子的回调要马上返回：点了哪块另起线程去说
fn swallow(msg: u32, x: i32, y: i32) -> bool {
    let (button, down) = match msg {
        WM_LBUTTONDOWN => (1, true),
        WM_LBUTTONUP => (1, false),
        WM_RBUTTONDOWN => (2, true),
        WM_RBUTTONUP => (2, false),
        WM_MBUTTONDOWN => (4, true),
        WM_MBUTTONUP => (4, false),
        // 移动、滚轮照常：在小条上滚，滚的还是底下的网页
        _ => return false,
    };
    let mut live = LIVE.lock();
    let Some(live) = live.as_mut() else { return false };
    if !down {
        let held = live.held & button != 0;
        live.held &= !button;
        return held;
    }
    if !live.areas.panel.contains_point(x, y) {
        return false;
    }
    live.held |= button;
    let part = live.areas.parts.iter().rposition(|r| r.contains_point(x, y));
    if let Some(part) = part.filter(|_| button == 1) {
        let (app, pressed) = (live.app.clone(), live.pressed);
        std::thread::spawn(move || pressed(&app, part));
    }
    true
}
