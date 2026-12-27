//! 换窗口、任务栏、托盘、快捷方式的图标。八款都在 exe 的资源里（见 build.rs），按资源号取。
//!
//! 任务栏上的图标有两个来源：正在运行的窗口用窗口自己的图标（`WM_SETICON`），固定在任务栏上的用快捷方式的图标，
//! 所以两样都要改。exe 文件自己的图标改不了，一直是默认那款。

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use tauri::image::Image;
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::core::{w, Interface, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile,
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STGM_READWRITE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_RoamingAppData, IShellLinkW, SHChangeNotify,
    SHGetKnownFolderPath, ShellLink, KF_FLAG_DEFAULT, SHCNE_UPDATEITEM, SHCNF_PATHW, SLGP_RAWPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR,
    SYSTEM_METRICS_INDEX, SM_CXICON, SM_CXSMICON, WM_SETICON,
};

use crate::brand_ids::{FIRST_RESOURCE, TRAY_DARK, TRAY_LIGHT, VARIANTS, WINDOW_RESOURCE};

/// exe 自己的图标（tauri-build 用的号）
const EXE_ICON: u16 = 32512;

fn resource(variant: Option<usize>) -> u16 {
    match variant {
        Some(i) if i < VARIANTS.len() => FIRST_RESOURCE + i as u16,
        _ => EXE_ICON,
    }
}

fn variant_index(variant: Option<usize>) -> u16 {
    variant.filter(|&i| i < VARIANTS.len()).unwrap_or_else(|| {
        VARIANTS
            .iter()
            .position(|&id| id == crate::brand_icon::DEFAULT)
            .unwrap_or(0)
    }) as u16
}

fn window_icon(variant: Option<usize>) -> u16 {
    WINDOW_RESOURCE + variant_index(variant)
}

fn tray_icon(variant: Option<usize>, dark: bool) -> u16 {
    let first = if dark { TRAY_DARK } else { TRAY_LIGHT };
    first + variant_index(variant)
}

/// 换成第几款；None = 换回默认那款。主线程上调
pub fn apply(app: &AppHandle, variant: Option<usize>) {
    refresh_taskbar(app, variant);
}

/// 多个系统事件（例如省电模式）共用主题通知，只有任务栏图形或配色变了才刷新。
pub fn refresh_taskbar(app: &AppHandle, variant: Option<usize>) -> bool {
    static CURRENT: AtomicU16 = AtomicU16::new(0);
    let dark = super::system_info::dark_taskbar();
    let tray = tray_icon(variant, dark);
    let previous = CURRENT.swap(tray, Ordering::Relaxed);
    if previous == tray {
        return false;
    }
    // 只切换了系统主题时，仅通知调用方刷新托盘，不重写窗口和快捷方式。
    if previous == tray_icon(variant, !dark) {
        return true;
    }
    let id = window_icon(variant);
    for window in app.webview_windows().values() {
        set_window_icon(window, id);
    }
    update_shortcuts(resource(variant), id);
    true
}

/// 新建的窗口补上。主线程上调
pub fn apply_to_window(window: &WebviewWindow, variant: Option<usize>) {
    set_window_icon(window, window_icon(variant));
}

/// 透明图标已包含 Windows 常用缩放比例对应的帧，系统直接按像素取用。
pub fn tray(variant: Option<usize>) -> Option<Image<'static>> {
    // SAFETY: 只读系统参数
    let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) }.max(16) as u32;
    let id = tray_icon(variant, super::system_info::dark_taskbar());
    Image::from_icon_resource(id, side, side)
        .map_err(|err| tracing::warn!("取托盘图标失败：{err}"))
        .ok()
}

