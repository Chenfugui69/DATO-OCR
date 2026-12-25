//! 全局热键：F1 截图 / F2 长截图 / F3 识字 / Alt+V 剪贴板 / Ctrl+Alt+T 划词翻译 / Shift+F1 瞬间截屏。
//!
//! 加速键字符串用 global-hotkey 的语法（`Ctrl+Alt+T`、`Super+Shift+S`、`F1`）。
//! 被别的程序占用时注册会失败 —— 不让应用起不来，状态报给设置页显示冲突。
//!
//! 开始 / 停止录制的键（默认 ⌥5 / Ctrl+Alt+R）和别的不一样：只在录制框在屏幕上时占着，平时放开，
//! 用户在别的程序里照样能用这个组合（见 [`refresh_record_key`]）。
//!
//! **热键回调走得到的地方不许直接注册、注销快捷键。** 插件在回调期间一直拿着它自己那把不可重入的锁，
//! 注册、注销也要拿它；而在主线程上 `run_on_main_thread` 是当场执行、不是排队，所以"排到主线程再注销"同样会
//! 把主线程永远锁死 —— 截图、录制、托盘全都失灵。截图热键收录制框正好就在回调里，一律走 [`refresh_record_key`]。
//!
//! **回调里也不许建网页窗口。** Windows 上建窗口会就地转消息循环，这期间又来一个热键（正在录、想按停止）、
//! 或者排队的注册注销插进来，要的还是那把没放开的锁，一样锁死。所以 Windows 上出了回调才干活（见 [`on_shortcut`]）。

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};

use crate::capture::{self, CaptureIntent};
use crate::state::state;
use crate::{clipboard, events, translate};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HotkeyAction {
    Capture,
    Longshot,
    Ocr,
    Clipboard,
    Translate,
    Instant,
    Ai,
    /// 把剪贴板里的图贴到屏幕上
    PinClipboard,
    /// 输入翻译：弹出空的翻译面板，自己打字
    InputTranslate,
    /// 顺序粘贴：粘贴队列里的下一条
    PasteNext,
    /// 开始 / 停止录制（只在录制框在屏幕上时占用）
    Record,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyStatus {
    pub action: HotkeyAction,
    pub accelerator: String,
    pub ok: bool,
    pub error: Option<String>,
}

impl HotkeyAction {
    /// 命令行里的名字（`--action=capture`）。
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "capture" => Self::Capture,
            "longshot" => Self::Longshot,
            "ocr" => Self::Ocr,
            "clipboard" => Self::Clipboard,
            "translate" => Self::Translate,
            "instant" => Self::Instant,
            "ai" => Self::Ai,
            "pinClipboard" => Self::PinClipboard,
            "inputTranslate" => Self::InputTranslate,
            "pasteNext" => Self::PasteNext,
            "record" => Self::Record,
            _ => return None,
        })
    }

    /// 截图、录制自己的键：截图开着时照常收（对选区直接长截图、识字）。别的都是弹面板、开窗口、往别的程序里粘贴
    fn for_capture(self) -> bool {
        matches!(
            self,
            Self::Capture | Self::Longshot | Self::Ocr | Self::Instant | Self::Record
        )
    }
}

#[derive(Default)]
pub struct HotkeyRegistry {
    map: Mutex<HashMap<u32, HotkeyAction>>,
    status: Mutex<Vec<HotkeyStatus>>,
    /// 现在占着的「开始 / 停止录制」键。录制框不在屏幕上、没设、占不上时是 None
    record: Mutex<Option<HeldRecordKey>>,
}

struct HeldRecordKey {
    shortcut: Shortcut,
    /// 键盘监听会把它报成什么（见 `key_labels`）
    labels: Vec<String>,
}

impl HeldRecordKey {
    fn new(shortcut: Shortcut, accel: &str) -> Self {
        Self {
            shortcut,
            labels: key_labels(accel, cfg!(target_os = "macos")),
        }
    }
}

impl HotkeyRegistry {
    pub fn status(&self) -> Vec<HotkeyStatus> {
        self.status.lock().clone()
    }
}

pub fn on_shortcut(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    // 只认按下，否则一次按键触发两遍
    if event.state() != ShortcutState::Pressed {
        return;
    }
    let action = state(app).hotkeys.map.lock().get(&shortcut.id()).copied();
    let Some(action) = action else {
        tracing::debug!(id = shortcut.id(), "收到未登记的热键");
        return;
    };
    tracing::debug!(?action, "热键触发");
    // 录制键只改两个标记，留在回调里：别的线程都起不来时也停得下录制
    if cfg!(windows) && action != HotkeyAction::Record && dispatch_later(app, action) {
        return;
    }
    dispatch(app, action);
}

