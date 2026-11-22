//! 托盘图标与菜单。

use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;

use crate::error::AppResult;
use crate::hotkeys::{self, HotkeyAction};
use crate::platform;
use crate::state::state;
use crate::wm;

/// 托盘菜单（系统菜单那份；Windows 右键弹的是 `open_menu` 现画的，不用这个）
fn build_menu(app: &AppHandle) -> AppResult<Menu<tauri::Wry>> {
    let hk = state(app).settings.read().hotkeys.clone();
    let label = platform::menu_label;
    // 菜单上的字跟着界面语言（改语言后会重建菜单）
    let tr = crate::i18n::localize;
    let capture = MenuItem::with_id(
        app,
        "capture",
        label(&tr("截图"), &hk.capture),
        true,
        None::<&str>,
    )?;
    let instant = MenuItem::with_id(
        app,
        "instant",
        label(&tr("瞬间截屏"), &hk.instant),
        true,
        None::<&str>,
    )?;
    let longshot = MenuItem::with_id(
        app,
        "longshot",
        label(&tr("长截图"), &hk.longshot),
        true,
        None::<&str>,
    )?;
    let delayed = MenuItem::with_id(app, "capture-delayed", tr("延时 3 秒截图"), true, None::<&str>)?;
    let ocr = MenuItem::with_id(app, "ocr", label(&tr("识字"), &hk.ocr), true, None::<&str>)?;
    let clip = MenuItem::with_id(
        app,
        "clipboard",
        label(&tr("剪贴板"), &hk.clipboard),
        true,
        None::<&str>,
    )?;
    // 剪贴板的暂停记录（暂停着就换成"恢复"）、顺序粘贴的队列（有才显示）
    let clip_state = crate::clipboard::status::status();
    let clip_resume = clip_state
        .paused
        .then(|| MenuItem::with_id(app, "clip-resume", resume_label(&clip_state), true, None::<&str>))
        .transpose()?;
    let clip_pause = if clip_state.paused {
        None
    } else {
        let items = [
            MenuItem::with_id(app, "clip-pause-10", tr("10 分钟"), true, None::<&str>)?,
            MenuItem::with_id(app, "clip-pause-60", tr("1 小时"), true, None::<&str>)?,
            MenuItem::with_id(app, "clip-pause-forever", tr("直到我恢复"), true, None::<&str>)?,
        ];
        let refs: Vec<&dyn IsMenuItem<tauri::Wry>> = items.iter().map(|i| i as &dyn IsMenuItem<tauri::Wry>).collect();
        Some(Submenu::with_id_and_items(app, "clip-pause", tr("暂停记录剪贴板"), true, &refs)?)
    };
    let clip_queue = (clip_state.queue > 0)
        .then(|| MenuItem::with_id(app, "clip-queue-clear", queue_label(clip_state.queue), true, None::<&str>))
        .transpose()?;
    let ai = MenuItem::with_id(app, "ai", label(&tr("AI 对话"), &hk.ai), true, None::<&str>)?;
    let input_tr = MenuItem::with_id(
        app,
        "input-translate",
        label(&tr("输入翻译"), &hk.input_translate),
        true,
        None::<&str>,
    )?;
    let pin_clip = MenuItem::with_id(
        app,
        "pin-clipboard",
        label(&tr("贴出剪贴板图片"), &hk.pin_clipboard),
        true,
        None::<&str>,
    )?;
    let restore_pin = MenuItem::with_id(app, "restore-pin", tr("恢复刚关闭的贴图"), true, None::<&str>)?;
    let release_pins = MenuItem::with_id(
        app,
        "release-pins",
        tr("取消贴图的鼠标穿透"),
        true,
        None::<&str>,
    )?;
    let sep_pins = PredefinedMenuItem::separator(app)?;
    let show = MenuItem::with_id(app, "show", tr("打开主窗口"), true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", tr("设置…"), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr("退出 DATO OCR"), true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let mut items: Vec<&dyn IsMenuItem<tauri::Wry>> = vec![&capture, &delayed, &instant, &longshot, &ocr, &clip];
    if let Some(i) = &clip_resume {
        items.push(i);
    }
    if let Some(i) = &clip_pause {
        items.push(i);
    }
    if let Some(i) = &clip_queue {
        items.push(i);
    }
    items.extend([
        &input_tr as &dyn IsMenuItem<tauri::Wry>,
        &ai,
        &sep_pins,
        &pin_clip,
        &restore_pin,
        &release_pins,
        &sep1,
        &show,
        &settings,
        &sep2,
        &quit,
    ]);
    let menu = Menu::with_items(app, &items)?;
    Ok(menu)
}

/// "恢复记录剪贴板"：定时暂停的带上几点自动恢复
fn resume_label(st: &crate::clipboard::status::Status) -> String {
    let at = st
        .paused_until
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string());
    match at {
        Some(at) => crate::i18n::localize(&format!("恢复记录剪贴板（{at} 自动恢复）")).into_owned(),
        None => crate::i18n::localize("恢复记录剪贴板").into_owned(),
    }
}