#[test]
fn windows_and_pinned_items_use_a_plate_only_the_tray_uses_theme_marks() {
    assert_eq!(resource(None), EXE_ICON);
    for (i, &name) in VARIANTS.iter().enumerate() {
        assert_eq!(resource(Some(i)), FIRST_RESOURCE + i as u16);
        let window = window_icon(Some(i));
        assert_eq!(window, WINDOW_RESOURCE + i as u16);
        if name == crate::brand_icon::DEFAULT {
            assert_eq!(window_icon(None), window);
            assert_eq!(window_icon(Some(usize::MAX)), window);
        }
        for (dark, first) in [(false, TRAY_LIGHT), (true, TRAY_DARK)] {
            let id = tray_icon(Some(i), dark);
            assert_eq!(id, first + i as u16);
            assert_ne!(id, resource(Some(i)));
            assert_ne!(id, window);
            if name == crate::brand_icon::DEFAULT {
                assert_eq!(tray_icon(None, dark), id);
                assert_eq!(tray_icon(Some(usize::MAX), dark), id);
            }
        }
    }
}

/// 小的（标题栏、Alt+Tab 的角标）和大的（任务栏、Alt+Tab）都要设，Tauri 的 `set_icon` 只设小的
fn set_window_icon(window: &WebviewWindow, id: u16) {
    let Ok(handle) = super::effects::native_handle(window) else {
        return;
    };
    let hwnd = HWND(handle as *mut core::ffi::c_void);
    // SAFETY: 窗口是自己的、在它所属的线程（主线程）上发消息，不会互相等；图标句柄整个进程期间都留着
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        for (which, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            if let Some(icon) = load(id, metric, dpi) {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon)));
            }
        }
    }
}

/// 按系统要的大小从 exe 里取一个图标。窗口用着的图标不能释放，所以取过的都留着，下次直接用
fn load(id: u16, metric: SYSTEM_METRICS_INDEX, dpi: u32) -> Option<isize> {
    static ICONS: Mutex<Option<HashMap<(u16, i32), isize>>> = Mutex::new(None);
    // SAFETY: 只读系统参数
    let side = unsafe { GetSystemMetricsForDpi(metric, dpi) };
    let mut icons = ICONS.lock();
    let icons = icons.get_or_insert_with(HashMap::new);
    if let Some(icon) = icons.get(&(id, side)) {
        return Some(*icon);
    }
    // SAFETY: 从自己的 exe 里取资源；资源号按 MAKEINTRESOURCE 的写法放在指针里
    let icon = unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).ok()?;
        LoadImageW(
            Some(module.into()),
            PCWSTR(id as usize as *const u16),
            IMAGE_ICON,
            side,
            side,
            LR_DEFAULTCOLOR,
        )
    };
    match icon {
        Ok(icon) => {
            icons.insert((id, side), icon.0 as isize);
            Some(icon.0 as isize)
        }
        Err(err) => {
            tracing::warn!(id, side, "取窗口图标失败：{err}");
            None
        }
    }
}

// ───────────────────────── 快捷方式 ─────────────────────────

/// 开始菜单、桌面、固定在任务栏上的快捷方式跟着换。只动指向本程序的，出错只记日志
fn update_shortcuts(id: u16, pinned_id: u16) {
    // 测试实例（数据放在别处）不碰用户的快捷方式
    if std::env::var_os("CHENOCR_TEST_DATA_DIR").is_some() {
        return;
    }
    // 连点着换几款时，只做最后一次
    static LATEST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let turn = LATEST.fetch_add(1, Ordering::SeqCst) + 1;
    let spawned = std::thread::Builder::new()
        .name("brand-icon".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            if LATEST.load(Ordering::SeqCst) != turn {
                return;
            }
            // SAFETY: 这条线程自己初始化、自己收尾；COM 对象都在 `scan` 里用完就放
            unsafe {
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                    return;
                }
                scan(id, pinned_id);
                CoUninitialize();
            }
        });
    if let Err(err) = spawned {
        tracing::warn!("起不了换快捷方式图标的线程：{err}");
    }
}

