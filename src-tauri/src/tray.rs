//! 托盘图标与菜单。
//!
//! 图标是哪一款只由 [`refresh_state`] 决定：正在录制 > 有贴图在鼠标穿透 > 平常。别处要换图标的，改完自己的状态
//! 调它一下就行，不要自己去设，不然谁最后设的算谁的。

use parking_lot::Mutex;
use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::AppHandle;

use crate::error::AppResult;
use crate::hotkeys::{self, HotkeyAction};
use crate::platform;
use crate::state::state;
use crate::wm;

const TRAY: &str = "main-tray";

/// 托盘图标要告诉用户什么
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mood {
    Normal,
    /// 有几张贴图在鼠标穿透：点不到它们，只能从这里关，图标要换个样子提示来这儿
    Through(usize),
    Recording,
}

impl Mood {
    /// 录制更要紧，排在前面；录完还有贴图在穿透就自己落回穿透的样子
    fn pick(recording: bool, through: usize) -> Self {
        match (recording, through) {
            (true, _) => Self::Recording,
            (false, 0) => Self::Normal,
            (false, n) => Self::Through(n),
        }
    }

    fn now(app: &AppHandle) -> Self {
        Self::pick(
            crate::gif_record::is_active(),
            state(app).pins.through_count(),
        )
    }

    /// 图标，和它是不是单色的（单色的由系统按菜单栏深浅上色）。彩色的那两款是实底色块，深色浅色的菜单栏、
    /// 任务栏上都看得清；只把线条染色的话在深色壁纸的菜单栏上不够醒目。
    /// 穿透的蓝色块只给菜单栏用：任务栏里平常摆的就是彩色的软件图标，整块换成哪种颜色都会和其中一款撞上
    /// （默认的海蓝就是蓝底白线），所以留着用户选的那款，只在角上加一个圆点
    fn icon(self, app: &AppHandle) -> Option<(Image<'_>, bool)> {
        match self {
            Self::Normal => normal_icon(app),
            Self::Through(_) if platform::tray_icon_is_template() => {
                Some((tauri::include_image!("icons/tray-through.png"), false))
            }
            Self::Through(_) => normal_icon(app).map(|(icon, _)| (with_dot(&icon), false)),
            Self::Recording => Some((tauri::include_image!("icons/tray-record.png"), false)),
        }
    }

    fn tooltip(self) -> String {
        let text = match self {
            Self::Normal => return "DATO OCR".into(),
            Self::Through(n) => format!("DATO OCR · {n} 张贴图鼠标穿透中"),
            Self::Recording => "DATO OCR · 正在录制".to_string(),
        };
        crate::i18n::localize(&text).into_owned()
    }
}

/// 平常的图标：菜单栏里用单色的，任务栏里用软件图标（用户选的那款配色）
fn normal_icon(app: &AppHandle) -> Option<(Image<'_>, bool)> {
    if platform::tray_icon_is_template() {
        return Some((tauri::include_image!("icons/tray.png"), true));
    }
    platform::brand_icon::tray(crate::brand_icon::chosen(app))
        .or_else(|| app.default_window_icon().cloned())
        .map(|icon| (icon, false))
}

/// 角上圆点的颜色。比「鲜橙」那款的底黄一点、比「明黄」那款红一点，也不会看成录制的红
const DOT: [u8; 3] = [0xff, 0x8a, 0x00];

/// 右下角盖一个橙色圆点，外面一圈白边：没有白边的话，图标自己是橙色、黄色时看不出来
fn with_dot(icon: &Image<'_>) -> Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let side = width.min(height) as f32;
    // 对齐到半个像素：任务栏里常常只有 16 像素，不对齐边就糊了
    let half = |v: f32| (v * 2.0).round() / 2.0;
    let radius = half(side * 0.28);
    let ring = half(side * 0.06).max(1.0);
    let (cx, cy) = (width as f32 - radius, height as f32 - radius);
    let mut rgba = icon.rgba().to_vec();
    for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as u32 % width, i as u32 / width);
        let away = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
        // 边上的像素按盖住了多少算，不然全是锯齿
        let cover = |r: f32| (r - away + 0.5).clamp(0.0, 1.0);
        blend(px, [255; 3], cover(radius));
        blend(px, DOT, cover(radius - ring));
    }
    Image::new_owned(rgba, width, height)
}

/// 把一种颜色按不透明度盖到一个像素上（RGBA，颜色没有预先乘过透明度）
fn blend(px: &mut [u8], color: [u8; 3], alpha: f32) {
    if alpha <= 0.0 {
        return;
    }
    let below = f32::from(px[3]) / 255.0 * (1.0 - alpha);
    let sum = alpha + below;
    for (c, top) in px.iter_mut().zip(color) {
        *c = ((f32::from(top) * alpha + f32::from(*c) * below) / sum).round() as u8;
    }
    px[3] = (sum * 255.0).round() as u8;
}