fn queue_label(n: usize) -> String {
    crate::i18n::localize(&format!("顺序粘贴还剩 {n} 条 · 清空")).into_owned()
}

pub fn build(app: &AppHandle) -> AppResult<()> {
    let menu = build_menu(app)?;
    let builder = TrayIconBuilder::with_id("main-tray").tooltip("DATO OCR");
    // Windows 右键弹的是自己画的菜单（open_menu），不挂系统菜单
    #[cfg(not(windows))]
    let builder = builder.menu(&menu);
    #[cfg(windows)]
    let _ = &menu;
    let mut builder = builder
        .show_menu_on_left_click(platform::tray_menu_on_left_click())
        .on_menu_event(|app, event| run(app, event.id.as_ref()))
        .on_tray_icon_event(|tray, event| {
            if platform::tray_menu_on_left_click() {
                return;
            }
            // Windows：右键弹自己画的菜单（系统菜单是老式样子，图标、圆角、深浅色都跟程序别处不一样）
            #[cfg(windows)]
            if let TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_menu(tray.app_handle());
                return;
            }
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                wm::show_main(tray.app_handle(), None);
            }
        });
    if platform::tray_icon_is_template() {
        // 菜单栏里用单色图标（只看透明度），系统按菜单栏的深浅自动上色
        builder = builder
            .icon(tauri::include_image!("icons/tray.png"))
            .icon_as_template(true);
    } else if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// 菜单项选了哪个（系统菜单、自己画的菜单都走这里）
pub fn run(app: &AppHandle, id: &str) {
    match id {
        "capture" => hotkeys::dispatch(app, HotkeyAction::Capture),
        // 延时截图：先去把菜单、悬停提示之类点出来，3 秒后再冻结画面
        "capture-delayed" => {
            let app = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(3));
                hotkeys::dispatch(&app, HotkeyAction::Capture);
            });
        }
        "instant" => hotkeys::dispatch(app, HotkeyAction::Instant),
        "longshot" => hotkeys::dispatch(app, HotkeyAction::Longshot),
        "ocr" => hotkeys::dispatch(app, HotkeyAction::Ocr),
        "clipboard" => hotkeys::dispatch(app, HotkeyAction::Clipboard),
        "ai" => hotkeys::dispatch(app, HotkeyAction::Ai),
        "pin-clipboard" => hotkeys::pin_clipboard(app),
        "input-translate" => hotkeys::dispatch(app, HotkeyAction::InputTranslate),
        "clip-pause-10" => crate::clipboard::status::pause(app, Some(10)),
        "clip-pause-60" => crate::clipboard::status::pause(app, Some(60)),
        "clip-pause-forever" => crate::clipboard::status::pause(app, None),
        "clip-resume" => crate::clipboard::status::resume(app),
        "clip-queue-clear" => crate::clipboard::status::queue_clear(app),
        "restore-pin" => {
            if !matches!(crate::pin::restore_last(app), Ok(true)) {
                wm::toast(app, "info", "没有刚关闭的贴图");
            }
        }
        "release-pins" => crate::pin::release_click_through(app),
        "show" => wm::show_main(app, None),
        "settings" => wm::show_main(app, Some("settings")),
        "quit" => crate::quit(app),
        _ => {}
    }
}