/// 调用前这条线程要初始化过 COM
unsafe fn scan(id: u16, pinned_id: u16) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let pinned = known_folder(&FOLDERID_RoamingAppData)
        .map(|p| p.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"));
    // 安装版升级后，还要检查用户自行创建或改过名字的快捷方式。
    let old = legacy_exe(&exe);
    static DESKTOP: AtomicU16 = AtomicU16::new(EXE_ICON);
    let mut folders = vec![(pinned, pinned_id)];
    if DESKTOP.swap(id, Ordering::Relaxed) != id || old.is_some() {
        folders.push((known_folder(&FOLDERID_Programs), id));
        folders.push((known_folder(&FOLDERID_Desktop), id));
    }
    for (dir, id) in folders {
        let Some(dir) = dir else { continue };
        let mut links = Vec::new();
        collect_links(&dir, 0, &mut links);
        for link in links {
            match unsafe { retarget(&link, &exe, old.as_deref(), id) } {
                Ok(true) => tracing::info!(id, "已更新快捷方式"),
                Ok(false) => {}
                Err(err) => tracing::warn!("更新快捷方式失败：{err}"),
            }
        }
    }
}

/// 只有登记在当前用户 NSIS 卸载项里的安装版能接管旧路径。
/// 即使目录相同，旧路径仍有文件或无法确认已删除时也不碰。
fn legacy_exe(exe: &Path) -> Option<PathBuf> {
    if cfg!(debug_assertions) || crate::paths::portable_dir().is_some() {
        return None;
    }
    let read = |name: PCWSTR| {
        let mut buf = [0u16; 1024];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: 只读取 REG_SZ，输出长度为缓冲区的字节数，失败时不使用缓冲区。
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DATO OCR"),
                name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        }
        .is_ok()
        .then(|| super::util::from_wide(&buf))
    };
    let dir = read(w!("InstallLocation"))?;
    let name = read(w!("MainBinaryName"))?;
    installed_legacy_path(exe, &dir, &name, |path| {
        std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    })
}

fn installed_legacy_path(
    exe: &Path,
    dir: &str,
    name: &str,
    missing: impl FnOnce(&Path) -> bool,
) -> Option<PathBuf> {
    let dir = Path::new(dir.trim_matches('"'));
    if !dir.is_absolute() || !name.eq_ignore_ascii_case("DATO OCR.exe") || !same_file(&dir.join(name), exe) {
        return None;
    }
    let old = dir.join("chenocr.exe");
    missing(&old).then_some(old)
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: 返回的字符串由 CoTaskMemFree 释放
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.map(PathBuf::from)
    }
}

/// 文件夹里的 .lnk，开始菜单往下多看一层（程序自己的文件夹）
fn collect_links(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 1 {
                collect_links(&path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
            out.push(path);
        }
    }
}

/// 改目标和改图标独立判断。安装程序可能已经更新目标，但图标仍指向旧文件。
unsafe fn retarget(link: &Path, exe: &Path, old: Option<&Path>, id: u16) -> windows::core::Result<bool> {
    let file = wide(link);
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let persist: IPersistFile = shell.cast()?;
        persist.Load(PCWSTR(file.as_ptr()), STGM_READWRITE)?;

        let mut buf = [0u16; 1024];
        shell.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        let target = from_wide(&buf);
        let Some(change_target) = target_change(&target, exe, old) else {
            return Ok(false);
        };
        let mut icon_path = [0u16; 1024];
        let mut index = 0i32;
        shell.GetIconLocation(&mut icon_path, &mut index)?;
        let icon = icon_change(&from_wide(&icon_path), index, exe, old, id);
        if !change_target && icon.is_none() {
            return Ok(false);
        }
        let path = wide(exe);
        if change_target {
            // 原地修改，保留用户设置的参数、工作目录、快捷键等。
            shell.SetPath(PCWSTR(path.as_ptr()))?;
        }
        match icon {
            Some(0) => shell.SetIconLocation(w!(""), 0)?,
            Some(index) => shell.SetIconLocation(PCWSTR(path.as_ptr()), index)?,
            None => {}
        }
        persist.Save(PCWSTR(file.as_ptr()), true)?;
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            Some(file.as_ptr() as *const core::ffi::c_void),
            None,
        );
    }
    Ok(true)
}

