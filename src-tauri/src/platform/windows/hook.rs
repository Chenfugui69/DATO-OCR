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
//!
//! 卸载时不等钩子线程退出（收尾不能被它拖住）：`TX` 带着代号，旧线程晚一点才走，它的回调看到
//! 代号不是自己的就只放行，不吞键也不报。

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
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

/// 第几次安装的、事件发给谁
static TX: Mutex<Option<(u64, Sender<HookEvent>)>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// 这个钩子线程是第几次安装的（低级钩子的回调就在装它的线程上跑）
    static GEN: Cell<u64> = const { Cell::new(0) };
}

/// Enter / Esc / Backspace 还吞不吞（见 `platform::set_longshot_keys_capture`）
static SWALLOW_KEYS: AtomicBool = AtomicBool::new(true);

pub fn set_swallow_keys(on: bool) {
    SWALLOW_KEYS.store(on, Ordering::SeqCst);
}

/// 还是第 `gen` 次安装的就清掉；已经换成后面装的了就不动
fn clear(gen: u64) {
    let mut guard = TX.lock();
    if guard.as_ref().is_some_and(|(g, _)| *g == gen) {
        *guard = None;
        SWALLOW_SPACE.store(false, Ordering::SeqCst);
    }
}

/// 自动滚动进行中：空格归我们（用来暂停），不交给页面（页面收到空格会翻一整屏，拼接就跟丢了）
static SWALLOW_SPACE: AtomicBool = AtomicBool::new(false);

pub fn set_swallow_space(on: bool) {
    SWALLOW_SPACE.store(on, Ordering::SeqCst);
}

pub struct Guard {
    gen: u64,
    thread_id: u32,
}

impl Drop for Guard {
    /// 先清状态（键当场就不吞了），钩子由它自己的线程收到 WM_QUIT 后卸，不等它
    fn drop(&mut self) {
        clear(self.gen);
        // SAFETY: 向钩子线程投递 WM_QUIT，线程收到后卸载钩子并退出。
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Err(err) = posted {
            tracing::warn!("长截图的输入钩子没能通知卸载：{err}");
        }
    }
}

pub fn install(tx: Sender<HookEvent>) -> AppResult<Guard> {
    let gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
    *TX.lock() = Some((gen, tx));
    SWALLOW_KEYS.store(true, Ordering::SeqCst);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
    // 钩子线程自己的线程号：等就绪超时的时候靠它投 WM_QUIT 让线程退出
    let tid = Arc::new(AtomicU32::new(0));
    let thread_tid = Arc::clone(&tid);
    std::thread::Builder::new()
        .name("input-hook".into())
        .spawn(move || {
            let tid = thread_tid;
            GEN.set(gen);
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
        })
        .inspect_err(|_| clear(gen))?;
    let thread_id = match ready_rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(id)) => id,
        Ok(Err(err)) => {
            clear(gen);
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
            clear(gen);
            return Err(AppError::msg("钩子线程没有响应"));
        }
    };
    Ok(Guard { gen, thread_id })
}

/// 报一个事件。返回这个钩子线程还算不算数（已经卸载、换成后面装的了就不算）
fn emit(event: HookEvent) -> bool {
    match TX.lock().as_ref() {
        Some((gen, tx)) if *gen == GEN.get() => {
            let _ = tx.send(event);
            true
        }
        _ => false,
    }
}

/// 同 [`emit`]，只问不报（松开键时用）
fn current() -> bool {
    TX.lock()
        .as_ref()
        .is_some_and(|(gen, _)| *gen == GEN.get())
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: WH_MOUSE_LL 的 lparam 指向 MSLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        // 自动滚动自己发的（见 `input::SYNTH_MARK`）
        let ours = info.dwExtraInfo == SYNTH_MARK;
        match wparam.0 as u32 {
            WM_MOUSEWHEEL => {
                emit(HookEvent::Wheel {
                    delta: i32::from((info.mouseData >> 16) as u16 as i16),
                    x: info.pt.x,
                    y: info.pt.y,
                    injected: ours,
                });
            }
            // 自动滚动时指针临时挪过去又挪回来，不算移动（否则会来回开关遮罩的鼠标穿透）
            WM_MOUSEMOVE if !ours => {
                emit(HookEvent::MouseMove {
                    x: info.pt.x,
                    y: info.pt.y,
                });
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if !ours => {
                emit(HookEvent::MouseDown {
                    x: info.pt.x,
                    y: info.pt.y,
                });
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
            let alive = if down {
                emit(HookEvent::Key(key))
            } else {
                up && current()
            };
            // 照样报上去，但采集线程卡住时不吞：没人处理，吞了整个系统的这三个键都失灵
            if alive && SWALLOW_KEYS.load(Ordering::SeqCst) {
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
