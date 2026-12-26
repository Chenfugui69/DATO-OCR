//! 软件图标有哪几款、在 Windows 的 exe 里各是几号资源。build.rs 和程序共用这一份，
//! 顺序就是资源号的顺序，不能打乱（用户的快捷方式里记着号）。加新的只能往后加。

/// 和 `icons/variants/variants.json` 里的 id 一一对应
pub const VARIANTS: [&str; 8] = ["blue", "black", "white", "yellow", "orange", "pink", "purple", "wine"];

/// 第一款的资源号，后面的依次加一。
/// 一定要比 exe 自己的图标（32512）大：资源管理器拿号最小的那个当 exe 的图标，用小号会把它顶掉
#[cfg_attr(not(windows), allow(dead_code))]
pub const FIRST_RESOURCE: u16 = 32601;

/// 无底板的任务栏图标按系统深浅色各占一组，不改原有快捷方式记下的资源号。
#[cfg_attr(not(windows), allow(dead_code))]
pub const TASKBAR_LIGHT: u16 = 32621;
#[cfg_attr(not(windows), allow(dead_code))]
pub const TASKBAR_DARK: u16 = 32641;
