//! 窗口枚举。
//!
//! `CGWindowListCopyWindowInfo` 按 Z 序从上到下给出屏幕上的窗口，矩形是全局点坐标。
//! 普通应用窗口在第 0 层；菜单栏、程序坞、通知、我们自己的遮罩和面板都在别的层，按层过滤掉。
//! 窗口标题要有屏幕录制权限才拿得到，没有时是空串，不影响框选。

use std::path::PathBuf;

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use super::ffi::{self, CGPoint};
use super::geometry;
use super::util::{encode_handle, handle_pid, own_pid};
use crate::error::AppResult;
use crate::platform::{AppInfo, PhysicalRect, WindowHandle, WindowInfo};

/// 比这还小的窗口不参与自动框选（各种应用都有些零碎的小辅助窗口）
const MIN_WINDOW_SIZE: f64 = 24.0;

struct RawWindow {
    id: u32,
    pid: i32,
    layer: i64,
    alpha: f64,
    bounds: ffi::CGRect,
    owner: String,
    title: String,
}

type Dict = NSDictionary<NSString, AnyObject>;

fn number(dict: &Dict, key: &str) -> Option<Retained<NSNumber>> {
    dict.objectForKey(&NSString::from_str(key))?
        .downcast::<NSNumber>()
        .ok()
}

