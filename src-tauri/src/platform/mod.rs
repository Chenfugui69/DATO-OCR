//! 跨平台抽象层（规格 07）。
//!
//! **铁律**：`platform/` 之外禁止出现 `#[cfg(windows)]` / `use windows::`，
//! 签名里禁止出现 HWND 之类的平台类型（一律包成 u64）。
//!
//! 规格草案里是 8 个 trait；这里落地成一组模块级函数，由编译期选择 `sys` 实现。
//! 效果相同 —— macOS 移植时只需在 `macos/` 里补齐同名函数，上层零改动 ——
//! 但省掉了 trait object 和一堆只有一个实现的样板。
//!
//! | 能力 | Windows | macOS |
//! |---|---|---|
//! | 抓屏 | GDI / 自己开的 WGC 会话（xcap 只枚举显示器） | CGWindowListCreateImage，需「屏幕录制」权限 |
//! | 窗口枚举 | EnumWindows + DWM 扩展边框 | CGWindowListCopyWindowInfo |
//! | 冻结底图层 | 分层窗口 + UpdateLayeredWindow | NSWindow + CALayer |
//! | 浮层窗口 | 置顶窗口 | 不激活应用的 NSPanel |
//! | 剪贴板 | AddClipboardFormatListener | NSPasteboard changeCount 轮询 |
//! | 输入模拟 | SendInput | CGEvent，需「辅助功能」权限 |
//! | 全局钩子 | WH_MOUSE_LL / WH_KEYBOARD_LL | NSEvent 监听 + CGEventTap |
//! | 密钥 | DPAPI | 钥匙串里的主密钥 + AES-GCM |
//! | 系统 OCR | Windows.Media.Ocr | Vision.framework |

mod generic;
pub mod types;

pub use types::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use self::macos as sys;

use std::path::Path;
use std::sync::mpsc::Sender;

use image::RgbaImage;
use tauri::utils::config::WindowEffectsConfig;
use tauri::{AppHandle, Manager, Runtime, WebviewWindow, WebviewWindowBuilder};

use crate::error::AppResult;

/// 进程启动最早期调用：声明 Per-Monitor V2 DPI 感知等。
pub fn init_process() {
    sys::init_process()
}

/// 静默启动（不显示主窗口）完成后调用：别让一个没有窗口的应用占着前台。
pub fn after_silent_start() {
    sys::after_silent_start()
}

/// 用户点了程序坞图标要求重新打开应用（只有 macOS 有这个事件）。
pub fn is_reopen_event(event: &tauri::RunEvent) -> bool {
    sys::is_reopen_event(event)
}

/// 这个平台的默认热键。
pub fn default_hotkeys() -> &'static DefaultHotkeys {
    &sys::DEFAULT_HOTKEYS
}

/// 托盘菜单项的文字：功能名后面带上快捷键，按平台的习惯写。
pub fn menu_label(text: &str, accelerator: &str) -> String {
    sys::menu_label(text, accelerator)
}

/// 左键点托盘图标是不是直接弹菜单（macOS 的习惯）。false = 左键打开主窗口、右键弹菜单。
pub fn tray_menu_on_left_click() -> bool {
    sys::TRAY_MENU_ON_LEFT_CLICK
}

/// 托盘图标是不是单色的"模板图"，由系统按菜单栏深浅自动上色（macOS）。
pub fn tray_icon_is_template() -> bool {
    sys::TRAY_ICON_IS_TEMPLATE
}

/// 要用户手动授予的系统权限的当前状态（macOS 的屏幕录制、辅助功能）。
pub fn permissions() -> Permissions {
    sys::permissions()
}

/// 弹出系统的授权引导 / 打开对应的系统设置页。
pub fn request_permission(which: Permission) {
    sys::request_permission(which)
}

// ───────────────────────── 手机短信 ─────────────────────────

/// 能不能读到手机转发来的短信（macOS 的「信息」）。
pub fn sms_supported() -> bool {
    sys::sms_supported()
}

/// 开一个后台线程盯着新短信，收到的发进 `tx`。`enabled()` 返回 false 时不读，
/// 再次打开后只管打开之后收到的。只调一次。
pub fn start_sms_watcher(tx: Sender<SmsMessage>, enabled: Box<dyn Fn() -> bool + Send>) {
    sys::start_sms_watcher(tx, enabled)
}

// ───────────────────────── 抓屏 ─────────────────────────

pub fn list_monitors() -> AppResult<Vec<MonitorInfo>> {
    sys::capture::list_monitors()
}

