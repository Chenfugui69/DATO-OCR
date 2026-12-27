//! 自己画的右键菜单（贴图用）：和程序别的地方一样的样子（图标、快捷键、深浅色），不是系统那种灰色的菜单。
//!
//! 贴图窗口只有图那么大，菜单画在贴图里会被裁掉，所以菜单是一个单独的小浮层窗口：
//! 贴图把菜单项交过来（`popmenu_open`），菜单窗口在鼠标那里弹出、量好自己多大再摆（`popmenu_place`，
//! 靠屏幕边时往里收 / 往上翻），点了哪项把编号发回给贴图（`popmenu-select` 事件），点别处或按 Esc 就收起。
//! 菜单项的内容 Rust 不管，原样转给菜单页面。
//!
//! 点别处收起有两条路：鼠标按在了别的地方（`outside`，不看焦点）；菜单窗口失焦（页面报上来）。只靠后一条不行：
//! 程序不在前台时菜单不一定拿得到键盘焦点，从来没有焦点就没有失焦，点哪里都收不掉。
//! 每弹一次编一个号：上一个菜单迟到的失焦带着旧编号来，不会把刚弹出来的新菜单关掉。

use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::AppResult;
use crate::platform::{self, FloatingKind};
use crate::{outside, wm};

pub const WINDOW: &str = "popmenu";
/// 托盘图标要的菜单（Windows）：选了哪项不发事件给窗口，直接交给 `tray::run`
pub const TRAY_OWNER: &str = "tray";

/// 菜单项、谁要的菜单、在哪弹（屏幕物理坐标）
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// 第几次弹出的
    pub seq: u64,
    pub owner: String,
    pub items: serde_json::Value,
    #[serde(skip)]
    at: (i32, i32),
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn ensure(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(w) = app.get_webview_window(WINDOW) {
        return Some(w);
    }
    let builder = wm::builder(app, WINDOW)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .inner_size(260.0, 360.0);
    match platform::build_floating(builder, FloatingKind::Popup) {
        Ok(w) => Some(w),
        Err(err) => {
            tracing::warn!("创建菜单窗口失败：{err}");
            None
        }
    }
}

/// 弹出菜单：`owner` 是要菜单的窗口（选了哪项发给它）
pub fn open(app: &AppHandle, owner: String, items: serde_json::Value) -> AppResult<()> {
    let at = platform::cursor_position().unwrap_or((0, 0));
    let seq = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let pending = Pending { seq, owner, items, at };
    *PENDING.lock() = Some(pending.clone());
    let ui = app.clone();
    app.run_on_main_thread(move || {
        if let Some(w) = ensure(&ui) {
            // 页面已经开着：直接把新的菜单项给它；刚建的窗口页面加载好后自己来取
            let _ = w.emit_to(WINDOW, "popmenu-items", pending);
        }
    })?;
    Ok(())
}

/// 菜单页面加载好了来取菜单项
pub fn items() -> Option<Pending> {
    PENDING.lock().clone()
}

/// 页面量好了自己多大（CSS 像素，含四周给阴影留的 `margin`）：在鼠标那里摆好、显示、拿焦点（方向键、Esc 要用）。
/// 摆的是菜单本身（不含阴影那圈）：菜单的角对准鼠标，阴影那圈可以伸到屏幕可用区外面
pub fn place(app: &AppHandle, width: f64, height: f64, margin: f64) -> AppResult<()> {
    let Some((seq, (x, y))) = PENDING.lock().as_ref().map(|p| (p.seq, p.at)) else {
        return Ok(());
    };
    let ui = app.clone();
    app.run_on_main_thread(move || {
        // 排队等主线程的工夫里菜单已经收了、或者又弹了新的：别把它再亮出来
        if PENDING.lock().as_ref().map(|p| p.seq) != Some(seq) {
            return;
        }
        let Some(w) = ui.get_webview_window(WINDOW) else { return };
        let monitor = wm::monitor_at(x, y);
        let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor);
        let (pw, ph) = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
        let m = (margin * scale).round() as i32;
        let area = monitor.map(|m| m.work_area);
        // 默认在鼠标右下；右边放不下往左翻，下面放不下往上翻
        let (mut left, mut top) = (x - m, y - m);
        if let Some(a) = area {
            if left + pw - m > a.right() {
                left = (x - pw + m).max(a.x - m);
            }
            if top + ph - m > a.bottom() {
                top = (y - ph + m).max(a.y - m);
            }
        }
        let _ = platform::set_bounds(&w, left, top, pw as u32, ph as u32);
        let _ = w.show();
        let _ = platform::take_focus(&w);
        // 显示了才开始盯：弹菜单的那一下右键这时已经按完了。展开子菜单会再走到这里，重复盯没关系
        outside::arm(&ui, WINDOW, &[], dismiss);
    })?;
    Ok(())
}

/// 选了一项：收起菜单，焦点还给要菜单的窗口（贴图里的表格：选完接着用键盘操作，选区也要画出来），
/// 再告诉它选了哪项。点别处收起的不走这里，不抢焦点
pub fn pick(app: &AppHandle, id: String) {
    let owner = PENDING.lock().take().map(|p| p.owner);
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        hide(&ui);
        let Some(owner) = owner else { return };
        if owner == TRAY_OWNER {
            crate::tray::run(&ui, &id);
            return;
        }
        if let Some(w) = ui.get_webview_window(&owner) {
            let _ = platform::take_focus(&w);
        }
        let _ = ui.emit_to(owner.as_str(), "popmenu-select", id);
    });
}

/// 菜单页面说不选了（失焦、按 Esc、点在菜单四周的透明边上）。`seq` 是它那时画着的第几个菜单，已经换了新的就不理；
/// 已经收了的也不理（点外面收起之后，失焦多半会再报一次）：再藏一遍的话，可能正好藏掉紧接着弹出来的新菜单
pub fn close(app: &AppHandle, seq: u64) {
    let owner = {
        let mut pending = PENDING.lock();
        if pending.as_ref().map(|p| p.seq) != Some(seq) {
            return;
        }
        pending.take().map(|p| p.owner)
    };
    // 菜单自己还拿着焦点（按 Esc 关的）：焦点还给要菜单的窗口；已经失焦了（点了别处）就不抢
    let still_focused = app
        .get_webview_window(WINDOW)
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false);
    finish(app, owner, still_focused);
}

/// 点了菜单外面（`outside` 报的）：收起。用户点了别处，焦点该去哪由那一下决定，这里不抢
fn dismiss(app: &AppHandle) {
    let owner = PENDING.lock().take().map(|p| p.owner);
    finish(app, owner, false);
}

/// 没选就关了：收起，并告诉要菜单的窗口（剪贴板面板在菜单开着时不因失焦收起，菜单关了它要重新看一眼焦点在不在自己这儿）
fn finish(app: &AppHandle, owner: Option<String>, give_focus: bool) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        hide(&ui);
        let Some(owner) = owner.filter(|o| o != TRAY_OWNER) else { return };
        if give_focus {
            if let Some(w) = ui.get_webview_window(&owner) {
                let _ = platform::take_focus(&w);
            }
        }
        let _ = ui.emit_to(owner.as_str(), "popmenu-closed", ());
    });
}

fn hide(app: &AppHandle) {
    outside::disarm(app, WINDOW);
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.hide();
    }
}
