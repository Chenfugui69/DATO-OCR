//! "点了外面"：浮层（右键菜单、输入翻译、剪贴板面板、翻译面板）开着的时候，用户在它外面按下鼠标、
//! 或者切到别的程序 / 别的桌面，就告诉它一声。
//!
//! 浮层原来只靠"自己失焦"来收起。可是程序不在前台时，浮层不一定拿得到键盘焦点 —— 从来没有焦点就不会有
//! 失焦事件，点哪里都收不掉。这条路不看焦点，看鼠标真的按在了哪里。原来的失焦照样留着，两条路谁先到都行。
//!
//! 用法：显示浮层之后 [`arm`]，收起时 [`disarm`]。漏了 `disarm` 也不会出错（窗口是别的路藏起来的）：
//! 下一次按鼠标时发现窗口已经不在了，自己摘掉。只是那之前监听一直空挂着，所以能调的都要调。
//!
//! 系统监听（`platform::watch_presses`）只在有浮层开着时装着，全收了就卸，平时没有开销。
//!
//! 线程：表和监听只在主线程上动；回调也在主线程上，调的时候手上没有锁，回调里随便 `arm` / `disarm`。

use std::sync::OnceLock;
use std::time::Instant;

use parking_lot::Mutex;
use tauri::{AppHandle, Manager};

use crate::platform::{self, Press, PressWatchGuard};

type Callback = fn(&AppHandle);

#[derive(Clone, Copy)]
struct Entry {
    label: &'static str,
    friends: &'static [&'static str],
    on_outside: Callback,
    since: Instant,
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static WATCH: Mutex<Option<PressWatchGuard>> = Mutex::new(None);
/// 监听的回调里要用
static APP: OnceLock<AppHandle> = OnceLock::new();

/// 浮层 `label` 显示出来了，开始盯着。按在 `friends` 这几个窗口上不算外面（菜单是从面板里弹出来的、
/// 提示条上的按钮）。已经盯着的只更新，不重装监听。
///
/// `on_outside` 每次按在外面都会调，直到窗口收起：钉住了的面板可以不理，之后松开了照样有下一次。
pub fn arm(
    app: &AppHandle,
    label: &'static str,
    friends: &'static [&'static str],
    on_outside: Callback,
) {
    let _ = APP.set(app.clone());
    let _ = app.run_on_main_thread(move || {
        {
            let mut entries = ENTRIES.lock();
            entries.retain(|e| e.label != label);
            entries.push(Entry {
                label,
                friends,
                on_outside,
                since: Instant::now(),
            });
        }
        let installed = WATCH.lock().is_some();
        if !installed {
            match platform::watch_presses(on_press) {
                Ok(guard) => *WATCH.lock() = Some(guard),
                // 还有失焦那条路，不算大事
                Err(err) => tracing::warn!("点外面收起的监听没装上：{err}"),
            }
        }
    });
}

/// 浮层收起了，不用再盯。没盯着也可以调
pub fn disarm(app: &AppHandle, label: &'static str) {
    let _ = app.run_on_main_thread(move || {
        let empty = {
            let mut entries = ENTRIES.lock();
            entries.retain(|e| e.label != label);
            entries.is_empty()
        };
        if empty {
            // 先拿出来再丢：丢的时候会去卸系统监听，别拿着锁
            let guard = WATCH.lock().take();
            drop(guard);
        }
    });
}

/// 平台那边报上来的。Windows 在钩子线程上（必须马上返回），macOS 已经在主线程上（当场就处理完，
/// 赶在这一下鼠标被派给窗口之前：菜单开着时在贴图上再点右键，旧的先收、新的再开）
fn on_press(press: Press) {
    if let Some(app) = APP.get() {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || fire(&ui, &press));
    }
}

fn fire(app: &AppHandle, press: &Press) {
    // 抄一份出来：回调里会 arm / disarm。后开的先收（菜单在面板之前），面板才知道菜单已经关了
    let entries: Vec<Entry> = ENTRIES.lock().iter().rev().copied().collect();
    for entry in entries {
        // 是在浮层显示之前按下的（把它点出来的那一下），这时才轮到处理
        if press.at < entry.since {
            continue;
        }
        let shown = app
            .get_webview_window(entry.label)
            .is_some_and(|w| w.is_visible().unwrap_or(false));
        if !shown {
            disarm(app, entry.label);
            continue;
        }
        let handle = |label: &str| {
            app.get_webview_window(label)
                .and_then(|w| platform::native_handle(&w).ok())
        };
        if inside(&press.on, entry.label, entry.friends, handle) {
            continue;
        }
        tracing::debug!(
            label = entry.label,
            own = !press.on.is_empty(),
            "点了浮层外面"
        );
        (entry.on_outside)(app);
    }
}

/// 按在了浮层自己或者它的朋友上。`on` 是按下的那个窗口和它的上级，空的 = 别的程序 / 切走了
fn inside(on: &[u64], label: &str, friends: &[&str], handle: impl Fn(&str) -> Option<u64>) -> bool {
    !on.is_empty()
        && std::iter::once(&label)
            .chain(friends)
            .filter_map(|l| handle(l))
            .any(|h| on.contains(&h))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(label: &str) -> Option<u64> {
        match label {
            "clipboard" => Some(1),
            "popmenu" => Some(2),
            "pin-a" => Some(3),
            _ => None,
        }
    }

    #[test]
    fn friends_are_not_outside() {
        let friends = ["popmenu", "没建过的窗口"];
        assert!(inside(&[1], "clipboard", &friends, handle));
        assert!(inside(&[2], "clipboard", &friends, handle));
        assert!(!inside(&[3], "clipboard", &friends, handle));
        // 反过来不成立：点菜单底下的面板，菜单要收
        assert!(!inside(&[1], "popmenu", &[], handle));
    }

    /// 面板自己弹出来的小窗口（下拉、日期选择……）算在面板上
    #[test]
    fn a_child_window_counts_as_its_parent() {
        assert!(inside(&[99, 1], "clipboard", &[], handle));
    }

    #[test]
    fn another_app_is_always_outside() {
        assert!(!inside(&[], "clipboard", &["popmenu"], handle));
    }
}