/// 抓取全部显示器。顺序：主屏在前，其余按 x、y 排。
/// 截图开始时抓全部屏幕。`accurate` 只对 Windows 有用，见 `windows::capture::capture_all`
pub fn capture_all(accurate: bool) -> AppResult<Vec<(MonitorInfo, RgbaImage)>> {
    sys::capture::capture_all(accurate)
}

pub fn capture_monitor(id: MonitorId) -> AppResult<RgbaImage> {
    sys::capture::capture_monitor(id)
}

/// 连续录一块屏里的一个区域（GIF 用）。`start(显示器, 区域)`：区域是这块屏内的物理像素；
/// `next` 取这个区域的新画面（不透明 RGBA），没有新画面时等到超时返回 None；drop 时停止。
pub use sys::capture::ScreenRecorder;
/// 录视频（MP4）的写入器：`create` → `start`（第 0 毫秒）→ 每帧 `push` → `finish`。只在一个线程上用
pub use sys::VideoWriter;
/// 朗读一段文字（`lang` 是翻译用的语言代码，`auto` 按文字猜）。平台没做时返回错误 "unsupported"
pub fn speak(text: &str, lang: &str, options: &SpeakOptions) -> AppResult<()> {
    sys::speak(text, lang, options)
}

pub fn stop_speaking() {
    sys::stop_speaking()
}

pub fn is_speaking() -> bool {
    sys::is_speaking()
}

/// 系统里装好的朗读声音；平台没做时为空
pub fn voices() -> Vec<Voice> {
    sys::voices()
}

/// 截图框选界面元素：`window` 里屏幕物理坐标 `(x, y)` 下面的元素，由里到外（最后是窗口本身）。
/// 没权限、平台没做时返回空
pub fn elements_at(window: WindowHandle, x: i32, y: i32) -> AppResult<Vec<UiElement>> {
    sys::elements_at(window, x, y)
}

/// `(x, y)` 附近的界面元素（链上往上几层的子元素），给遮罩先存着，鼠标挪到旁边时不用等
pub fn elements_near(window: WindowHandle, x: i32, y: i32) -> AppResult<Vec<UiElement>> {
    sys::elements_near(window, x, y)
}

/// 这个点（物理像素）下面是不是能打字的地方。只有 Windows 问得到，别的平台 None
pub fn editable_at(x: i32, y: i32) -> Option<bool> {
    #[cfg(windows)]
    {
        sys::elements::editable_at(x, y)
    }
    #[cfg(target_os = "macos")]
    {
        sys::editable_at(x, y)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (x, y);
        None
    }
}

/// 现在选中的字在屏幕上的位置（划词按钮"跟着文段"用）。macOS 的划词监听自己就带着它，这里只有 Windows 要问
pub fn selection_text_bounds(x: i32, y: i32) -> Option<TextBounds> {
    #[cfg(windows)]
    {
        sys::elements::selection_bounds(x, y)
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y);
        None
    }
}

/// 摄像头画面（录视频时叠在角落）：`start(边长)` 之后 `latest` 随时取最新一帧（正方形、已镜像）
pub use sys::Camera;

/// 剪辑录好的视频：取一段、变速，按 `encoding` 重新编码；`mix` 时几条音轨混成一条，否则各自保留
pub fn export_video(
    src: &std::path::Path,
    dst: &std::path::Path,
    edit: VideoEdit,
    encoding: VideoEncoding,
    mix: bool,
) -> AppResult<()> {
    sys::export_video(src, dst, edit, encoding, mix)
}

/// 麦克风 / 摄像头的授权状态
pub fn media_access(kind: MediaKind) -> MediaAccess {
    sys::media_access(kind)
}

/// 还没问过就弹系统授权框，等用户点完；返回结果
pub fn request_media_access(kind: MediaKind) -> MediaAccess {
    sys::request_media_access(kind)
}

/// 屏幕上这一块（屏幕物理像素）现在的画面。拿不到（没权限、平台没做）返回 None。
/// 划词按钮是一颗玻璃珠：按底下画面的明暗用浅色或深色玻璃，并把这块画面放进珠子里做出透镜 / 磨砂的效果。
/// `below`：只要这个窗口底下的画面（它自己不算）—— 按钮还显示着就要换位置时，别把旧的那颗抓进去。
pub fn screen_patch(rect: PhysicalRect, below: Option<WindowHandle>) -> Option<RgbaImage> {
    sys::capture::patch(rect, below)
}

