//! 录屏时的键盘和滚轮：全局低级钩子只旁听（全部放行），按下的键显示在画面角落、滚动时画箭头。
//! 和长截图的钩子一样装在有消息循环的专用线程上，回调里只发一次 channel。
//! 鼠标键不在这里：录制每一拍直接问系统按着没有（`mouse_buttons`），不用监听。
//!
//! 全进程只有一份 `STATE`，带着代号：卸载时不等钩子线程退出（收尾不能被它拖住），录制和录制准备
//! 之间一前一后换着装，旧线程晚一点才走，它的回调和收尾看到代号不是自己的就什么都不动。

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MapVirtualKeyW, MAPVK_VK_TO_CHAR, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, GetSystemMetrics, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    SM_SWAPBUTTON, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_MOUSEWHEEL, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::error::{AppError, AppResult};
use crate::platform::types::RecordInput;

struct State {
    /// 第几次安装的
    gen: u64,
    tx: Sender<RecordInput>,
    /// 按着没松的键：低级钩子不区分自动重复，按住不放时重复来的按下不算
    down: HashSet<u32>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// 这个钩子线程是第几次安装的（低级钩子的回调就在装它的线程上跑）
    static GEN: Cell<u64> = const { Cell::new(0) };
}

/// 状态还是第 `gen` 次安装的就清掉；已经换成后面装的了就不动
fn clear(gen: u64) {
    let mut guard = STATE.lock();
    if guard.as_ref().is_some_and(|st| st.gen == gen) {
        *guard = None;
    }
}

pub struct Guard {
    gen: u64,
    thread_id: u32,
}

impl Drop for Guard {
    /// 状态当场清掉（之后的按键不再报），钩子由它自己的线程收到 WM_QUIT 后卸，不等它
    fn drop(&mut self) {
        clear(self.gen);
        // SAFETY: 向钩子线程投递 WM_QUIT，线程收到后卸载钩子并退出。
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Err(err) = posted {
            tracing::warn!("录屏的键盘监听没能通知卸载：{err}");
        }
    }
}

/// 现在按着哪几个鼠标键：第 0 位左键、第 1 位右键、第 2 位中键（左右手习惯换过键的按换过的算）
pub fn mouse_buttons() -> u8 {
    // SAFETY: 只读系统的按键状态。
    let pressed = |vk: u16| unsafe { GetAsyncKeyState(i32::from(vk)) } as u16 & 0x8000 != 0;
    // GetAsyncKeyState 看的是物理键
    // SAFETY: 只读系统设置。
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let (left, right) = if swapped {
        (VK_RBUTTON, VK_LBUTTON)
    } else {
        (VK_LBUTTON, VK_RBUTTON)
    };
    u8::from(pressed(left.0))
        | u8::from(pressed(right.0)) << 1
        | u8::from(pressed(VK_MBUTTON.0)) << 2
}

pub fn install(tx: Sender<RecordInput>) -> AppResult<Guard> {
    let gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
    *STATE.lock() = Some(State {
        gen,
        tx,
        down: HashSet::new(),
    });
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
    // 钩子线程自己的线程号：等就绪超时的时候靠它投 WM_QUIT 让线程退出
    let tid = Arc::new(AtomicU32::new(0));
    let thread_tid = Arc::clone(&tid);
    std::thread::Builder::new()
        .name("record-input".into())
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
                    Err("安装录屏的键盘监听失败".into())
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

/// 状态还是本线程装的那一份时才用它（回调里调）
fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE
        .lock()
        .as_mut()
        .filter(|st| st.gen == GEN.get())
        .map(f)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == WM_MOUSEWHEEL {
        // SAFETY: WH_MOUSE_LL 的 lparam 指向 MSLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        // 往上滚（离开用户）是正的；这里要的是往下滚为正
        let delta = i32::from((info.mouseData >> 16) as u16 as i16);
        if delta != 0 {
            with_state(|st| {
                let _ = st.tx.send(RecordInput::Scroll(-f64::from(delta) / 120.0));
            });
        }
    }
    // SAFETY: 原样交给下一个钩子。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: WH_KEYBOARD_LL 的 lparam 指向 KBDLLHOOKSTRUCT。
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = info.vkCode;
        match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                with_state(|st| {
                    // SAFETY: 只读系统的按键状态。
                    let pressed = |k: u32| unsafe { GetAsyncKeyState(k as i32) } as u16 & 0x8000 != 0;
                    forget_released(&mut st.down, vk, pressed);
                    // 按住不放的自动重复不算
                    if !st.down.insert(vk) {
                        return;
                    }
                    if let Some(label) = label(vk, &st.down) {
                        let _ = st.tx.send(RecordInput::Key(label));
                    }
                });
            }
            WM_KEYUP | WM_SYSKEYUP => {
                with_state(|st| st.down.remove(&vk));
            }
            _ => {}
        }
    }
    // SAFETY: 原样交给下一个钩子（只旁听，不吞键）。
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 修饰键的松开不一定收得到：Win+L 锁屏、Ctrl+Alt+Del、UAC 弹出来时按键去了安全桌面，低级钩子看不见，
/// 它就一直算按着 —— 之后按 Esc 报成 "Win+Esc"，录制准备认不出来，录制框退不掉。所以每次按下先按系统的
/// 状态核对一遍，其实没按着的剔掉。
///
/// 只剔修饰键：普通键被别的钩子吞掉时系统状态不会更新，也剔的话，按住不放的自动重复会一下下都当成新按下。
/// 正在按的这个（`vk`）不问：回调发生在它的系统状态更新之前，问了不准
fn forget_released(down: &mut HashSet<u32>, vk: u32, pressed: impl Fn(u32) -> bool) {
    down.retain(|&k| k == vk || modifier(k).is_none() || pressed(k));
}