/// 用户换了软件图标的配色。还是同一种状态，不清掉 `SHOWN` 的话会被当成"图标没变"跳过
pub fn icon_changed(app: &AppHandle) {
    if platform::tray_icon_is_template() {
        return;
    }
    *SHOWN.lock() = None;
    refresh_state(app);
}

/// 现在摆着的是哪一款（只看种类：从 1 张穿透变成 2 张不用换图标）
static SHOWN: Mutex<Option<std::mem::Discriminant<Mood>>> = Mutex::new(None);

/// 有贴图在穿透才有的一项
fn through_label(app: &AppHandle) -> Option<String> {
    let n = state(app).pins.through_count();
    (n > 0).then(|| crate::i18n::localize(&format!("关闭鼠标穿透（{n} 张贴图）")).into_owned())
}

/// 录制中 / 录制准备中才有的一项：录制框的工具条点不到、按键没反应时，从这里也能收掉。
/// 第二个是它的快捷键（没有就是空的）：「停止录制」写上，「收起录制框」不写 —— 那时按这个键是开始录
fn record_label(app: &AppHandle) -> Option<(&'static str, String)> {
    if crate::gif_record::is_active() {
        Some(("停止录制", hotkeys::record_key(app).unwrap_or_default()))
    } else if crate::capture::record_prep::is_active() {
        Some(("收起录制框", String::new()))
    } else {
        None
    }
}

/// 托盘菜单（系统菜单那份；Windows 右键弹的是 `open_menu` 现画的，不用这个）
fn build_menu(app: &AppHandle) -> AppResult<Menu<tauri::Wry>> {
    let hk = state(app).settings.read().hotkeys.clone();
    let label = platform::menu_label;
    // 菜单上的字跟着界面语言（改语言后会重建菜单）
    let tr = crate::i18n::localize;
    let record = record_label(app)
        .map(|(text, key)| MenuItem::with_id(app, "record-stop", label(&tr(text), &key), true, None::<&str>))
        .transpose()?;
    let release_pins = through_label(app)
        .map(|text| MenuItem::with_id(app, "release-pins", text, true, None::<&str>))
        .transpose()?;
    let sep_now = PredefinedMenuItem::separator(app)?;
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
    let sep_pins = PredefinedMenuItem::separator(app)?;
    let show = MenuItem::with_id(app, "show", tr("打开主窗口"), true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", tr("设置…"), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr("退出 DATO OCR"), true, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let mut items: Vec<&dyn IsMenuItem<tauri::Wry>> = Vec::new();
    // 眼下正在进行的事排在最上面，和平常的菜单隔开
    if let Some(i) = &record {
        items.push(i);
    }
    if let Some(i) = &release_pins {
        items.push(i);
    }
    if !items.is_empty() {
        items.push(&sep_now);
    }
    items.extend([&capture as &dyn IsMenuItem<tauri::Wry>, &delayed, &instant, &longshot, &ocr, &clip]);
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
    let builder = TrayIconBuilder::with_id(TRAY);
    // Windows 右键弹的是自己画的菜单（open_menu），不挂系统菜单
    #[cfg(not(windows))]
    let builder = builder.menu(&menu);
    #[cfg(windows)]
    let _ = &menu;
    let builder = builder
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
                // Windows：图标上有橙点就是在说"点我关掉穿透"，左键也弹菜单；平常左键打开主窗口
                #[cfg(windows)]
                if state(tray.app_handle()).pins.through_count() > 0 {
                    open_menu(tray.app_handle());
                    return;
                }
                wm::show_main(tray.app_handle(), None);
            }
        });
    let tray = builder.build(app)?;
    *SHOWN.lock() = None;
    show_mood(app, &tray);
    Ok(())
}