/// 预先支付首次抓屏的初始化开销（冷 137ms vs 热 49ms），结果丢弃。Windows 上只热 GDI，
/// WGC 的显卡设备用到才建（见 `windows::capture::gpu`）。
pub fn warm_up_capture(accurate: bool) {
    sys::capture::warm_up(accurate)
}

/// 显示器配置变化 / 睡眠唤醒 / 系统主题变化时回调（回调必须立刻返回）。
pub fn watch_system_events(handler: fn(SystemEvent)) {
    sys::system_events::install(handler)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    DisplayChanged,
    Resumed,
    ThemeChanged,
    /// 要注销 / 关机 / 重启电脑了（Windows 的 WM_QUERYENDSESSION，macOS 的 NSWorkspaceWillPowerOff）
    SessionEnding,
}

// ───────────────────────── 窗口 ─────────────────────────

/// 按 Z 序从上到下枚举可见顶层窗口（已过滤最小化、隐藏、工具窗、本进程窗口）。
pub fn enumerate_windows() -> AppResult<Vec<WindowInfo>> {
    sys::window_enum::enumerate_top_level()
}

/// 指定窗口内的可见子控件矩形（截图时的区域细分检测）。
pub fn enumerate_children(window: WindowHandle) -> AppResult<Vec<PhysicalRect>> {
    sys::window_enum::enumerate_children(window)
}

pub fn foreground_window() -> Option<WindowHandle> {
    sys::window_enum::foreground_window()
}

/// 诊断用：窗口所属的应用现在键盘焦点在哪（macOS；其他平台 None）
pub fn focused_element(window: WindowHandle) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        sys::focused_element(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        None
    }
}

/// DATO OCR 自己是不是当前激活的应用（键盘事件发给它）。只有 macOS 问得到，其他平台给 false
pub fn own_app_active() -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::window_enum::own_app_active()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// 把窗口所属的应用叫到前台（macOS 上就算它已经是"最前面的应用"也再激活一次）
pub fn activate_app(window: WindowHandle) {
    #[cfg(target_os = "macos")]
    {
        sys::window_enum::activate_app(window);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = focus_window(window);
    }
}

/// 这个窗口是不是 DATO OCR 自己的。
pub fn is_own_window(window: WindowHandle) -> bool {
    sys::window_enum::is_own_window(window)
}

/// 某个屏幕点上实际可见的顶层窗口（跳过鼠标穿透的窗口）。
pub fn window_at(x: i32, y: i32) -> Option<WindowHandle> {
    sys::window_enum::window_at(x, y)
}

pub fn app_info_of(window: WindowHandle) -> Option<AppInfo> {
    sys::window_enum::app_info_of(window)
}

/// 把焦点还给指定窗口（绕过前台锁）。
pub fn focus_window(window: WindowHandle) -> AppResult<()> {
    sys::input::focus_window(window)
}

/// 长截图：让滚轮发给这个窗口。Windows 上要把焦点交给它；macOS 的滚轮跟着鼠标走，不用动。
pub fn route_scroll_to(window: WindowHandle) -> AppResult<()> {
    sys::input::route_scroll_to(window)
}

/// 长截图自动滚动：在屏幕物理坐标 `at` 处发合成滚轮，`delta` 负数 = 往下看（单位见
/// `SCROLL_UNIT`）。指针在 `region` 里就原地滚；不在时 macOS 只改事件位置、指针不动，
/// Windows 指针会瞬间挪过去再挪回来（SendInput 只能发给指针下的窗口）。
pub fn synthesize_scroll(at: (i32, i32), region: PhysicalRect, delta: i32) -> AppResult<()> {
    sys::input::synthesize_scroll(at, region, delta)
}

/// 能不能发合成滚轮（macOS 要「辅助功能」权限；`prompt` 为真且没有权限时弹系统授权引导）
pub fn can_synthesize_scroll(prompt: bool) -> bool {
    sys::input::can_synthesize_scroll(prompt)
}

/// 合成滚轮的单位：(一格的量, 一个单位大约滚多少逻辑像素)。Windows 是 WHEEL_DELTA（120 = 一格，
/// 浏览器里一格约 100 逻辑像素，老程序是三行、更少）；macOS 发的是像素单位（1 = 1 点）
#[cfg(windows)]
pub const SCROLL_UNIT: (i32, f64) = (120, 100.0 / 120.0);
#[cfg(target_os = "macos")]
pub const SCROLL_UNIT: (i32, f64) = (1, 1.0);