/// Windows 托盘右键：在鼠标那里弹自己画的菜单（popmenu 窗口，和贴图的右键菜单同一个），选了哪项回到 `run`
#[cfg(windows)]
fn open_menu(app: &AppHandle) {
    use serde_json::json;
    let hk = state(app).settings.read().hotkeys.clone();
    let tr = crate::i18n::localize;
    let item = |id: &str, icon: &str, text: &str, key: &str| {
        json!({ "kind": "item", "id": id, "icon": icon, "label": tr(text), "shortcut": if key.is_empty() { None } else { Some(key) } })
    };
    let sep = || json!({ "kind": "separator" });
    // 剪贴板的暂停记录 / 恢复、顺序粘贴队列（和系统菜单那份 build_menu 一致），排在"剪贴板"后面
    let clip_state = crate::clipboard::status::status();
    let mut clip_extra = Vec::new();
    if clip_state.paused {
        clip_extra.push(json!({ "kind": "item", "id": "clip-resume", "icon": "resume", "label": resume_label(&clip_state) }));
    } else {
        clip_extra.push(json!({
            "kind": "item", "id": "clip-pause", "icon": "pause", "label": tr("暂停记录剪贴板"),
            "submenu": [
                json!({ "kind": "item", "id": "clip-pause-10", "label": tr("10 分钟") }),
                json!({ "kind": "item", "id": "clip-pause-60", "label": tr("1 小时") }),
                json!({ "kind": "item", "id": "clip-pause-forever", "label": tr("直到我恢复") }),
            ],
        }));
    }
    if clip_state.queue > 0 {
        clip_extra.push(json!({ "kind": "item", "id": "clip-queue-clear", "icon": "queue", "label": queue_label(clip_state.queue) }));
    }
    let mut head = vec![
        item("capture", "capture", "截图", &hk.capture),
        item("capture-delayed", "timer", "延时 3 秒截图", ""),
        item("instant", "instant", "瞬间截屏", &hk.instant),
        item("longshot", "longshot", "长截图", &hk.longshot),
        item("ocr", "ocr", "识字", &hk.ocr),
        item("clipboard", "clipboard", "剪贴板", &hk.clipboard),
    ];
    head.extend(clip_extra);
    let rest = json!([
        item("input-translate", "translate", "输入翻译", &hk.input_translate),
        item("ai", "ai", "AI 对话", &hk.ai),
        sep(),
        item("pin-clipboard", "pinImage", "贴出剪贴板图片", &hk.pin_clipboard),
        item("restore-pin", "restore", "恢复刚关闭的贴图", ""),
        item("release-pins", "clickThrough", "取消贴图的鼠标穿透", ""),
        sep(),
        item("show", "window", "打开主窗口", ""),
        item("settings", "settings", "设置…", ""),
        sep(),
        json!({ "kind": "item", "id": "quit", "icon": "quit", "label": tr("退出 DATO OCR"), "danger": true }),
    ]);
    if let serde_json::Value::Array(rest) = rest {
        head.extend(rest);
    }
    let items = serde_json::Value::Array(head);
    if let Err(err) = crate::popmenu::open(app, crate::popmenu::TRAY_OWNER.into(), items) {
        tracing::warn!("托盘菜单弹不出来：{err}");
    }
}

/// 热键、界面语言改了之后换菜单，让菜单上显示的快捷键和字跟着变。
/// 只换菜单、不重建托盘：`TrayIconBuilder::on_menu_event` 是往 Tauri 全局的菜单监听表里追加，
/// 拆掉托盘也不会移除，重建一次就多一个处理器，改 k 次快捷键后点一下菜单会执行 k+1 次
pub fn rebuild(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        // 托盘还没建（或者建失败过）：建一次，处理器也只在这时候注册
        if let Err(err) = build(app) {
            tracing::warn!("建托盘失败：{err}");
        }
        return;
    };
    // Windows 不挂系统菜单，右键时 `open_menu` 每次按当前热键、语言现画，不用换
    #[cfg(windows)]
    let _ = tray;
    #[cfg(not(windows))]
    replace_menu(app, &tray);
}

#[cfg(not(windows))]
fn replace_menu(app: &AppHandle, tray: &tauri::tray::TrayIcon<tauri::Wry>) {
    match build_menu(app) {
        Ok(menu) => {
            if let Err(err) = tray.set_menu(Some(menu)) {
                tracing::warn!("换托盘菜单失败：{err}");
            }
        }
        Err(err) => tracing::warn!("重建托盘菜单失败：{err}"),
    }
}
