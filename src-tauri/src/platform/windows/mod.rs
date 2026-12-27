//! Windows 平台实现。

pub mod app_icon;
pub mod backdrop;
pub mod brand_icon;
pub mod capture;
pub mod clipboard;
pub mod codes;
pub mod cursor;
pub mod effects;
pub mod elements;
pub mod fields;
pub mod hint_hook;
pub mod hook;
pub mod input;
pub mod media;
pub mod ocr;
pub mod pdf;
pub mod pin_surface;
pub mod power;
pub mod press_watch;
pub mod process;
pub mod record_input;
pub mod secret;
pub mod selection_hook;
pub mod system_events;
pub mod system_info;
pub mod webview_idle;
pub mod window_enum;

mod util;

pub use super::generic::{
    after_silent_start, is_reopen_event, is_speaking, menu_label, permissions, request_permission,
    sms_supported, speak, start_sms_watcher, stop_speaking, voices,
};
pub use codes::scan as scan_codes;
pub use media::{
    camera_present, export_video, media_access, request_media_access, Camera, VideoWriter,
};
pub use elements::{elements_at, elements_near};
use super::types::DefaultHotkeys;

pub const DEFAULT_HOTKEYS: DefaultHotkeys = DefaultHotkeys {
    capture: "F1",
    longshot: "F2",
    ocr: "F3",
    clipboard: "Alt+V",
    translate: "Ctrl+Alt+T",
    instant: "Shift+F1",
    // Ctrl+Alt+Space 常被输入法占着（注册不上）
    input_translate: "Alt+Q",
    // 不用单独的 F 键：录 Excel、浏览器教程时 F4 / F5 / F9 正要用
    record: "Ctrl+Alt+R",
};
pub const SYSTEM_OCR_NAME: &str = "Windows OCR";
pub const TRAY_MENU_ON_LEFT_CLICK: bool = false;
pub const TRAY_ICON_IS_TEMPLATE: bool = false;

use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub fn init_process() {
    // 必须在任何窗口、任何抓屏 API 之前声明。Tauri 的清单通常已经声明过，
    // 那时这里会返回"已设置"错误，忽略即可。没有它，混合 DPI 下所有坐标都是错的。
    // SAFETY: 无参数副作用，只影响本进程。
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// 见 `platform::alert`
pub fn alert(title: &str, body: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST};
    let (body, title) = (util::wide(body), util::wide(title));
    // SAFETY: 两个字符串都以 NUL 结尾，活到调用结束；没有父窗口。在调用方自己的线程上弹、自己转消息。
    unsafe {
        MessageBoxW(
            None,
            util::pcwstr(&body),
            util::pcwstr(&title),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// 见 `platform::ask_risky`。用系统的消息框，按钮是系统语言的「是 / 否」，默认停在「否」上，没有「关闭」可点。
/// 不用对话框插件：它的自定义按钮不能指定默认的那个，而且按 Esc、点叉时报回来的是第二个按钮，会被当成同意
pub fn ask_risky(_app: &tauri::AppHandle, title: &str, body: &str, _proceed: &str, _cancel: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    };
    let (body, title) = (util::wide(body), util::wide(title));
    // SAFETY: 两个字符串都以 NUL 结尾，活到调用结束；没有父窗口。在调用方自己的线程上弹、自己转消息。
    let answer = unsafe {
        MessageBoxW(
            None,
            util::pcwstr(&body),
            util::pcwstr(&title),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    answer == IDYES
}