/// 出了热键回调再做（为什么见文件开头）。线程没起来返回 false
fn dispatch_later(app: &AppHandle, action: HotkeyAction) -> bool {
    let app = app.clone();
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || {
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || dispatch(&ui, action));
        })
        .is_ok()
}

pub fn dispatch(app: &AppHandle, action: HotkeyAction) {
    // macOS 的截图遮罩盖在所有窗口上面：这时弹出来的面板看不见，键盘却归了它 —— 按 Esc 退不出截图，在看不见的
    // 剪贴板面板上按回车还会粘贴到别的程序里。Windows 上它们在遮罩上面，照常能用（截图里打字时翻剪贴板历史）
    if cfg!(target_os = "macos") && !action.for_capture() && capture::covers_screen(app) {
        tracing::info!(?action, "正在截图，这个热键先不理");
        return;
    }
    match action {
        HotkeyAction::Capture => capture::trigger(app, CaptureIntent::Normal),
        HotkeyAction::Longshot => capture::trigger(app, CaptureIntent::Longshot),
        HotkeyAction::Ocr => capture::trigger(app, CaptureIntent::Ocr),
        HotkeyAction::Clipboard => clipboard::panel::toggle(app),
        HotkeyAction::Translate => translate::selection::trigger(app),
        HotkeyAction::Instant => capture::trigger_instant(app),
        HotkeyAction::Ai => crate::ai::open_window(
            app,
            crate::ai::AiContext {
                source: "free".into(),
                ..Default::default()
            },
        ),
        HotkeyAction::PinClipboard => pin_clipboard(app),
        HotkeyAction::InputTranslate => translate::selection::show_input(app),
        HotkeyAction::PasteNext => clipboard::status::paste_next(app),
        HotkeyAction::Record => capture::toggle_record(),
    }
}

/// 贴出剪贴板里的图；没有图就弹个提示（热键、托盘菜单都走这里）
pub fn pin_clipboard(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = crate::pin::pin_clipboard(&app) {
            crate::wm::toast(&app, "info", err.to_string());
        }
    });
}

/// 注册一个键。`taken`：已经给了别的功能的
fn register_one(
    app: &AppHandle,
    accel: &str,
    taken: &HashMap<u32, HotkeyAction>,
) -> Result<Shortcut, String> {
    let sc = Shortcut::from_str(accel).map_err(|e| format!("无法识别的快捷键：{e}"))?;
    if taken.contains_key(&sc.id()) {
        return Err("与其他功能的快捷键重复".to_string());
    }
    app.global_shortcut()
        .register(sc)
        .map(|_| sc)
        .map_err(|_| "已被其他程序占用".to_string())
}

fn status_of(
    action: HotkeyAction,
    accelerator: String,
    result: &Result<Shortcut, String>,
) -> HotkeyStatus {
    if let Err(err) = result {
        tracing::warn!(?action, accel = %accelerator, "注册热键失败：{err}");
    }
    HotkeyStatus {
        action,
        accelerator,
        ok: result.is_ok(),
        error: result.as_ref().err().map(crate::i18n::text),
    }
}

