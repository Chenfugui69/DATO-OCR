//! 系统外观信息：深浅色、透明效果开关、低电量模式、减少动态效果（规格 06 §3.3）。

use std::path::{Path, PathBuf};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSNumber, NSProcessInfo, NSString, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey, NSUserDefaults, NSURL,
};

use crate::platform::SystemVisuals;

pub fn visuals() -> SystemVisuals {
    // 浅色时这个键不存在，深色时是 "Dark"（"自动"模式下跟着当前实际外观变）
    let dark_mode = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
        .is_some_and(|style| style.to_string().eq_ignore_ascii_case("dark"));
    let workspace = NSWorkspace::sharedWorkspace();
    SystemVisuals {
        dark_mode,
        transparency_enabled: !workspace.accessibilityDisplayShouldReduceTransparency(),
        power_saver: NSProcessInfo::processInfo().isLowPowerModeEnabled(),
        reduced_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        // 这个字段的含义是"系统窗口材质可用"；macOS 上一直有
        mica_supported: true,
    }
}

/// 有内置电池的是 MacBook。新款的型号标识（`Mac14,2` 之类）看不出是不是笔记本，所以问电源。
pub fn device_kind() -> &'static str {
    let battery = std::process::Command::new("pmset")
        .args(["-g", "batt"])
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("InternalBattery"));
    if battery {
        "macbook"
    } else {
        "mac"
    }
}

/// `dir` 所在的盘还能写多少字节。缓存、快照占着、要用时系统会自己腾出来的也算：不算的话，盘看着快满、
/// 其实写得下的 Mac 不少。这个数有的盘（exFAT、网络盘）给不出来，那就按现在空着的算
pub fn free_space(dir: &Path) -> Option<u64> {
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
        // SAFETY: 常量是 Foundation 导出的；这两项的值都是数字
        unsafe {
            [NSURLVolumeAvailableCapacityKey, NSURLVolumeAvailableCapacityForImportantUsageKey]
                .into_iter()
                .filter_map(|key| {
                    let mut value = None;
                    url.getResourceValue_forKey_error(&mut value, key).ok()?;
                    let bytes = value?.downcast::<NSNumber>().ok()?.as_i64();
                    u64::try_from(bytes).ok()
                })
                .max()
        }
    })
}

pub fn pictures_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Pictures"))
}

/// 改名前的旧登录项。Mac 版是改名之后才有的，没有旧的要清。
pub fn remove_autostart_entry(_name: &str) -> bool {
    false
}