/// 修饰键：VK 码 → 属于哪一个（Ctrl / Alt / Shift / Win）
fn modifier(vk: u32) -> Option<usize> {
    match vk {
        0x11 | 0xA2 | 0xA3 => Some(0),
        0x12 | 0xA4 | 0xA5 => Some(1),
        0x10 | 0xA0 | 0xA1 => Some(2),
        0x5B | 0x5C => Some(3),
        _ => None,
    }
}

const MODIFIER_NAMES: [&str; 4] = ["Ctrl", "Alt", "Shift", "Win"];

/// 不是普通字符的键：VK 码 → 显示的写法
fn special(vk: u32) -> Option<String> {
    Some(
        match vk {
            0x0D => "Enter",
            0x09 => "Tab",
            0x20 => "Space",
            0x08 => "Backspace",
            0x2E => "Delete",
            0x2D => "Insert",
            0x1B => "Esc",
            0x25 => "←",
            0x27 => "→",
            0x28 => "↓",
            0x26 => "↑",
            0x24 => "Home",
            0x23 => "End",
            0x21 => "PgUp",
            0x22 => "PgDn",
            0x2C => "PrtSc",
            0x14 => "CapsLock",
            0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
            0x60..=0x69 => return Some(format!("Num {}", vk - 0x60)),
            _ => return None,
        }
        .to_string(),
    )
}

/// 一次按键显示成什么：按着的修饰键 + 这个键，例如 Ctrl+Shift+S。只按修饰键不显示
fn label(vk: u32, down: &HashSet<u32>) -> Option<String> {
    if modifier(vk).is_some() {
        return None;
    }
    let key = match special(vk) {
        Some(s) => s,
        None => {
            // SAFETY: 只查键盘布局里这个键对应的字符。
            let ch = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0x7FFF;
            let ch = char::from_u32(ch).filter(|c| !c.is_control() && !c.is_whitespace())?;
            ch.to_uppercase().to_string()
        }
    };
    let mut held = [false; 4];
    for &d in down {
        if let Some(i) = modifier(d) {
            held[i] = true;
        }
    }
    let mut out: Vec<&str> = MODIFIER_NAMES
        .iter()
        .zip(held)
        .filter(|(_, h)| *h)
        .map(|(n, _)| *n)
        .collect();
    out.push(&key);
    Some(out.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_combine_held_modifiers() {
        let down: HashSet<u32> = [0xA2, 0xA0, 0x53].into_iter().collect();
        assert_eq!(label(0x53, &down).as_deref(), Some("Ctrl+Shift+S"));
        assert_eq!(label(0xA2, &down), None);
        let none = HashSet::new();
        assert_eq!(label(0x0D, &none).as_deref(), Some("Enter"));
        assert_eq!(label(0x71, &none).as_deref(), Some("F2"));
    }

    #[test]
    fn modifiers_released_behind_our_back_are_forgotten() {
        // Win+L 锁屏：Win 的松开没收到。按 Esc（0x1B）时系统说 Win 没按着，剔掉；Ctrl 真按着，留下
        let mut down: HashSet<u32> = [0x5B, 0xA2, 0x41].into_iter().collect();
        forget_released(&mut down, 0x1B, |k| k == 0xA2);
        // 普通键（0x41）不剔，哪怕系统说没按着
        assert_eq!(down, [0xA2, 0x41].into_iter().collect());
        // 正在按的就是修饰键：不问系统（那时还没更新），留着才认得出自动重复
        let mut down: HashSet<u32> = [0x5B].into_iter().collect();
        forget_released(&mut down, 0x5B, |_| false);
        assert!(down.contains(&0x5B));
    }
}