/// 菜单项选了哪个（系统菜单、自己画的菜单都走这里）
pub fn run(app: &AppHandle, id: &str) {
    match id {
        "record-stop" => crate::capture::stop_record(app),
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
    // 眼下正在进行的事排在最上面，和平常的菜单隔开（和 build_menu 一致）
    let mut head: Vec<_> = record_label(app)
        .map(|(text, key)| item("record-stop", "stop", text, &key))
        .into_iter()
        .chain(through_label(app).map(|text| {
            json!({ "kind": "item", "id": "release-pins", "icon": "clickThrough", "label": text })
        }))
        .collect();
    if !head.is_empty() {
        head.push(sep());
    }
    head.extend([
        item("capture", "capture", "截图", &hk.capture),
        item("capture-delayed", "timer", "延时 3 秒截图", ""),
        item("instant", "instant", "瞬间截屏", &hk.instant),
        item("longshot", "longshot", "长截图", &hk.longshot),
        item("ocr", "ocr", "识字", &hk.ocr),
        item("clipboard", "clipboard", "剪贴板", &hk.clipboard),
    ]);
    head.extend(clip_extra);
    let rest = json!([
        item("input-translate", "translate", "输入翻译", &hk.input_translate),
        item("ai", "ai", "AI 对话", &hk.ai),
        sep(),
        item("pin-clipboard", "pinImage", "贴出剪贴板图片", &hk.pin_clipboard),
        item("restore-pin", "restore", "恢复刚关闭的贴图", ""),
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
    let Some(tray) = app.tray_by_id(TRAY) else {
        // 托盘还没建（或者建失败过）：建一次，处理器也只在这时候注册
        if let Err(err) = build(app) {
            tracing::warn!("建托盘失败：{err}");
        }
        return;
    };
    show_mood(app, &tray);
    // Windows 不挂系统菜单，右键时 `open_menu` 每次按当前热键、语言现画，不用换
    #[cfg(not(windows))]
    replace_menu(app, &tray);
}

/// 录制准备、录制开始 / 结束了：图标、菜单里"停止录制"那一项跟着变
pub fn refresh(app: &AppHandle) {
    refresh_state(app);
}

/// 图标、提示文字、菜单按现在的状态重来一遍。哪个线程都能调；调的时候不要拿着录制、贴图的锁
pub fn refresh_state(app: &AppHandle) {
    let ui = app.clone();
    // 托盘只能在主线程上改
    let _ = app.run_on_main_thread(move || rebuild(&ui));
}

/// 主线程上调
fn show_mood(app: &AppHandle, tray: &TrayIcon<tauri::Wry>) {
    let mood = Mood::now(app);
    let kind = std::mem::discriminant(&mood);
    if *SHOWN.lock() != Some(kind) {
        if let Some((icon, template)) = mood.icon(app) {
            // 图标和"是不是单色"要一次换好，分两次设中间会闪一下黑的
            match tray.set_icon_with_as_template(Some(icon), template) {
                Ok(()) => *SHOWN.lock() = Some(kind),
                Err(err) => tracing::warn!("换托盘图标失败：{err}"),
            }
        }
    }
    if let Err(err) = tray.set_tooltip(Some(mood.tooltip())) {
        tracing::debug!("换托盘提示失败：{err}");
    }
}

#[cfg(not(windows))]
fn replace_menu(app: &AppHandle, tray: &TrayIcon<tauri::Wry>) {
    match build_menu(app) {
        Ok(menu) => {
            if let Err(err) = tray.set_menu(Some(menu)) {
                tracing::warn!("换托盘菜单失败：{err}");
            }
        }
        Err(err) => tracing::warn!("重建托盘菜单失败：{err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_wins_over_click_through() {
        assert_eq!(Mood::pick(false, 0), Mood::Normal);
        assert_eq!(Mood::pick(false, 2), Mood::Through(2));
        assert_eq!(Mood::pick(true, 2), Mood::Recording);
        assert_eq!(Mood::pick(true, 0), Mood::Recording);
    }

    /// 任务栏里的几种大小（缩放 100% 到 200%）
    const SIDES: [u32; 5] = [16, 20, 24, 28, 32];

    fn at(icon: &Image<'_>, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * icon.width() + x) * 4) as usize;
        icon.rgba()[i..i + 4].try_into().unwrap()
    }

    /// 图标自己就是圆点那种橙色也看得出来：圆点和图标之间隔着一圈白
    #[test]
    fn dot_stands_out_on_an_icon_of_the_same_color() {
        let [r, g, b] = DOT;
        for side in SIDES {
            let plate = Image::new_owned([r, g, b, 255].repeat((side * side) as usize), side, side);
            let icon = with_dot(&plate);
            assert_eq!((icon.width(), icon.height()), (side, side));
            // 从圆点正中往左走：先是橙，再碰到白边（这种橙的蓝色分量是 0，白边那格明显高），再回到橙
            let middle = (side as f32 * 0.72) as u32;
            let line: Vec<_> = (0..=middle).rev().map(|x| at(&icon, x, middle)).collect();
            assert_eq!(line[0], [r, g, b, 255], "{side}");
            let white = line.iter().position(|px| px[2] > 200);
            assert!(white.is_some_and(|i| line[i..].contains(&[r, g, b, 255])), "{side}：没有白边");
        }
    }

    /// 只动右下角，别处还是原来的图；圆点外面透明的地方还是透明的
    #[test]
    fn dot_leaves_the_rest_of_the_icon_alone() {
        for side in SIDES {
            let clear = Image::new_owned(vec![0; (side * side * 4) as usize], side, side);
            let icon = with_dot(&clear);
            for y in 0..side {
                for x in 0..side {
                    if x < side * 2 / 5 || y < side * 2 / 5 {
                        assert_eq!(at(&icon, x, y), [0; 4], "{side}：{x},{y}");
                    }
                }
            }
            assert_eq!(at(&icon, side - 1, side - 1), [0; 4], "{side}：最角上不该有颜色");
        }
    }
}