/// 按当前设置重新注册全部热键。只能在主线程上、热键回调以外调（见文件开头）。
pub fn register_all(app: &AppHandle) -> Vec<HotkeyStatus> {
    // 重新注册了就不再算"暂停中"，暂停时排好的自动恢复作废
    SUSPENDED.store(0, Ordering::SeqCst);
    let st = state(app);
    let hk = st.settings.read().hotkeys.clone();
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();

    let mut map = HashMap::new();
    let mut statuses = Vec::new();
    // 开始 / 停止录制的键（`hk.record`）故意不在这张表里：它只在录制框在屏幕上时才占，
    // 放进来就会从启动起一直占着这个组合键，用户在别的程序里打不出来。下面单独处理
    let wanted = [
        (HotkeyAction::Capture, hk.capture),
        (HotkeyAction::Longshot, hk.longshot),
        (HotkeyAction::Ocr, hk.ocr),
        (HotkeyAction::Clipboard, hk.clipboard),
        (HotkeyAction::Translate, hk.translate),
        (HotkeyAction::Instant, hk.instant),
        (HotkeyAction::Ai, hk.ai),
        (HotkeyAction::PinClipboard, hk.pin_clipboard),
        (HotkeyAction::InputTranslate, hk.input_translate),
        (HotkeyAction::PasteNext, hk.paste_next),
    ];
    for (action, accel) in wanted {
        let accel = accel.trim().to_string();
        if accel.is_empty() {
            continue;
        }
        let result = register_one(app, &accel, &map);
        if let Ok(sc) = &result {
            map.insert(sc.id(), action);
        }
        statuses.push(status_of(action, accel, &result));
    }
    // 录制键排在最后：和别的功能设成一样时让给别的功能。平时也注册一下试试，占不上的设置页当场就能标红；
    // 录制框不在屏幕上就马上放开
    let mut held = None;
    let accel = hk.record.trim().to_string();
    if !accel.is_empty() {
        let result = register_one(app, &accel, &map);
        if let Ok(sc) = &result {
            if record_key_wanted() {
                map.insert(sc.id(), HotkeyAction::Record);
                held = Some(HeldRecordKey::new(*sc, &accel));
            } else {
                release(app, *sc);
            }
        }
        statuses.push(status_of(HotkeyAction::Record, accel, &result));
    }
    tracing::info!(registered = map.len(), "全局热键已注册");
    *st.hotkeys.map.lock() = map;
    *st.hotkeys.record.lock() = held;
    *st.hotkeys.status.lock() = statuses.clone();
    let _ = app.emit(events::HOTKEYS_STATUS, &statuses);
    statuses
}

fn release(app: &AppHandle, sc: Shortcut) {
    if let Err(err) = app.global_shortcut().unregister(sc) {
        tracing::warn!("放开录制快捷键失败：{err}");
    }
}

/// 录制框收掉之后过这么久才放开录制键：连按的第二下别打进用户正在用的程序里（⌥5 会打出 ∞）
const RELEASE_AFTER: Duration = Duration::from_secs(1);

fn record_key_wanted() -> bool {
    capture::record_prep::is_active() || crate::gif_record::is_active()
}

/// 录制框出来 / 收掉了：开始 / 停止录制的键跟着占上 / 放开。哪条线程都能调，包括热键回调里。
/// 一定要另起线程再排到主线程，不能图省事当场注册、注销（见文件开头）
pub fn refresh_record_key(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("record-key".into())
        .spawn(move || {
            if !record_key_wanted() {
                std::thread::sleep(RELEASE_AFTER);
            }
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || apply_record_key(&ui));
        });
    if let Err(err) = spawned {
        tracing::warn!("录制快捷键没能跟着换：{err}");
    }
}

/// 主线程上：看这一刻要不要占着录制键（不看是谁、为什么叫来的，所以先后颠倒了也不会错）
fn apply_record_key(app: &AppHandle) {
    // 正在录入快捷键：全部热键都停着，录完 `register_all` 会按那时的状态补上
    if SUSPENDED.load(Ordering::SeqCst) != 0 {
        return;
    }
    let st = state(app);
    let held = st.hotkeys.record.lock().as_ref().map(|h| h.shortcut);
    match (record_key_wanted(), held) {
        (true, None) => take_record_key(app),
        (false, Some(sc)) => {
            *st.hotkeys.record.lock() = None;
            st.hotkeys.map.lock().remove(&sc.id());
            release(app, sc);
            tracing::debug!("录制快捷键：放开");
        }
        _ => {}
    }
}