/// 长截图的输入钩子要不要吞掉空格（自动滚动进行中拿它当暂停键）。钩子卸载时自动复位
pub fn set_longshot_space_capture(on: bool) {
    sys::hook::set_swallow_space(on);
}

pub fn cursor_position() -> Option<(i32, i32)> {
    sys::input::cursor_position()
}

/// Tauri 窗口的原生句柄（不透明 u64）。
pub fn native_handle(window: &WebviewWindow) -> AppResult<u64> {
    sys::effects::native_handle(window)
}

/// 窗口是否从抓屏结果里排除（Win10 2004+）。
pub fn set_exclude_from_capture(window: &WebviewWindow, exclude: bool) {
    sys::effects::set_exclude_from_capture(window, exclude)
}

/// 应用设置里的深浅色（system | light | dark）同步给原生层：系统材质（毛玻璃）、原生菜单按它画。
pub fn apply_theme(app: &AppHandle, theme: &str) {
    sys::effects::apply_theme(app, theme);
}

/// 面板的滑入滑出是不是由平台挪窗口来做（见 `slide_window`）。不是的话由页面自己做动画。
/// `glass`：面板开着毛玻璃（窗口就是面板本身，页面在窗口里没有地方可滑）。
pub fn slides_windows(glass: bool) -> bool {
    sys::effects::slides_windows(glass)
}

/// 面板滑入前 / 滑出后待的位置。`rect` 是面板停稳时的位置。
pub fn slide_start(rect: PhysicalRect, monitor: &MonitorInfo) -> PhysicalRect {
    sys::effects::slide_start(rect, monitor)
}

/// 把窗口从现在的位置滑到目标位置（屏幕物理像素），`ms` 毫秒。
pub fn slide_window(window: &WebviewWindow, to: PhysicalRect, ms: u32) {
    sys::effects::slide_window(window, to, ms);
}

/// 悬浮的底部面板盖住程序坞 / 任务栏时，离屏幕底边留多少（逻辑像素）。
pub fn over_dock_gap() -> f64 {
    sys::effects::OVER_DOCK_GAP
}

/// 窗口的位置和所在屏的可用区域。None = 这个平台上页面自己读（`window.screenX` 那一套是准的）。
pub fn window_placement(window: &WebviewWindow) -> Option<WindowPlacement> {
    sys::effects::window_placement(window)
}

/// 鼠标已经按在窗口上：跟着鼠标改窗口大小或者挪窗口，直到松开。
/// `direction`：North / South / East / West / NorthEast / NorthWest / SouthEast / SouthWest，或者 Move（挪）。
/// `min`：窗口最小多大；`top_inset`：窗口顶上不属于面板的那一截（划词面板的预留区），挪的时候面板本身
/// 可以一直挪到屏幕顶，这一截允许伸到屏幕外面。都是逻辑像素。
/// 返回 false = 这个平台用 Tauri 自带的 `startResizeDragging` / `startDragging` 就行。
pub fn start_resize_drag(
    window: &WebviewWindow,
    direction: &str,
    min: (f64, f64),
    top_inset: f64,
) -> bool {
    sys::effects::start_resize_drag(window, direction, min, top_inset)
}

/// 鼠标现在是不是在这个窗口上（含四周拖边改大小的那一圈）。
// Windows 上翻译面板改用"鼠标下面是不是面板窗口"来判断（见 translate::selection::outside_click）
#[cfg_attr(windows, allow(dead_code))]
pub fn cursor_in_window(window: &WebviewWindow) -> bool {
    sys::effects::cursor_in_window(window)
}

/// 浮层要不要盖在程序坞上面（macOS：程序坞比普通浮层高一层；别的平台不用管）。
pub fn set_above_dock(window: &WebviewWindow, above: bool) {
    sys::effects::set_above_dock(window, above);
}

/// 截图遮罩显示 / 收起时调：显示着的时候能被抓屏看到，收起时排除。
///
/// 远程控制、屏幕共享、录屏软件看到的画面都是抓屏抓来的，遮罩一直排除的话，对面只看到屏幕不动，
/// 看不到选区和工具条（用户用远程控制时报过）。收起时必须排除：刚藏起来的窗口在下一帧合成之前
/// 还可能被抓到，连着截两张图时第二张里会有上一次的遮罩。
/// 长截图、录 GIF 期间遮罩一直显示着，那时要另外排除掉（提示条、控制条不能被录进去）。
pub fn set_overlay_capturable(window: &WebviewWindow, visible: bool) {
    sys::effects::set_overlay_capturable(window, visible)
}