fn string(dict: &Dict, key: &str) -> String {
    dict.objectForKey(&NSString::from_str(key))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// 屏幕上的全部窗口，从上到下。
fn on_screen_windows() -> Vec<RawWindow> {
    // SAFETY: 返回的 CFArray 归我们所有（Copy 规则），里面是 CFDictionary；
    // 两者都能当对应的 NS 类型用，交给 Retained 管理释放。
    let list: Option<Retained<NSArray<Dict>>> = unsafe {
        let array = ffi::CGWindowListCopyWindowInfo(
            ffi::kCGWindowListOptionOnScreenOnly | ffi::kCGWindowListExcludeDesktopElements,
            ffi::kCGNullWindowID,
        );
        Retained::from_raw(array.cast_mut().cast())
    };
    let Some(list) = list else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(list.count());
    for dict in list.iter() {
        let Some(id) = number(&dict, "kCGWindowNumber") else {
            continue;
        };
        let bounds = dict
            .objectForKey(&NSString::from_str("kCGWindowBounds"))
            .and_then(|b| b.downcast::<NSDictionary>().ok())
            .map(|b| {
                // SAFETY: kCGWindowBounds 是 {X, Y, Width, Height} → 数字 的字典。
                let b: &Dict = unsafe { &*std::ptr::from_ref(&*b).cast() };
                let f = |k| number(b, k).map(|n| n.doubleValue()).unwrap_or(0.0);
                geometry::rect(f("X"), f("Y"), f("Width"), f("Height"))
            });
        let Some(bounds) = bounds else { continue };
        out.push(RawWindow {
            id: id.unsignedIntValue(),
            pid: number(&dict, "kCGWindowOwnerPID").map_or(0, |n| n.intValue()),
            layer: number(&dict, "kCGWindowLayer").map_or(0, |n| n.longLongValue()),
            alpha: number(&dict, "kCGWindowAlpha").map_or(1.0, |n| n.doubleValue()),
            bounds,
            owner: string(&dict, "kCGWindowOwnerName"),
            title: string(&dict, "kCGWindowName"),
        });
    }
    out
}

pub fn enumerate_top_level() -> AppResult<Vec<WindowInfo>> {
    let screens = geometry::screens();
    let own = own_pid();
    let mut out = Vec::new();
    for w in on_screen_windows() {
        if w.layer != 0 || w.alpha < 0.05 || w.pid == own {
            continue;
        }
        if w.bounds.size.width < MIN_WINDOW_SIZE || w.bounds.size.height < MIN_WINDOW_SIZE {
            continue;
        }
        let bounds = geometry::rect_to_physical_in(&screens, w.bounds);
        if bounds.is_empty() {
            continue;
        }
        out.push(WindowInfo {
            handle: WindowHandle(encode_handle(w.pid, w.id)),
            bounds,
            z_order: out.len() as u32,
            title: w.title,
            app_name: w.owner,
            process_id: w.pid as u32,
            children: Vec::new(),
        });
    }
    Ok(out)
}

/// 窗口里的控件矩形要走辅助功能接口（AXUIElement）逐个跨进程去问，一个浏览器窗口就是几千次
/// 往返，赶不上热键到遮罩出现的时间预算。这一版只按整个窗口框选。
pub fn enumerate_children(_window: WindowHandle) -> AppResult<Vec<PhysicalRect>> {
    Ok(Vec::new())
}

/// 某个屏幕点上最上面的那个普通窗口。我们自己的遮罩、底图、面板都不在第 0 层，天然被跳过；
/// 自己的主窗口、识字窗口在第 0 层，照常算数（长截图的目标可以是它们）。
pub fn window_at(x: i32, y: i32) -> Option<WindowHandle> {
    let screens = geometry::screens();
    let hit = on_screen_windows().into_iter().find(|w| {
        w.layer == 0
            && w.alpha >= 0.05
            && geometry::rect_to_physical_in(&screens, w.bounds).contains_point(x, y)
    })?;
    Some(WindowHandle(encode_handle(hit.pid, hit.id)))
}

/// 鼠标现在在不在"帮手"的窗口上。它们属于别的程序，但点它们不等于离开我们的浮层：
/// - 输入法：候选框、表情面板、按住字母弹出来的重音选择、菜单栏里的输入法菜单 —— 是在往我们的输入框里打字；
/// - 系统截图（⇧⌘4 / ⇧⌘5）的蒙层 —— 多半就是想截开着的浮层，一按下就收掉就截不到了。
///
/// 从上往下看鼠标底下的窗口，看到普通窗口（第 0 层）为止：有的程序在最上面盖着一层看不见、点得穿的窗口。
pub fn cursor_on_helper() -> bool {
    let Some(at) = cursor_point() else {
        return false;
    };
    let own = own_pid();
    for w in on_screen_windows() {
        let b = w.bounds;
        let hit = w.pid != own
            && w.alpha >= 0.05
            && at.x >= b.origin.x
            && at.x < b.origin.x + b.size.width
            && at.y >= b.origin.y
            && at.y < b.origin.y + b.size.height;
        if !hit {
            continue;
        }
        if process_path(w.pid).is_some_and(|path| is_helper(&path)) {
            return true;
        }
        if w.layer <= 0 {
            break;
        }
    }
    false
}

/// 按拥有窗口的那个进程的路径认：系统自带的和第三方的输入法都装在某个「Input Methods」目录里，
/// 系统画输入提示、切换输入法的几个小程序名字里带 TextInput，系统截图是 screencaptureui
fn is_helper(path: &str) -> bool {
    path.contains("/Input Methods/")
        || path.contains("TextInput")
        || path.contains("/screencaptureui.app/")
}

/// 进程的可执行文件路径。输入法有的是扩展、没有登记成应用，`NSRunningApplication` 查不到，问内核
fn process_path(pid: i32) -> Option<String> {
    extern "C" {
        fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    }
    /// 系统规定的最大长度（PROC_PIDPATHINFO_MAXSIZE）
    const MAX: usize = 4096;
    let mut buf = vec![0u8; MAX];
    // SAFETY: 往我们给的缓冲里写，不超过给的长度；返回写了多少字节，出错是 0 或负数。
    let len = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), MAX as u32) };
    let len = usize::try_from(len).ok().filter(|n| *n > 0)?;
    buf.truncate(len);
    String::from_utf8(buf).ok()
}

pub fn is_own_window(window: WindowHandle) -> bool {
    handle_pid(window.0) == own_pid()
}

