//! 系统事件监听：显示器变化、睡眠唤醒、主题/透明度变化、注销关机。
//!
//! **监听窗口必须是真正的顶层窗口，不能用 `HWND_MESSAGE`**：message-only 窗口收不到
//! 广播消息，而 `WM_DISPLAYCHANGE` / `WM_POWERBROADCAST` / `WM_SETTINGCHANGE` 正是广播
//! 给顶层窗口的。用了 HWND_MESSAGE 的话代码看着完全正常、永远不触发。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::RegisterPowerSettingNotification;
use windows::Win32::System::SystemServices::GUID_POWER_SAVING_STATUS;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassExW,
    TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, MSG, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION,
    WM_SETTINGCHANGE, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::platform::SystemEvent;

static HANDLER: OnceLock<fn(SystemEvent)> = OnceLock::new();
/// 上一次看到的省电模式是开是关
static POWER_SAVER: AtomicBool = AtomicBool::new(false);

const PBT_APMRESUMESUSPEND: usize = 0x7;
const PBT_APMPOWERSTATUSCHANGE: usize = 0xA;
const PBT_POWERSETTINGCHANGE: usize = 0x8013;
const WM_DWMCOLORIZATIONCHANGED: u32 = 0x0320;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;

pub fn install(handler: fn(SystemEvent)) {
    if HANDLER.set(handler).is_err() {
        return;
    }
    POWER_SAVER.store(power_saver(), Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("system-events".into())
        .spawn(|| {
            // SAFETY: 标准窗口类注册 + 隐藏顶层窗口 + 消息循环。
            unsafe {
                let Ok(module) = GetModuleHandleW(None) else {
                    return;
                };
                let class_name = w!("ChenocrSystemEvents");
                let class = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(proc),
                    hInstance: module.into(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassExW(&class);
                // 不可见、不进任务栏的顶层窗口
                let Ok(hwnd) = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class_name,
                    w!("DATO OCR System Events"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(module.into()),
                    None,
                ) else {
                    tracing::warn!("创建系统事件监听窗口失败");
                    return;
                };
                // 省电模式的开关要单独订阅：不订阅的话系统只在插拔电源、电量变化时来说一声，切了省电模式不一定说
                if let Err(err) = RegisterPowerSettingNotification(
                    HANDLE(hwnd.0),
                    &GUID_POWER_SAVING_STATUS,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                ) {
                    tracing::warn!("订阅省电模式变化失败：{err}");
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("启动系统事件线程失败：{err}");
    }
}

fn power_saver() -> bool {
    super::system_info::visuals().power_saver
}

fn fire(event: SystemEvent) {
    if let Some(handler) = HANDLER.get() {
        handler(event);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_DISPLAYCHANGE => fire(SystemEvent::DisplayChanged),
        WM_POWERBROADCAST if matches!(wparam.0, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC) => {
            fire(SystemEvent::Resumed)
        }
        // 省电时毛玻璃自动停用，开关省电模式要重新读一遍。插拔电源、电量变化也会走到这里，
        // 省电模式没变就不管：没必要过一会儿就把每个窗口的材质重设一遍、把页面都叫醒
        WM_POWERBROADCAST
            if matches!(wparam.0, PBT_APMPOWERSTATUSCHANGE | PBT_POWERSETTINGCHANGE) =>
        {
            let now = power_saver();
            if POWER_SAVER.swap(now, Ordering::Relaxed) != now {
                fire(SystemEvent::ThemeChanged);
            }
        }
        WM_DWMCOLORIZATIONCHANGED => fire(SystemEvent::ThemeChanged),
        // 注销 / 关机：先问一声（QUERY），真要结束时再来一次 ENDSESSION（wparam 非 0）。
        // 只记一笔，返回值照默认（同意结束）
        WM_QUERYENDSESSION => fire(SystemEvent::SessionEnding),
        WM_ENDSESSION if wparam.0 != 0 => fire(SystemEvent::SessionEnding),
        WM_SETTINGCHANGE if lparam.0 != 0 => {
            // SAFETY: WM_SETTINGCHANGE 的 lparam 是以 NUL 结尾的宽字符串（或 0）。
            let area = unsafe { PCWSTR(lparam.0 as *const u16).to_string() }.unwrap_or_default();
            if area == "ImmersiveColorSet" {
                fire(SystemEvent::ThemeChanged);
            }
        }
        _ => {}
    }
    // SAFETY: 原样转发。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