/// 收起截图遮罩。macOS 上还会缩到最小：藏着的透明窗口仍按整块屏的大小留着画面缓冲（5K 屏一个
/// 将近 190MB）。下次截图摆窗口时（`place_window`）会铺回整屏。
pub fn park_overlay(window: &WebviewWindow) {
    sys::effects::park_overlay(window)
}

/// 遮罩要拿来截图了：作废之前的 `park_overlay`（它稍后才真的藏窗口）
pub fn unpark_overlay(window: &WebviewWindow) {
    sys::effects::unpark_overlay(window)
}

/// 让这个窗口里的页面按屏幕的刷新率刷新（macOS 上网页默认压在 60 帧上下，高刷屏上拖动不跟手）。
/// 每个窗口的页面开始加载时调（`lib.rs` 的 `on_page_load`）。Windows 上的网页本来就跟着屏幕刷新率，不用做事。
pub fn unlock_frame_rate(window: &WebviewWindow) {
    sys::effects::unlock_frame_rate(window);
}

/// 结束这个窗口的网页进程（页面卡死时用，见 web_watch.rs）。结束了返回 true；macOS 之后系统会通知
/// 网页进程没了、页面自动重新加载，Windows 要上层自己重新加载。做不到返回 false，由上层直接重新加载页面。
pub fn kill_web_content(window: &WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    return sys::effects::kill_web_content(window);
    #[cfg(windows)]
    return sys::webview_idle::kill_renderer(window);
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = window;
        false
    }
}