/// None 表示不属于本程序。只看完整路径，不能根据快捷方式名或文件名判断。
fn target_change(target: &Path, exe: &Path, old: Option<&Path>) -> Option<bool> {
    if same_file(target, exe) {
        Some(false)
    } else {
        old.filter(|path| same_file(target, path)).map(|_| true)
    }
}

/// None 保留原图标，0 恢复 exe 默认图标，负数为指定资源号。
fn icon_change(now: &Path, index: i32, exe: &Path, old: Option<&Path>, id: u16) -> Option<i32> {
    let empty = now.as_os_str().is_empty();
    let legacy = old.is_some_and(|path| same_file(now, path));
    if !empty {
        if !legacy && !same_file(now, exe) {
            return None; // 用户自选的外部图标
        }
        let managed = index == 0
            || index == -i32::from(EXE_ICON)
            || [FIRST_RESOURCE, TRAY_LIGHT, TRAY_DARK, WINDOW_RESOURCE]
                .into_iter()
                .any(|first| {
                    let start = -i32::from(first);
                    index <= start && index > start - VARIANTS.len() as i32
                });
        if !managed {
            return legacy.then_some(index); // 自选了 exe 中的其他图标，只更新路径
        }
    }
    if id == EXE_ICON {
        (!empty).then_some(0)
    } else {
        let want = -i32::from(id);
        (empty || legacy || index != want).then_some(want)
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let plain = |p: &Path| {
        let s = p.to_string_lossy().to_lowercase();
        s.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(s)
    };
    !a.as_os_str().is_empty() && plain(a) == plain(b)
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> PathBuf {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    PathBuf::from(OsString::from_wide(&buf[..end]))
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn migration_requires_the_registered_exe_and_a_vacant_old_path() {
        let exe = Path::new(r"\\?\D:\应用\DATO OCR\DATO OCR.exe");
        let dir = r#""D:\应用\DATO OCR""#;
        let name = "DATO OCR.exe";
        let old = Path::new(r"D:\应用\DATO OCR\chenocr.exe");
        assert_eq!(installed_legacy_path(exe, dir, name, |_| true).as_deref(), Some(old));
        assert!(installed_legacy_path(exe, dir, name, |_| false).is_none());
        assert!(installed_legacy_path(exe, dir, "chenocr.exe", |_| true).is_none());
        assert!(installed_legacy_path(exe, r"D:\其他\DATO OCR", name, |_| true).is_none());
        assert!(installed_legacy_path(exe, ".", name, |_| true).is_none());
    }

    #[test]
    fn only_matching_shortcuts_migrate_and_custom_icons_survive() {
        let exe = Path::new(r"D:\工具\DATO OCR.exe");
        let old = Path::new(r"D:\工具\chenocr.exe");
        let other = Path::new(r"C:\其他\chenocr.exe");
        assert_eq!(target_change(old, exe, None), None);
        assert_eq!(target_change(other, exe, Some(old)), None);
        assert_eq!(target_change(Path::new(r"d:\工具\CHENOCR.EXE"), exe, Some(old)), Some(true));
        assert_eq!(target_change(exe, exe, Some(old)), Some(false));

        let pinned = WINDOW_RESOURCE + 2;
        let icon = |path, index| icon_change(path, index, exe, Some(old), pinned);
        let wanted = -i32::from(pinned);
        assert_eq!(icon(Path::new(r"C:\我的图标.ico"), 0), None);
        assert_eq!(icon(other, 0), None);
        assert_eq!(icon(old, 3), Some(3));
        assert_eq!(icon(exe, 3), None);
        assert_eq!(icon(old, -i32::from(TRAY_DARK + 1)), Some(wanted));
        assert_eq!(icon(old, wanted), Some(wanted));
        assert_eq!(icon(exe, wanted), None);
        assert_eq!(icon(Path::new(""), 0), Some(wanted));
        assert_eq!(icon_change(old, 0, exe, Some(old), EXE_ICON), Some(0));
        assert_eq!(icon_change(Path::new(""), 0, exe, Some(old), EXE_ICON), None);
    }
}
