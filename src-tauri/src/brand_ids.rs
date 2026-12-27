//! 软件图标有哪几款、在 Windows 的 exe 里各是几号资源。build.rs 和程序共用这一份，
//! 顺序就是资源号的顺序，不能打乱（用户的快捷方式里记着号）。加新的只能往后加。

/// 和 `icons/variants/variants.json` 里的 id 一一对应。原版、浅灰分别沿用明黄和紫罗兰的资源号。
pub const VARIANTS: [&str; 8] = ["blue", "black", "white", "classic", "orange", "pink", "gray", "wine"];

/// 第一款的资源号，后面的依次加一。
/// 一定要比 exe 自己的图标（32512）大：资源管理器拿号最小的那个当 exe 的图标，用小号会把它顶掉
#[cfg_attr(not(windows), allow(dead_code))]
pub const FIRST_RESOURCE: u16 = 32601;

/// 右下角的透明托盘图形按系统深浅色各占一组，保留旧版本的资源号。
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRAY_LIGHT: u16 = 32621;
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRAY_DARK: u16 = 32641;

/// 运行中的窗口、Alt+Tab 和任务栏固定项使用有边框的完整图标。
#[cfg_attr(not(windows), allow(dead_code))]
pub const WINDOW_RESOURCE: u16 = 32661;