/// 当前激活的应用最上面的窗口。应用没有窗口（只剩桌面的访达）时窗口号为 0，
/// 进程号照样带着，之后把焦点还给它时够用。
pub fn foreground_window() -> Option<WindowHandle> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let pid = app.processIdentifier();
    let window = on_screen_windows()
        .into_iter()
        .find(|w| w.pid == pid && w.layer == 0)
        .map_or(0, |w| w.id);
    Some(WindowHandle(encode_handle(pid, window)))
}

/// DATO OCR 自己是不是当前激活的应用（键盘事件发给它）
pub fn own_app_active() -> bool {
    NSRunningApplication::currentApplication().isActive()
}

/// DATO OCR 整个被藏起来了（⌘H、别的程序里按 ⌥⌘H「隐藏其他」）
pub fn own_app_hidden() -> bool {
    NSRunningApplication::currentApplication().isHidden()
}

/// 把这个窗口所属的应用激活，就算系统说它已经在最前面也再激活一次：我们的面板刚收起时，
/// "最前面的应用"已经报成了它，键盘却可能还在我们手上
pub fn activate_app(window: WindowHandle) -> bool {
    use objc2_app_kit::NSApplicationActivationOptions;
    let Some(app) = running_app(handle_pid(window.0)) else {
        return false;
    };
    #[allow(deprecated)]
    app.activateWithOptions(NSApplicationActivationOptions::ActivateIgnoringOtherApps)
}

pub fn running_app(pid: i32) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
}

/// 窗口所属的应用：显示名（"微信"、"Safari 浏览器"）和 .app 的路径。
pub fn app_info_of(window: WindowHandle) -> Option<AppInfo> {
    let app = running_app(handle_pid(window.0))?;
    let path = app
        .bundleURL()
        .and_then(|url| url.path())
        .map(|p| PathBuf::from(p.to_string()));
    let name = app
        .localizedName()
        .map(|n| n.to_string())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            path.as_ref()
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    Some(AppInfo {
        name,
        exe_path: path,
    })
}

/// 窗口所属应用的包标识，小写
pub fn bundle_id_of(window: WindowHandle) -> Option<String> {
    autoreleasepool(|_| {
        let id = running_app(handle_pid(window.0))?.bundleIdentifier()?;
        Some(id.to_string().to_lowercase())
    })
}

/// 鼠标位置（全局点坐标）。
pub fn cursor_point() -> Option<CGPoint> {
    // SAFETY: 空来源的事件带着当前鼠标位置；用完释放。
    unsafe {
        let event = ffi::CGEventCreate(std::ptr::null_mut());
        if event.is_null() {
            return None;
        }
        let p = ffi::CGEventGetLocation(event);
        ffi::CFRelease(event.cast_const());
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn helpers_are_told_by_path() {
        for path in [
            "/System/Library/Input Methods/SCIM.app/Contents/PlugIns/SCIM_Extension.appex/Contents/MacOS/SCIM_Extension",
            "/Library/Input Methods/WeType.app/Contents/MacOS/WeType",
            "/System/Library/CoreServices/TextInputMenuAgent.app/Contents/MacOS/TextInputMenuAgent",
            "/System/Library/CoreServices/screencaptureui.app/Contents/MacOS/screencaptureui",
        ] {
            assert!(super::is_helper(path), "{path}");
        }
        assert!(!super::is_helper("/Applications/Safari.app/Contents/MacOS/Safari"));
    }

    #[test]
    fn own_process_has_a_path() {
        let path = super::process_path(std::process::id() as i32).unwrap();
        assert!(std::path::Path::new(&path).exists(), "{path}");
        assert_eq!(super::process_path(-1), None);
    }

    #[test]
    #[ignore]
    fn smoke_enumerate() {
        crate::platform::init_process();
        let started = std::time::Instant::now();
        let windows = super::enumerate_top_level().unwrap();
        println!(
            "{} windows in {}ms",
            windows.len(),
            started.elapsed().as_millis()
        );
        for w in windows.iter().take(20) {
            println!("#{} {:?} [{}] {}", w.z_order, w.bounds, w.app_name, w.title);
        }
        if let Some(fg) = super::foreground_window() {
            println!("foreground: {:?}", super::app_info_of(fg));
        }
    }
}
