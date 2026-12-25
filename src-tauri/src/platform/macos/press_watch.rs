//! 盯着鼠标按下和切换程序，给"点外面收起"用（见 `crate::outside`）。
//!
//! - 别的程序里的按下：全局监听。只看鼠标事件，不需要权限；收到就一定不在我们的窗口上。
//! - 我们自己窗口上的按下：本地监听，事件原样返回，不吞。
//! - ⌘Tab、点程序坞、切桌面：没有鼠标按在哪里可言，靠工作区的两个通知。
//!
//! 全都在主线程上回调。

use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSEvent, NSEventMask, NSRunningApplication, NSWorkspace,
    NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceApplicationKey,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSObjectProtocol};

use super::hook::Monitors;
use super::util::{encode_handle, on_main, on_main_async, own_pid};
use super::window_enum;
use crate::error::AppResult;
use crate::platform::Press;

type Handler = fn(Press);

/// 通知的登记凭证。只在主线程上用，这里只是带着它跨线程
struct Tokens(Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>);

// SAFETY: 只在主线程上创建和注销（见 `Guard::drop`）。
unsafe impl Send for Tokens {}

pub struct Guard {
    monitors: Option<Monitors>,
    tokens: Option<Tokens>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(monitors) = self.monitors.take() {
            monitors.remove();
        }
        if let Some(tokens) = self.tokens.take() {
            on_main_async(move |_| {
                let this = tokens;
                let center = NSWorkspace::sharedWorkspace().notificationCenter();
                for token in this.0 {
                    // SAFETY: 凭证是 addObserver 返回的，注销一次。
                    unsafe { center.removeObserver((*token).as_ref()) };
                }
            });
        }
    }
}

fn away() -> Press {
    Press {
        at: Instant::now(),
        on: Vec::new(),
    }
}

pub fn install(handler: Handler) -> AppResult<Guard> {
    let (monitors, tokens) = on_main(move |_| (monitors(handler), tokens(handler)));
    Ok(Guard {
        monitors: Some(monitors),
        tokens: Some(tokens),
    })
}

fn monitors(handler: Handler) -> Monitors {
    let mask =
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
    let mut list = Vec::new();
    let global = RcBlock::new(move |_: NonNull<NSEvent>| {
        // 在输入法的候选框、系统截图的蒙层上按的：不是走开了
        if !window_enum::cursor_on_helper() {
            handler(away());
        }
    });
    if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &global) {
        list.push(m);
    }
    let local = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: 回调期间事件对象有效；本地监听只在主线程上被调。
        let (e, mtm) = unsafe { (event.as_ref(), MainThreadMarker::new_unchecked()) };
        // 按下的窗口，和它一级一级的上级（面板自己弹出来的小窗口算面板的）
        let mut on = Vec::new();
        let mut window = e.window(mtm);
        while let Some(ns) = window {
            on.push(encode_handle(own_pid(), ns.windowNumber() as u32));
            window = ns.parentWindow();
        }
        handler(Press {
            at: Instant::now(),
            on,
        });
        event.as_ptr()
    });
    // SAFETY: 回调只在主线程被调用，返回的就是原事件。
    if let Some(m) = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) }
    {
        list.push(m);
    }
    Monitors(list)
}

fn tokens(handler: Handler) -> Tokens {
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let activated = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: 回调期间通知对象有效。
        let note = unsafe { note.as_ref() };
        // 激活的是我们自己（浮层里点了"打开主窗口"之类）不算走开
        // SAFETY: 系统的常量键。
        let own = note
            .userInfo()
            .and_then(|info| info.objectForKey(unsafe { NSWorkspaceApplicationKey }))
            .and_then(|app| app.downcast::<NSRunningApplication>().ok())
            .is_some_and(|app| app.processIdentifier() == own_pid());
        if !own {
            handler(away());
        }
    });
    let space = RcBlock::new(move |_: NonNull<NSNotification>| handler(away()));
    // SAFETY: 不指定对象和队列，回调在发通知的线程（主线程）上执行。
    unsafe {
        Tokens(vec![
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                None,
                &activated,
            ),
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceActiveSpaceDidChangeNotification),
                None,
                None,
                &space,
            ),
        ])
    }
}