fn take_record_key(app: &AppHandle) {
    let st = state(app);
    let accel = st.settings.read().hotkeys.record.trim().to_string();
    if accel.is_empty() {
        return;
    }
    let taken = st.hotkeys.map.lock().clone();
    let result = register_one(app, &accel, &taken);
    match &result {
        Ok(sc) => {
            st.hotkeys.map.lock().insert(sc.id(), HotkeyAction::Record);
            *st.hotkeys.record.lock() = Some(HeldRecordKey::new(*sc, &accel));
            tracing::debug!("录制快捷键：占上");
        }
        Err(err) => {
            // 同一个键一次运行只提示一次：每录一段都弹就烦了，设置页上一直标着红
            static TOLD: Mutex<Vec<String>> = Mutex::new(Vec::new());
            let mut told = TOLD.lock();
            if !told.contains(&accel) {
                told.push(accel.clone());
                drop(told);
                let key = key_labels(&accel, cfg!(target_os = "macos")).swap_remove(0);
                crate::wm::toast(
                    app,
                    "info",
                    format!("开始 / 停止录制的快捷键 {key} 用不了：{err}。可以在设置的「快捷键」里换一个"),
                );
            }
        }
    }
    // 启动时试过是好的、这会儿却被别的程序占了（或者反过来）：设置页、录制工具条、托盘菜单都跟着改
    let status = status_of(HotkeyAction::Record, accel, &result);
    let changed = {
        let mut all = st.hotkeys.status.lock();
        match all.iter_mut().find(|s| s.action == HotkeyAction::Record) {
            Some(old) if *old == status => false,
            Some(old) => {
                *old = status;
                true
            }
            None => {
                all.push(status);
                true
            }
        }
    };
    if changed {
        let _ = app.emit(events::HOTKEYS_STATUS, st.hotkeys.status());
        crate::tray::refresh(app);
    }
}

/// 开始 / 停止录制的键，按得动才给（没设、和别的重复、被占着都是 None）：托盘菜单上写出来用
pub fn record_key(app: &AppHandle) -> Option<String> {
    state(app)
        .hotkeys
        .status
        .lock()
        .iter()
        .find(|s| s.action == HotkeyAction::Record && s.ok)
        .map(|s| s.accelerator.clone())
}

/// 键盘监听报上来的这一下（`RecordInput::Key`）就是开始 / 停止录制的键：按键显示不画它，不然每段录像的
/// 结尾都闪一下 ⌥5
pub fn is_record_key(app: &AppHandle, label: &str) -> bool {
    state(app)
        .hotkeys
        .record
        .lock()
        .as_ref()
        .is_some_and(|h| h.labels.iter().any(|l| l == label))
}

/// 这个键按下去，键盘监听会报成什么（写法见两个平台的 record_input.rs）。第一个也是给人看的写法。
/// macOS 按着 Shift 时报的是上档字符（⌥⇧5 报成 ⌥⇧%），按美式键盘补一个；别的键盘布局对不上时，
/// 只是按键显示里多闪一下，不碍事
fn key_labels(accel: &str, mac: bool) -> Vec<String> {
    let mut held = [false; 4];
    let mut key = String::new();
    for part in accel.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => held[0] = true,
            "alt" | "option" => held[1] = true,
            "shift" => held[2] = true,
            "super" | "cmd" | "command" | "meta" => held[3] = true,
            _ => key = part.to_string(),
        }
    }
    let name = match (key.as_str(), mac) {
        ("Enter", true) => "⏎",
        ("Tab", true) => "⇥",
        ("Delete", true) => "⌦",
        ("PrintScreen", false) => "PrtSc",
        ("PageUp", _) => "PgUp",
        ("PageDown", _) => "PgDn",
        ("Up", _) => "↑",
        ("Down", _) => "↓",
        ("Left", _) => "←",
        ("Right", _) => "→",
        (other, _) => other,
    };
    let (names, sep) = if mac {
        (["⌃", "⌥", "⇧", "⌘"], "")
    } else {
        (["Ctrl", "Alt", "Shift", "Win"], "+")
    };
    let write = |key: &str| {
        let mut parts: Vec<&str> = names
            .iter()
            .zip(held)
            .filter(|(_, on)| *on)
            .map(|(n, _)| *n)
            .collect();
        parts.push(key);
        parts.join(sep)
    };
    let mut out = vec![write(name)];
    if mac && held[2] {
        const PLAIN: &str = "1234567890-=[]\\;',./`";
        const SHIFTED: &str = "!@#$%^&*()_+{}|:\"<>?~";
        if let Some((_, up)) = PLAIN
            .chars()
            .zip(SHIFTED.chars())
            .find(|(p, _)| key.chars().eq([*p]))
        {
            out.push(write(&up.to_string()));
        }
    }
    out
}

/// 两种写法是不是同一个键（`Ctrl+Alt+R` 和 `alt+ctrl+r`）。认不出来的都算不是
pub fn same(a: &str, b: &str) -> bool {
    match (Shortcut::from_str(a), Shortcut::from_str(b)) {
        (Ok(a), Ok(b)) => a.id() == b.id(),
        _ => false,
    }
}

