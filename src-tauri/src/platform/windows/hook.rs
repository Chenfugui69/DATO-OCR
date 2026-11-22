//! 长截图用的全局低级钩子（规格 03 §3.1、07 §4.6）。
//!
//! 三条硬性要求：
//! 1. 钩子装在**有消息循环的专用线程**上（不能是 UI 线程，会被 UI 卡住）
//! 2. 回调必须极快返回（系统 LowLevelHooksTimeout 默认 300ms，超时会被静默摘掉），
//!    回调里只做一次 channel 发送
//! 3. 会话结束必须 `UnhookWindowsHookEx`，全局钩子不卸会拖慢整个系统的输入
//!
//! 鼠标事件全部放行（用户要滚动下面的页面）；键盘只吞 Enter / Esc / Backspace ——
//! 长截图期间遮罩是鼠标穿透的、拿不到焦点，这三个键必须由我们截获。
//!
//! 自动滚动：别的键、鼠标按下都报上去用来打断它（照常放行），空格只在自动滚动进行中才吞；
//! 我们自己 SendInput 发的鼠标事件带 `SYNTH_MARK`，在这里认出来，不算用户的操作。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::Mutex;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use super::input::SYNTH_MARK;
use crate::error::{AppError, AppResult};
use crate::platform::{HookEvent, HookKey};

static TX: Mutex<Option<Sender<HookEvent>>> = Mutex::new(None);
/// 自动滚动进行中：空格归我们（用来暂停），不交给页面（页面收到空格会翻一整屏，拼接就跟丢了）
static SWALLOW_SPACE: AtomicBool = AtomicBool::new(false);

pub fn set_swallow_space(on: bool) {
    SWALLOW_SPACE.store(on, Ordering::SeqCst);
}

pub struct Guard {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: 向钩子线程投递 WM_QUIT，线程收到后卸载钩子并退出。
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        *TX.lock() = None;
        SWALLOW_SPACE.store(false, Ordering::SeqCst);
    }
}

pub fn install(tx: Sender<HookEvent>) -> AppResult<Guard> {
    *TX.lock() = Some(tx);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
    // 钩子线程自己的线程号：等就绪超时的时候靠它投 WM_QUIT 让线程退出
    let tid = Arc::new(AtomicU32::new(0));
    let thread_tid = Arc::clone(&tid);
    let handle = std::thread::Builder::new()
        .name("input-hook".into())
        .spawn(move || {
            let tid = thread_tid;
            // SAFETY: 钩子在本线程安装和卸载，消息循环保证回调能被调度。
            unsafe {
                let module = GetModuleHandleW(None).ok().map(|m| m.into());
                tid.store(GetCurrentThreadId(), Ordering::SeqCst);
                let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
                let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
                let ok = mouse.is_ok() && keyboard.is_ok();
                let sent = ready_tx.send(if ok {
                    Ok(GetCurrentThreadId())
                } else {
                    Err("安装全局钩子失败".into())
                });
                // 只装上一个，或者等的那头已经超时走了（发不出去）：把装上的那个卸掉再退出，
                // 不然半装的全局钩子没人管，一直拖着整个系统的输入
                if !ok || sent.is_err() {
                    if let Ok(h) = mouse {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    if let Ok(h) = keyboard {
                        let _ = UnhookWindowsHookEx(h);
                    }
                    return;
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if let Ok(h) = mouse {
                    let _ = UnhookWindowsHookEx(h);
                }
                if let Ok(h) = keyboard {
                    let _ = UnhookWindowsHookEx(h);
                }
            }
        })?;
    let thread_id = match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(id)) => id,
        Ok(Err(err)) => {
            *TX.lock() = None;
            return Err(AppError::Msg(err));
        }
        Err(_) => {
            // 线程卡住了：已经进了消息循环的话投 WM_QUIT 让它卸钩子退出；还没走到那一步的，
            // 它之后发就绪时发现这头已经不等了（接收端随本函数返回丢掉），自己卸掉退出
            let id = tid.load(Ordering::SeqCst);
            if id != 0 {
                // SAFETY: 只是往那个线程的消息队列投一条消息，线程不在了就返回失败
                unsafe {
                    let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            *TX.lock() = None;
            return Err(AppError::msg("钩子线程没有响应"));
        }
    };
    Ok(Guard {
        thread_id,
        handle: Some(handle),
    })
}

fn emit(event: HookEvent) {
    if let Some(tx) = TX.lock().as_ref() {
        let _ = tx.send(event);
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: WH_MOUSE_LL 的 lparam 指向 MSLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        // 自动滚动自己发的（见 `input::SYNTH_MARK`）
        let ours = info.dwExtraInfo == SYNTH_MARK;
        match wparam.0 as u32 {
            WM_MOUSEWHEEL => emit(HookEvent::Wheel {
                delta: i32::from((info.mouseData >> 16) as u16 as i16),
                x: info.pt.x,
                y: info.pt.y,
                injected: ours,
            }),
            // 自动滚动时指针临时挪过去又挪回来，不算移动（否则会来回开关遮罩的鼠标穿透）
            WM_MOUSEMOVE if !ours => emit(HookEvent::MouseMove {
                x: info.pt.x,
                y: info.pt.y,
            }),
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if !ours => {
                emit(HookEvent::MouseDown {
                    x: info.pt.x,
                    y: info.pt.y,
                })
            }
            _ => {}
        }
    }
    // SAFETY: 原样交给下一个钩子。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: WH_KEYBOARD_LL 的 lparam 指向 KBDLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let key = match info.vkCode {
            0x0D => Some(HookKey::Enter),
            0x1B => Some(HookKey::Escape),
            0x08 => Some(HookKey::Backspace),
            _ => None,
        };
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if let Some(key) = key {
            if down {
                emit(HookEvent::Key(key));
                return LRESULT(1);
            }
            if up {
                return LRESULT(1);
            }
        } else if info.vkCode == 0x20 {
            // 空格：报上去（自动滚动时暂停）；只有自动滚动进行中才吞掉
            if down {
                emit(HookEvent::Key(HookKey::Space));
            }
            if (down || up) && SWALLOW_SPACE.load(Ordering::SeqCst) {
                return LRESULT(1);
            }
        } else if down {
            // 其他键只用来打断自动滚动，照常放行
            emit(HookEvent::Key(HookKey::Other));
        }
    }
    // SAFETY: 原样交给下一个钩子。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
