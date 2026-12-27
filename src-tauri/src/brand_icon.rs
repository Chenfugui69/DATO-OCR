//! 软件图标的配色（设置 → 外观）。
//!
//! 八款都放进了程序里，选了哪款就在运行时换上去，不动磁盘上的程序：
//! - macOS：程序坞、⌘Tab 里的图标。**不改 .app 包**：往里面写自定义图标会让签名的严格校验通不过，
//!   屏幕录制、辅助功能的授权认的是签名，丢了就是"明明开着却截不了图"，不值得冒这个险。
//!   代价是退出以后、在访达里看到的还是默认那款。菜单栏图标是单色的，不跟着换
//! - Windows：窗口、任务栏、托盘，和指向本程序的快捷方式
//!
//! 安装包图标由 `scripts/make-icons.mjs` 生成，Windows 窗口和托盘图标见 `scripts/make-taskbar-icons.mjs`。

use tauri::{AppHandle, WebviewWindow};

use crate::brand_ids::VARIANTS;
use crate::state::state;
use crate::{platform, tray};

/// 安装包、exe 自己的图标是哪一款（和 variants.json 的 default 一致）
pub(crate) const DEFAULT: &str = "black";

/// 设置里的值 → 要换成第几款；用安装包里那款就是 None
fn pick(setting: &str) -> Option<usize> {
    if setting == DEFAULT {
        return None;
    }
    VARIANTS.iter().position(|id| *id == setting)
}

/// 用户选的是第几款（`VARIANTS` 里的序号），没选过、选的就是默认那款时是 None
pub fn chosen(app: &AppHandle) -> Option<usize> {
    pick(&state(app).settings.read().appearance.app_icon)
}

/// 设置里换了图标：马上换。哪个线程都能调
pub fn apply(app: &AppHandle) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || platform::brand_icon::apply(&ui, chosen(&ui)));
    tray::icon_changed(app);
}

/// 默认款也要设：macOS 的程序坞可能还记着旧版的图标，Windows 的任务栏有专用图标。
/// 托盘图标创建时已经按系统主题选好了。
pub fn start(app: &AppHandle) {
    let variant = chosen(app);
    if cfg!(target_os = "macos") || variant.is_some() {
        platform::brand_icon::apply(app, variant);
    } else {
        platform::brand_icon::refresh_taskbar(app, None);
    }
}

/// 新建了一个窗口（在主线程上）：Windows 的图标是一个窗口一个窗口设的
pub fn on_window(window: &WebviewWindow) {
    use tauri::Manager;
    platform::brand_icon::apply_to_window(window, chosen(window.app_handle()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json() -> serde_json::Value {
        serde_json::from_str(include_str!("../icons/variants/variants.json")).unwrap()
    }

    #[test]
    fn unknown_and_default_use_the_bundled_icon() {
        assert_eq!(pick("default"), None);
        assert_eq!(pick(DEFAULT), None);
        assert_eq!(pick("black"), None);
        assert_eq!(pick("blue"), Some(0));
        assert_eq!(pick("没有这款"), None);
        assert_eq!(pick("classic"), Some(3));
        assert_eq!(pick("pink"), Some(5));
        assert_eq!(pick("gray"), Some(6));
        assert_eq!(pick("wine"), Some(7));
        // 没有迁移规则的旧款回到默认
        assert_eq!(pick("teal"), None);
    }

    /// 配色表、程序里的名单、设置认得的值三处一致
    #[test]
    fn lists_agree() {
        let json = json();
        assert_eq!(json["default"], DEFAULT);
        let ids: Vec<_> = json["variants"].as_array().unwrap().iter().map(|v| v["id"].as_str().unwrap()).collect();
        assert_eq!(ids, VARIANTS);
        assert_eq!(crate::settings::APP_ICONS[0], "default");
        assert_eq!(&crate::settings::APP_ICONS[1..], VARIANTS);
    }

    /// 每一款都有一个 ico 和两份程序坞图片，而且是图、不是空文件
    #[test]
    fn every_variant_has_its_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/variants");
        for id in VARIANTS {
            for name in [format!("{id}-mac.png"), format!("{id}-mac26.png")] {
                let png = image::open(dir.join(&name)).unwrap_or_else(|e| panic!("{name}：{e}"));
                assert_eq!((png.width(), png.height()), (512, 512), "{name}");
            }
            // 文件头：图标类型 1，六种大小，16 到 256
            let ico = std::fs::read(dir.join(format!("{id}.ico"))).unwrap();
            assert_eq!(&ico[..4], [0, 0, 1, 0], "{id}");
            let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
            let mut sizes: Vec<_> = (0..count).map(|i| ico[6 + i * 16]).collect();
            sizes.sort_unstable();
            // 256 写成 0
            assert_eq!(sizes, [0, 16, 24, 32, 48, 64], "{id}");
        }
        // 安装包用的就是默认那款
        let default = std::fs::read(dir.join(format!("{DEFAULT}.ico"))).unwrap();
        assert_eq!(default, std::fs::read(dir.join("../icon.ico")).unwrap());
    }

    #[test]
    fn window_has_a_plate_and_tray_has_clear_gaps_at_each_native_size() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icons/taskbar");
        let tray_sizes = [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 80, 96, 128, 256];
        let window_sizes = [16, 20, 24, 28, 30, 32, 36, 40, 42, 48, 56, 64, 80, 96, 128, 256];
        for id in VARIANTS {
            for kind in ["window", "light", "dark"] {
                let sizes: &[u32] = if kind == "window" { &window_sizes } else { &tray_sizes };
                let name = format!("{id}-{kind}.ico");
                let ico = std::fs::read(dir.join(&name)).unwrap();
                assert_eq!(&ico[..4], [0, 0, 1, 0], "{name}");
                assert_eq!(usize::from(u16::from_le_bytes([ico[4], ico[5]])), sizes.len());
                for (i, side) in sizes.iter().copied().enumerate() {
                    let entry = &ico[6 + 16 * i..];
                    assert_eq!(&entry[..2], [side as u8; 2]);
                    let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
                    let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
                    let frame = image::load_from_memory(&ico[offset..offset + len]).unwrap().to_rgba8();
                    assert_eq!(frame.dimensions(), (side, side));
                    if kind == "window" {
                        // 圆角之外留空，三行之间和靠近外框的位置都有填充。
                        assert_eq!(frame[(0, 0)][3], 0, "{name} {side}px");
                        assert!((side / 8..7 * side / 8).all(|y| frame[(side / 2, y)][3] > 245), "{name} {side}px");
                        if side >= 48 {
                            let edge = frame[(side / 24 - 1, side / 2)];
                            assert_ne!(edge, frame[(side / 8, side / 2)], "{name} {side}px");
                        }
                        continue;
                    }
                    // 三行间的空白也应完全透明，不能只去掉圆角外的背景。
                    for y in [0, 3 * side / 8, 5 * side / 8, side - 1] {
                        assert!((0..side).all(|x| frame[(x, y)][3] < 16), "{name} {side}px y={y}");
                    }
                    for y in [side / 4, side / 2, 3 * side / 4] {
                        assert!((0..side).any(|x| frame[(x, y)][3] > 180), "{name} {side}px y={y}");
                    }
                }
            }
        }
    }

    #[test]
    fn resource_ids_stay_above_the_exe_icon() {
        // tauri-build 给 exe 图标用的号
        const EXE_ICON: u16 = 32512;
        assert!(crate::brand_ids::FIRST_RESOURCE > EXE_ICON);
    }
}