/// 校验一个加速键字符串能否被解析（设置页录入时用）。
pub fn validate(accel: &str) -> Result<(), String> {
    Shortcut::from_str(accel)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// 正在暂停的那一次的编号（0 = 没暂停）。每次暂停换一个新编号，自动恢复只认自己那一次
static SUSPENDED: AtomicU64 = AtomicU64::new(0);
static SUSPEND_SEQ: AtomicU64 = AtomicU64::new(0);

/// 暂停后最多等这么久：录入快捷键的页面没来得及恢复就没了（窗口关了、页面崩了、刷新了），
/// 不自动恢复的话全部热键一直是注销的，只有重启才好
const SUSPEND_MAX: Duration = Duration::from_secs(60);

/// 暂停全部热键（录入新快捷键时，避免按下的组合直接触发功能）。
/// 页面录完会调 `register_all` 恢复；过了 `SUSPEND_MAX` 还没恢复就自己恢复。
pub fn suspend(app: &AppHandle) {
    let _ = app.global_shortcut().unregister_all();
    // 录制键也一起放开了：不清掉的话录制框收掉时会去注销一个没注册的键
    *state(app).hotkeys.record.lock() = None;
    let id = SUSPEND_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    SUSPENDED.store(id, Ordering::SeqCst);
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("hotkey-resume".into())
        .spawn(move || {
            std::thread::sleep(SUSPEND_MAX);
            // 期间恢复过（编号清零）或者又暂停了一次（编号换了）：不归这次管
            if SUSPENDED.load(Ordering::SeqCst) != id {
                return;
            }
            // 和设置页恢复时一样在主线程上注册；到了主线程再看一次，排队期间可能已经恢复了
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || {
                if SUSPENDED.load(Ordering::SeqCst) == id {
                    tracing::warn!("热键暂停太久没恢复（录入快捷键的页面可能没了），自动重新注册");
                    register_all(&ui);
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_key_is_written_the_way_the_listener_reports_it() {
        assert_eq!(key_labels("Alt+5", true), ["⌥5"]);
        assert_eq!(key_labels("Ctrl+Alt+R", true), ["⌃⌥R"]);
        assert_eq!(key_labels("Ctrl+Alt+R", false), ["Ctrl+Alt+R"]);
        // 顺序按监听那边的来，不按设置里写的
        assert_eq!(key_labels("Super+Shift+F9", true), ["⇧⌘F9"]);
        assert_eq!(key_labels("Super+Ctrl+PageUp", false), ["Ctrl+Win+PgUp"]);
        assert_eq!(key_labels("Ctrl+Enter", true), ["⌃⏎"]);
        assert_eq!(key_labels("Ctrl+Enter", false), ["Ctrl+Enter"]);
        assert_eq!(key_labels("F9", false), ["F9"]);
        // macOS 按着 Shift 报的是上档字符
        assert_eq!(key_labels("Alt+Shift+5", true), ["⌥⇧5", "⌥⇧%"]);
        assert_eq!(key_labels("Alt+Shift+R", true), ["⌥⇧R"]);
        assert_eq!(key_labels("Alt+Shift+5", false), ["Alt+Shift+5"]);
    }

    /// 别处直接注册、注销的话，早晚有一条会走在热键回调里，主线程就锁死了（见文件开头）。都得经过这个文件
    #[test]
    fn only_this_file_touches_the_shortcut_plugin() {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    walk(&path, found);
                } else if name.ends_with(".rs") && !name.starts_with("._") && name != "hotkeys.rs" {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if text.contains("GlobalShortcutExt") || text.contains(".global_shortcut()") {
                        found.push(name);
                    }
                }
            }
        }
        let mut found = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.is_empty(), "这些文件直接用了快捷键插件：{found:?}");
    }

    /// 截图开着时（macOS）只收截图、录制自己的键。以后新加的动作默认算会弹窗口的，先不收
    #[test]
    fn only_capture_keys_work_while_a_screenshot_is_open() {
        let kept: Vec<_> = [
            "capture", "longshot", "ocr", "clipboard", "translate", "instant", "ai", "pinClipboard",
            "inputTranslate", "pasteNext", "record",
        ]
        .into_iter()
        .filter(|name| HotkeyAction::parse(name).unwrap().for_capture())
        .collect();
        assert_eq!(kept, ["capture", "longshot", "ocr", "instant", "record"]);
    }

    #[test]
    fn record_can_be_triggered_from_the_command_line() {
        assert_eq!(HotkeyAction::parse("record"), Some(HotkeyAction::Record));
        assert_eq!(HotkeyAction::parse("recording"), None);
    }
}
