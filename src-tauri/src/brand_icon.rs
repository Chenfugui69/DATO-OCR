//! 软件图标的配色（设置 → 外观）。
//!
//! 八款都放进了程序里，选了哪款就在运行时换上去，不动磁盘上的程序：
//! - macOS：程序坞、⌘Tab 里的图标。**不改 .app 包**：往里面写自定义图标会让签名的严格校验通不过，
//!   屏幕录制、辅助功能的授权认的是签名，丢了就是"明明开着却截不了图"，不值得冒这个险。
//!   代价是退出以后、在访达里看到的还是默认那款。菜单栏图标是单色的，不跟着换
//! - Windows：窗口、任务栏、托盘，和指向本程序的快捷方式
//!
//! 图片由 `scripts/make-icons.mjs` 生成，配色写在 `icons/variants/variants.json`，界面里的标志也读它。

use tauri::{AppHandle, WebviewWindow};

use crate::brand_ids::VARIANTS;
use crate::state::state;
use crate::{platform, tray};

/// 安装包、exe 自己的图标是哪一款（和 variants.json 的 default 一致）
const DEFAULT: &str = "blue";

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

/// 启动时调一次。选的是默认那款就什么都不用做；托盘图标建的时候已经是对的了
pub fn start(app: &AppHandle) {
    if let Some(variant) = chosen(app) {
        platform::brand_icon::apply(app, Some(variant));
    }
}

/// 新建了一个窗口（在主线程上）：Windows 的图标是一个窗口一个窗口设的
pub fn on_window(window: &WebviewWindow) {
    use tauri::Manager;
    if let Some(variant) = chosen(window.app_handle()) {
        platform::brand_icon::apply_to_window(window, variant);
    }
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
        assert_eq!(pick("没有这款"), None);
        assert_eq!(pick("pink"), Some(5));
        assert_eq!(pick("wine"), Some(7));
        // 撤掉的款回到默认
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
    fn resource_ids_stay_above_the_exe_icon() {
        // tauri-build 给 exe 图标用的号
        const EXE_ICON: u16 = 32512;
        assert!(crate::brand_ids::FIRST_RESOURCE > EXE_ICON);
    }
}