/// 窗口藏起来一阵之后，让里面的网页进入省内存状态，再显示时恢复（Windows：WebView2 自己不知道
/// 宿主窗口藏起来了，见 `windows/webview_idle.rs`；macOS 的 WKWebView 自己会处理）。
/// 每个窗口的页面开始加载时调（`lib.rs` 的 `on_page_load`）；截图遮罩不调。
pub fn track_webview_idle(window: &WebviewWindow) {
    #[cfg(windows)]
    sys::webview_idle::track(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// 窗口不抢焦点地置顶显示（toast 之类）。
/// 让窗口永远不被激活（点它、显示它都不抢焦点）。悬浮按钮这类"浮在别人上面"的窗口用。
pub fn set_no_activate(window: &WebviewWindow) {
    sys::effects::set_no_activate(window);
}

/// 建一个浮层窗口：能浮在别的程序（包括全屏的）上面，收键盘时不把用户正在用的程序切走。
/// 浮层一律用它建，不要直接 `builder.build()`（macOS 上窗口的种类在创建那一刻就定了）。
pub fn build_floating(
    builder: WebviewWindowBuilder<'_, tauri::Wry, AppHandle>,
    kind: FloatingKind,
) -> AppResult<WebviewWindow> {
    let built = sys::effects::build_floating(builder, kind);
    crate::webview_env::built(&built);
    let window = built?;
    // Windows 的背板、留边、窗口区域按窗口句柄记着，窗口销毁时要清掉（毛玻璃面板都是浮层，从这里建）
    #[cfg(windows)]
    sys::effects::forget_on_destroy(&window);
    Ok(window)
}

/// 这个窗口现在是不是用户正在用的那个（收键盘的那个）。
pub fn window_is_foreground(window: &WebviewWindow) -> bool {
    sys::effects::is_foreground(window)
}

/// 把键盘焦点交给窗口（窗口要已经显示）。浮层拿焦点不会把整个应用切到前台。
pub fn take_focus(window: &WebviewWindow) -> AppResult<()> {
    sys::effects::take_focus(window)
}

/// 摆放窗口：外框左上角的屏幕物理坐标 + 内容区的物理尺寸。
pub fn place_window(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> AppResult<()> {
    sys::effects::place_window(window, x, y, width, height)
}

/// 带标题栏的"正经窗口"（识字、编辑、AI）用什么外框，在建窗时套上。
pub fn frame_window<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    sys::effects::frame_window(builder)
}

/// 主窗口这类窗口的系统材质；`glass` 为 false 时不用材质。
pub fn window_effects(glass: bool) -> Option<WindowEffectsConfig> {
    sys::effects::window_effects(glass)
}

/// 一次同时改窗口位置和大小（屏幕物理像素，和 `MonitorInfo` 同一套坐标）。
pub fn set_bounds(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
) -> AppResult<()> {
    sys::effects::set_bounds(window, x, y, width, height)
}

/// 同上，单位是逻辑像素（和前端 `window.screenX` 同一套坐标）。
pub fn set_bounds_logical(
    window: &WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> AppResult<()> {
    sys::effects::set_bounds_logical(window, x, y, width, height)
}

/// 把窗口裁成圆角矩形（物理像素半径，0 = 不裁）。
pub fn set_round_region(window: &WebviewWindow, radius: u32) {
    sys::effects::set_round_region(window, radius);
}

/// 毛玻璃背板铺满时四周留出的边（物理像素），页面在这圈里画阴影。只有 Windows 有；只能在 UI 线程调用
pub fn set_backdrop_pad(window: &WebviewWindow, pad: u32) {
    #[cfg(windows)]
    sys::effects::set_backdrop_pad(window, pad);
    #[cfg(not(windows))]
    let _ = (window, pad);
}

/// 毛玻璃背板：`Some(物理像素半径)` 挂上 / 更新，`None` 去掉（见 windows/effects.rs）。只能在 UI 线程调用。
/// 系统有没有液态玻璃（macOS 26 起；其他平台 false）
pub fn liquid_glass_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::effects::liquid_glass_available()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn set_backdrop(window: &WebviewWindow, radius: Option<u32>) -> bool {
    sys::effects::set_backdrop(window, radius)
}

/// 背板只铺窗口里的一块（物理像素），`ms` > 0 时动画过去；`None` = 铺满窗口。只能在 UI 线程调用。
pub fn set_backdrop_rect(window: &WebviewWindow, rect: Option<(f32, f32, f32, f32)>, ms: u32) {
    sys::effects::set_backdrop_rect(window, rect, ms);
}

/// 背板整体淡入（略放大）/ 淡出（略缩小，停在透明），`ms` = 0 直接到位。只能在 UI 线程调用。
pub fn fade_backdrop(window: &WebviewWindow, visible: bool, ms: u32) {
    sys::effects::fade_backdrop(window, visible, ms);
}

/// 窗口大小变了，背板的圆角裁剪跟上。
pub fn resize_backdrop(window: &WebviewWindow) -> bool {
    sys::effects::resize_backdrop(window)
}

/// 窗口只保留一个矩形（物理像素）：外面不显示、点击穿透。`None` = 整个窗口。
pub fn set_rect_region(window: &WebviewWindow, rect: Option<(i32, i32, i32, i32)>) {
    sys::effects::set_rect_region(window, rect);
}

/// 系统圆角（Win11）。
pub fn set_rounded(window: &WebviewWindow, rounded: bool) {
    sys::effects::set_rounded(window, rounded);
}

pub fn show_without_activate(window: &WebviewWindow) -> AppResult<()> {
    sys::effects::show_without_activate(window)
}

/// 把当前鼠标指针画进截图（`origin` = 图左上角的虚拟桌面物理坐标）。瞬间截屏用。
pub fn draw_cursor(image: &mut image::RgbaImage, origin: (i32, i32)) {
    sys::cursor::draw_cursor(image, origin);
}

/// 原生隐藏（配合 `show_without_activate` 用）。
pub fn hide_window(window: &WebviewWindow) {
    sys::effects::hide_window(window);
}

// ───────────────────────── 冻结底图层 ─────────────────────────
//
// 截图时冻结的屏幕画面不进 WebView：4K 传输解码要 170ms 且 Chromium 色彩管理会改
// 像素值。每块屏一个原生分层窗口，画面在隐藏状态就交给 DWM，和透明遮罩原子上屏。
// **以下函数只能在 UI 线程调用**（窗口归创建线程所有）。

pub mod backdrop {
    use super::*;

    pub fn ensure(monitor: MonitorId) -> AppResult<()> {
        sys::backdrop::ensure(monitor)
    }

    /// 底图和会话共用同一份像素（`Arc`），不拷贝。
    pub fn load(
        monitor: MonitorId,
        image: &std::sync::Arc<RgbaImage>,
        at: PhysicalRect,
    ) -> AppResult<()> {
        sys::backdrop::load(monitor, image, at)
    }

    /// 底图摆到遮罩正下方，两者同一批次显示，杜绝先亮一帧未压暗的画面。
    pub fn show_below(monitor: MonitorId, overlay: u64) -> AppResult<()> {
        sys::backdrop::show_below(monitor, overlay)
    }

    pub fn hide_all() {
        sys::backdrop::hide_all()
    }

    pub fn release_all() {
        sys::backdrop::release_all()
    }

    pub fn retain(keep: &[MonitorId]) {
        sys::backdrop::retain(keep)
    }
}

// ───────────────────────── 剪贴板 ─────────────────────────

/// 启动剪贴板监听线程，每次变化推送一份快照。
pub fn start_clipboard_listener(tx: Sender<ClipboardSnapshot>) -> AppResult<()> {
    sys::clipboard::start_listener(tx)
}

pub fn clipboard_write(payload: &ClipboardPayload) -> AppResult<()> {
    sys::clipboard::write(payload)?;
    if matches!(payload, ClipboardPayload::Image { .. }) {
        OWN_IMAGE.store(u64::from(sys::clipboard::sequence_number()), std::sync::atomic::Ordering::SeqCst);
    }
    Ok(())
}

/// 我们自己最近一次往剪贴板里写图片之后的序列号（`u64::MAX` = 还没写过）
static OWN_IMAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

/// 这一号剪贴板内容是不是我们自己写的图片（截图、长截图、贴图……）
pub fn is_own_image(sequence: u32) -> bool {
    OWN_IMAGE.load(std::sync::atomic::Ordering::SeqCst) == u64::from(sequence)
}

pub fn clipboard_read_text() -> Option<String> {
    sys::clipboard::read_text()
}

/// 整份备份当前剪贴板（划词翻译模拟复制前用，事后原样恢复）。
pub fn clipboard_backup() -> Option<ClipboardBackup> {
    sys::clipboard::backup().map(ClipboardBackup)
}

pub fn clipboard_restore(backup: ClipboardBackup) {
    sys::clipboard::restore(backup.0)
}

pub fn clipboard_sequence() -> u32 {
    sys::clipboard::sequence_number()
}

#[derive(Clone)]
pub struct ClipboardBackup(sys::clipboard::Backup);

// ───────────────────────── 输入模拟 / 钩子 ─────────────────────────

/// 先释放所有修饰键（用户可能还按着 Alt+V 的 Alt），再发 Ctrl+V。
/// 在鼠标现在的位置点一下左键
pub fn click_here() -> AppResult<()> {
    sys::input::click_here()
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn debug_wheel(at: (f64, f64), count: u32, delta: i32, units: u32, every_ms: u64) -> AppResult<()> {
    sys::input::debug_wheel(at, count, delta, units, every_ms)
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn debug_key(key: u16, flags: u64) -> AppResult<()> {
    sys::input::debug_key(key, flags)
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn debug_click(at: (f64, f64), flags: u64) -> AppResult<()> {
    sys::input::debug_click(at, flags)
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn debug_drag(points: &[(f64, f64)]) -> AppResult<()> {
    sys::input::debug_drag(points)
}

/// 在屏幕物理坐标 `(x, y)` 点一下左键（指针会跳到那儿）
pub fn click_at(x: i32, y: i32) -> AppResult<()> {
    sys::input::click_at(x, y)
}

pub fn send_paste() -> AppResult<()> {
    sys::input::send_paste()
}

pub fn send_copy() -> AppResult<()> {
    sys::input::send_copy()
}

/// 安装全局鼠标/键盘钩子（长截图用）。Enter/Esc/Backspace 会被吞掉，空格只在自动滚动时吞
/// （`set_longshot_space_capture`），其余放行。
/// 返回的守卫 drop 时卸载钩子。
pub fn install_input_hook(tx: Sender<HookEvent>) -> AppResult<InputHookGuard> {
    sys::hook::install(tx).map(InputHookGuard)
}

pub struct InputHookGuard(#[allow(dead_code)] sys::hook::Guard);

/// 安装常驻的划词监听钩子（只看鼠标，只吞悬浮按钮上的点击）。守卫 drop 时卸载。
/// 录屏时监听键盘和滚轮（按键显示、滚动箭头）。返回的守卫丢掉就停
pub fn start_record_input(tx: Sender<RecordInput>) -> AppResult<RecordInputGuard> {
    sys::record_input::install(tx).map(RecordInputGuard)
}

pub struct RecordInputGuard(#[allow(dead_code)] sys::record_input::Guard);

/// 现在按着哪几个鼠标键：第 0 位左键、第 1 位右键、第 2 位中键
pub fn mouse_buttons() -> u8 {
    sys::record_input::mouse_buttons()
}

pub fn start_selection_watch(tx: Sender<SelectionEvent>) -> AppResult<SelectionWatchGuard> {
    sys::selection_hook::install(tx).map(SelectionWatchGuard)
}

/// 调试版：现在问前台程序"选中了什么"会得到什么（`--demo=selection`，看划词判断用）
#[cfg(debug_assertions)]
pub fn probe_selection() -> String {
    sys::selection_hook::probe()
}

pub struct SelectionWatchGuard(#[allow(dead_code)] sys::selection_hook::Guard);

/// 告诉划词钩子悬浮按钮的位置（屏幕物理坐标）；None = 按钮已隐藏。
pub fn set_selection_button_rect(rect: Option<PhysicalRect>) {
    sys::selection_hook::set_button_rect(rect);
}

// ───────────────────────── 密钥 ─────────────────────────

pub fn protect(plain: &[u8]) -> AppResult<Vec<u8>> {
    sys::secret::protect(plain)
}

pub fn unprotect(cipher: &[u8]) -> AppResult<Vec<u8>> {
    sys::secret::unprotect(cipher)
}

// ───────────────────────── 系统信息 ─────────────────────────

pub fn system_visuals() -> SystemVisuals {
    sys::system_info::visuals()
}

/// 可执行文件图标（32×32 RGBA）。
pub fn extract_app_icon(exe: &Path) -> Option<RgbaImage> {
    sys::app_icon::extract(exe)
}

/// 本机是哪种设备：`mac` / `macbook` / `pc` / `laptop`（有电池的算笔记本）。剪贴板记录的设备图标用。
pub fn device_kind() -> &'static str {
    static KIND: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    KIND.get_or_init(sys::system_info::device_kind)
}

/// 默认的"图片"文件夹。
pub fn pictures_dir() -> Option<std::path::PathBuf> {
    sys::system_info::pictures_dir()
}

/// 删掉当前用户"开机自启"里叫 `name` 的那一项（品牌改名后清旧名字用）。删掉了返回 true。
pub fn remove_autostart_entry(name: &str) -> bool {
    sys::system_info::remove_autostart_entry(name)
}

/// 启动子进程时不弹控制台窗口（Windows 的 CREATE_NO_WINDOW）。
pub fn hidden_command(program: &Path) -> std::process::Command {
    sys::process::hidden_command(program)
}

/// 让子进程随本进程退出（包括崩溃、被强制结束）而结束，不留孤儿进程。
pub fn tie_to_current_process(child: &std::process::Child) {
    sys::process::tie_to_current_process(child);
}

/// 子进程连同它起的子进程，丢掉时一起结束（macOS 上用进程组做，见 `ai::antigravity::Process`）
#[cfg(windows)]
pub use sys::process::ProcessTree;

// ───────────────────────── 系统 OCR ─────────────────────────

pub fn system_ocr_available() -> bool {
    sys::ocr::available()
}

/// 系统 OCR 引擎的名字（识字结果里显示）。
pub fn system_ocr_name() -> &'static str {
    sys::SYSTEM_OCR_NAME
}

pub fn system_ocr(image: &RgbaImage) -> AppResult<Vec<SysOcrLine>> {
    sys::ocr::recognize(image)
}

/// 打开的 PDF（批量识字用；macOS 是 CoreGraphics，Windows 是 Windows.Data.Pdf）。只在一个线程里用
pub use sys::pdf::PdfDocument;

/// 打开 PDF。设了打开密码、文件坏了都报错
pub fn open_pdf(path: &Path) -> AppResult<PdfDocument> {
    PdfDocument::open(path)
}

pub fn pdf_page_count(doc: &PdfDocument) -> usize {
    doc.page_count()
}

/// 第 `index` 页（从 0 起）显示出来的大小，单位是点（1/72 英寸），页面自带的旋转已经算进去了
pub fn pdf_page_size(doc: &PdfDocument, index: usize) -> AppResult<(f64, f64)> {
    doc.page_size(index)
}

/// 把第 `index` 页（从 0 起）画成 `width`×`height` 的位图（白底）
pub fn render_pdf_page(doc: &PdfDocument, index: usize, width: u32, height: u32) -> AppResult<RgbaImage> {
    doc.render_page(index, width, height)
}

/// 识别图里的二维码 / 条码。macOS 用系统的 Vision（二维码和各种条码都认），Windows 只认二维码。
pub fn scan_codes(image: &RgbaImage) -> AppResult<Vec<ScannedCode>> {
    sys::scan_codes(image)
}

/// 剪贴板卡片的系统原生拖拽（只有 macOS；Windows 还是自己画的影子窗口）
#[cfg(target_os = "macos")]
pub use sys::drag as native_drag;
