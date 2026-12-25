//! 录屏时的键盘和滚轮：系统级事件监听（和划词监听一样的做法），按下的键显示在画面角落、滚动时画箭头。
//! 别的程序的按键要有「辅助功能」权限才收得到，没有就什么都不来（不报错）。
//! 焦点在我们自己别的窗口里时只听一个键：不带修饰键的 Esc（见 `install` 里的本地监听）。
//! 鼠标键不在这里：录制每一拍直接问系统按着没有（`mouse_buttons`），不用监听。
//!
//! 监听的移除要排到主线程上，不等它；`TX` 带着代号，换着装时旧监听的回调和收尾不碰后面装的那份。

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;

use block2::RcBlock;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};
use parking_lot::Mutex;

use super::ffi;
use super::hook::Monitors;
use super::util::on_main;
use crate::error::AppResult;
use crate::platform::types::RecordInput;

/// 第几次安装的、事件发给谁
static TX: Mutex<Option<(u64, Sender<RecordInput>)>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

pub struct Guard {
    gen: u64,
    monitors: Option<Monitors>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        {
            let mut tx = TX.lock();
            if tx.as_ref().is_some_and(|(gen, _)| *gen == self.gen) {
                *tx = None;
            }
        }
        if let Some(m) = self.monitors.take() {
            m.remove();
        }
    }
}

/// 现在按着哪几个鼠标键：第 0 位左键、第 1 位右键、第 2 位中键
pub fn mouse_buttons() -> u8 {
    // SAFETY: 只读系统的按键状态
    unsafe {
        u8::from(ffi::CGEventSourceButtonState(
            ffi::kCGEventSourceStateCombinedSessionState,
            ffi::kCGMouseButtonLeft,
        )) | u8::from(ffi::CGEventSourceButtonState(
            ffi::kCGEventSourceStateCombinedSessionState,
            ffi::kCGMouseButtonRight,
        )) << 1
            | u8::from(ffi::CGEventSourceButtonState(
                ffi::kCGEventSourceStateCombinedSessionState,
                ffi::kCGMouseButtonCenter,
            )) << 2
    }
}

/// 不是普通字符的键：按键码 → 显示的写法
fn special(code: u16) -> Option<&'static str> {
    Some(match code {
        36 | 76 => "⏎",
        48 => "⇥",
        49 => "Space",
        51 => "⌫",
        117 => "⌦",
        53 => "Esc",
        123 => "←",
        124 => "→",
        125 => "↓",
        126 => "↑",
        115 => "Home",
        119 => "End",
        116 => "PgUp",
        121 => "PgDn",
        122 => "F1",
        120 => "F2",
        99 => "F3",
        118 => "F4",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        100 => "F8",
        101 => "F9",
        109 => "F10",
        103 => "F11",
        111 => "F12",
        _ => return None,
    })
}

fn label(event: &NSEvent) -> Option<String> {
    let flags = event.modifierFlags();
    let mut out = String::new();
    for (flag, sym) in [
        (NSEventModifierFlags::Control, "⌃"),
        (NSEventModifierFlags::Option, "⌥"),
        (NSEventModifierFlags::Shift, "⇧"),
        (NSEventModifierFlags::Command, "⌘"),
    ] {
        if flags.contains(flag) {
            out.push_str(sym);
        }
    }
    let key = match special(event.keyCode()) {
        Some(s) => s.to_string(),
        None => event
            .charactersIgnoringModifiers()
            .map(|s| s.to_string().to_uppercase())
            .filter(|s| !s.trim().is_empty())?,
    };
    out.push_str(&key);
    Some(out)
}

/// 单独按下的 Esc（按着修饰键的不算）
fn plain_escape(code: u16, flags: NSEventModifierFlags) -> bool {
    special(code) == Some("Esc")
        && !flags.intersects(
            NSEventModifierFlags::Control
                | NSEventModifierFlags::Option
                | NSEventModifierFlags::Shift
                | NSEventModifierFlags::Command,
        )
}

fn handle(gen: u64, event: &NSEvent) {
    let Some(tx) = TX
        .lock()
        .as_ref()
        .filter(|(g, _)| *g == gen)
        .map(|(_, tx)| tx.clone())
    else {
        return;
    };
    let input = match event.r#type() {
        // 按住不放的自动重复不算
        NSEventType::KeyDown if !event.isARepeat() => label(event).map(RecordInput::Key),
        NSEventType::ScrollWheel => {
            let dy = event.scrollingDeltaY();
            (dy.abs() > 0.1).then_some(RecordInput::Scroll(-dy))
        }
        _ => None,
    };
    if let Some(i) = input {
        let _ = tx.send(i);
    }
}

pub fn install(tx: Sender<RecordInput>) -> AppResult<Guard> {
    let gen = NEXT_GEN.fetch_add(1, Ordering::SeqCst);
    *TX.lock() = Some((gen, tx));
    let mask = NSEventMask::KeyDown | NSEventMask::ScrollWheel;
    let monitors = on_main(move |_| {
        let mut list = Vec::new();
        let global = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: 回调期间事件对象有效。
            handle(gen, unsafe { event.as_ref() });
        });
        if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global) {
            list.push(m);
        }
        // 全局监听只收得到发给别的程序的事件。焦点在我们自己别的窗口（主窗口、设置、AI）上时按 Esc，遮罩页面和
        // 全局监听都收不到，录制框就收不掉。所以再装一个本地的，但只报单独的 Esc，别的键一概不报：录制中用的
        // 也是这一份，开着按键显示时，用户在设置里输入的密钥会一个个画进录像。事件原样返回，不吞
        let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: 回调期间事件对象有效。
            let e = unsafe { event.as_ref() };
            if plain_escape(e.keyCode(), e.modifierFlags()) {
                handle(gen, e);
            }
            event.as_ptr()
        });
        // SAFETY: 回调只在主线程被调用，返回的就是原事件。
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &local)
        };
        if let Some(m) = monitor {
            list.push(m);
        }
        Monitors(list)
    });
    Ok(Guard {
        gen,
        monitors: Some(monitors),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_escape_is_heard_in_our_own_windows() {
        assert!(plain_escape(53, NSEventModifierFlags::empty()));
        // 大写锁定不算修饰键
        assert!(plain_escape(53, NSEventModifierFlags::CapsLock));
        for flag in [
            NSEventModifierFlags::Control,
            NSEventModifierFlags::Option,
            NSEventModifierFlags::Shift,
            NSEventModifierFlags::Command,
        ] {
            assert!(!plain_escape(53, flag));
        }
        // 别的键（字母 A、回车）一概不报
        assert!(!plain_escape(0, NSEventModifierFlags::empty()));
        assert!(!plain_escape(36, NSEventModifierFlags::empty()));
    }
}
