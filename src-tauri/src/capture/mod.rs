//! 截图流程编排（规格 02）。
//!
//! 整条链路由 Rust 驱动，不经主窗口中转：
//!
//! 1. 热键回调 → 工作线程 `start`：记前台窗口 → 抓全部显示器 → 枚举窗口 → 建会话
//! 2. UI 线程：摆好预建的遮罩窗口，把冻结画面装进隐藏的原生底图层，给每个遮罩发
//!    `capture-session-start`
//! 3. 遮罩前端拉会话信息、画好压暗层，调 `capture_overlay_ready` → Rust 把底图和遮罩
//!    原子上屏（实测 4K 单屏热键到可见 ~70ms）
//! 4. 原始像素随后经 `shot:` 协议异步进 WebView（放大镜/取色/马赛克用），不在关键路径
//! 5. 用户完成 → `capture_finish`：裁剪 + 叠标注 → 复制/保存/贴图/识字/翻译/长截图

pub mod overlay;
pub mod record_prep;
pub mod region_translate;
pub mod regions;
pub mod session_watch;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::error::{AppError, AppResult};
use crate::platform::{
    self, ClipboardPayload, MonitorId, MonitorInfo, PhysicalRect, WindowHandle, WindowInfo,
};
use crate::settings::{CaptureSettings, CollageSettings};
use crate::state::state;
use crate::totp::guard::{self, SessionMarks};
use crate::{ai, events, imaging, library, longshot, ocr, pin, wm};

/// 每个窗口最多记这么多子控件（有的程序几千个，再多对框选没帮助，只拖慢）
const MAX_CHILDREN_PER_WINDOW: usize = 400;

/// 抓屏 + 枚举窗口最多等多久。正常几十毫秒，睡眠唤醒后头一次可能要一两秒；系统的抓屏服务卡住时
/// 会一直不返回 —— 不设上限的话"截图中"一直占着，之后每次热键都被当成重复按下忽略掉，截图彻底失灵
const GRAB_TIMEOUT: Duration = Duration::from_secs(8);

/// "截图中"占着、却没有会话（也不在抓屏）超过这么久，就是上一次没收干净（抓屏线程异常退出之类）
const STUCK_BUSY_AFTER: Duration = Duration::from_secs(15);

/// 录制 / 长截图的线程超过这么久没动（每一拍、每一圈都会报心跳），就是抓屏卡住不返回了：
/// 强制收掉，不然"截图中"一直占着、之后的热键全被挡掉。比摄像头、录音设备的就绪等待（最多 8 秒）
/// 和编码收尾排队都长得多。平时 `session_watch` 每秒查一次，热键入口也查（`recover_if_stuck`）
const WORKER_STALLED_AFTER: Duration = Duration::from_secs(20);

/// 会话还在、遮罩却一块都不在屏幕上超过这么久，就是上一次没收干净（遮罩页面被系统回收、前端异常之类）
const ORPHAN_SESSION_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CaptureIntent {
    Normal,
    Ocr,
    Longshot,
    Translate,
}

pub struct MonitorShot {
    pub info: MonitorInfo,
    pub image: Arc<RgbaImage>,
}

pub struct Session {
    pub id: u64,
    pub intent: CaptureIntent,
    pub monitors: Vec<MonitorShot>,
    pub windows: Vec<WindowInfo>,
    pub previous: Option<WindowHandle>,
    previous_child: Option<WindowHandle>,
    pub source_app: Option<String>,
    pub cursor: Option<(i32, i32)>,
    pub started: Instant,
    shown: Mutex<HashSet<u64>>,
    /// 截图 / 录制中途用户自己打开了别的窗口（比如录制栏的"打开文件夹"）：结束时别把焦点还给
    /// 截图前的窗口，不然刚打开的访达窗口被压到后面，看着像被关掉了
    focus_moved: AtomicBool,
    /// 屏幕上的两步验证二维码在哪：框到它们的图不能进截图库、剪贴板历史（见 totp/guard.rs）
    pub secrets: SessionMarks,
}

impl Session {
    /// 结束时要不要把焦点还给截图前的窗口
    fn restores_focus(&self) -> bool {
        !self.focus_moved.load(Ordering::SeqCst)
    }

    /// 截图前的前台窗口，留给编辑窗口：在那里点「完成」以后还回去（见 `editor::done`）。
    /// 中途用户自己打开了别的窗口就不还
    pub fn focus_back(&self) -> Option<WindowHandle> {
        self.previous.filter(|_| self.restores_focus())
    }

    pub fn monitor(&self, id: MonitorId) -> Option<&MonitorShot> {
        self.monitors.iter().find(|m| m.info.id == id)
    }

    /// 键盘焦点给鼠标所在的屏；取不到鼠标就给主屏。
    fn focus_monitor(&self) -> Option<MonitorId> {
        self.cursor
            .and_then(|(x, y)| {
                self.monitors
                    .iter()
                    .find(|m| m.info.bounds.contains_point(x, y))
            })
            .or_else(|| self.monitors.iter().find(|m| m.info.is_primary))
            .or_else(|| self.monitors.first())
            .map(|m| m.info.id)
    }
}

#[derive(Default)]
pub struct CaptureState {
    current: Mutex<Option<Arc<Session>>>,
    /// 录制中又开的一次截图（录 DATO 自己的操作）：录制那个会话先放在这里，截图结束再放回 `current`。
    /// 要和 `current` 一起拿时一律先拿这把（`start`、`end_session`、`session_ids`），反过来会互相等死
    outer: Mutex<Option<Arc<Session>>>,
    /// 录制中正在开一次截图：从按下热键到会话换好。抓屏要几十到几百毫秒，这期间 `outer` 还是空的，
    /// 再按一下热键也会以为没开过（见 `trigger`）
    nesting: AtomicBool,
    /// 正在处理"完成"（裁剪、叠标注、建贴图）：选区的画面还在用，按热键查页面在不在时别把会话收掉
    finishing: AtomicU32,
    /// 截图/长截图进行中。热键再按一次直接忽略（规格 02 §3.9.1）
    busy: AtomicBool,
    /// `busy` 从什么时候开始占着（自愈判断用）
    busy_since: Mutex<Option<Instant>>,
    next_id: AtomicU64,
    /// 从主窗口按钮开始的截图：主窗口被收起来了（见 `stash_main`），截图结束（含录完 GIF / 长截图、
    /// 取消、失败）要放回来
    main_stashed: AtomicBool,
}

impl CaptureState {
    pub fn current(&self) -> Option<Arc<Session>> {
        self.current.lock().clone()
    }

    /// 截图 / 长截图进行中
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub(crate) fn release_busy(&self) {
        *self.busy_since.lock() = None;
        self.busy.store(false, Ordering::SeqCst);
    }

    /// 占上"截图中"；已经占着就返回 false
    fn acquire_busy(&self) -> bool {
        if self.busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        *self.busy_since.lock() = Some(Instant::now());
        true
    }

    /// 现在这次截图是录制中开的
    pub fn is_nested(&self) -> bool {
        self.outer.lock().is_some()
    }

    /// 正在处理"完成"
    pub fn is_finishing(&self) -> bool {
        self.finishing.load(Ordering::SeqCst) > 0
    }

    /// 还没收掉的会话：现在这次，和它底下压着的录制那次（录制中开了截图时）
    fn session_ids(&self) -> Vec<u64> {
        let outer = self.outer.lock();
        let current = self.current.lock();
        current
            .iter()
            .chain(outer.iter())
            .map(|s| s.id)
            .collect()
    }

    /// 用户在截图 / 录制中途打开了别的窗口：这次（连同录制中开的截图外面那次录制）结束时不抢焦点
    pub fn focus_moved_elsewhere(&self) {
        // 一把一把地拿，用不着同时握着两把锁
        let current = self.current.lock().clone();
        let outer = self.outer.lock().clone();
        for s in [current, outer].into_iter().flatten() {
            s.focus_moved.store(true, Ordering::SeqCst);
        }
    }

    fn take_main_stashed(&self) -> bool {
        self.main_stashed.swap(false, Ordering::SeqCst)
    }
}

/// 从主窗口的按钮开始截图：主窗口不能被拍进冻结的画面里。截图结束时 `restore_main` 放回来。
///
/// Windows 上不藏它，只是排除出抓屏：窗口原地不动，截完撤掉排除就行。藏起来再显示的话，碰上
/// 识字 / AI 窗口第一次建出来，主窗口的 Mica 会被画成浅色（侧边栏一片发白，属性却都对），
/// 要等别的事情触发重绘才恢复。macOS 上还是藏起来（新系统的抓屏不一定认"排除"）。
pub fn stash_main(app: &AppHandle) {
    let st = state(app);
    let Some(main) = tauri::Manager::get_webview_window(app, wm::MAIN) else {
        return;
    };
    if st.capture.is_busy() || !main.is_visible().unwrap_or(false) {
        return;
    }
    if cfg!(windows) {
        platform::set_exclude_from_capture(&main, true);
        // 排除在 DWM 下一帧合成时才生效
        std::thread::sleep(Duration::from_millis(50));
    } else {
        let _ = main.hide();
        // 等系统的收起动画走完
        std::thread::sleep(Duration::from_millis(220));
    }
    st.capture.main_stashed.store(true, Ordering::SeqCst);
}

/// 把 `stash_main` 收起的主窗口放回来。只能在 UI 线程调用。
/// macOS 上是重新显示：`focus` 时让它拿焦点（取消、复制、保存这类回到原处的结束方式），
/// 否则焦点还给这时的前台窗口（刚弹出来的贴图之类）。
fn restore_main(app: &AppHandle, focus: bool) {
    if !state(app).capture.take_main_stashed() {
        return;
    }
    // 这期间用户把主窗口收进了程序坞：别给它还原出来
    if tauri::Manager::get_webview_window(app, wm::MAIN)
        .is_some_and(|w| w.is_minimized().unwrap_or(false))
    {
        return;
    }
    if cfg!(windows) {
        if let Some(main) = tauri::Manager::get_webview_window(app, wm::MAIN) {
            platform::set_exclude_from_capture(&main, false);
        }
        return;
    }
    let mut front = (!focus).then(platform::foreground_window).flatten();
    // 前台还是刚藏起来的遮罩（识字、翻译这些，新窗口稍后才弹出来）：不还，焦点给一个看不见的窗口键盘就没地方去了
    overlay::for_each(app, |w| {
        if front.is_some_and(|f| platform::native_handle(w).is_ok_and(|h| h == f.0)) {
            front = None;
        }
    });
    wm::show_main(app, None);
    if let Some(front) = front {
        let _ = platform::focus_window(front);
    }
}

/// 主窗口让开、每块屏抓一张、再把它放回来，不进截图流程、没有遮罩（两步验证页的「扫屏幕上的二维码」：
/// 二维码多半就在主窗口后面的浏览器里）。会等收起动画走完，不能在主线程上调。
/// 最多等 `GRAB_TIMEOUT`：系统的抓屏服务卡住时，主窗口不能跟着一直不回来
pub fn grab_without_main(app: &AppHandle) -> AppResult<Vec<(MonitorInfo, RgbaImage)>> {
    if state(app).capture.is_busy() {
        return Err(AppError::msg("正在截图，截完再试"));
    }
    let accurate = state(app).settings.read().capture.accurate_grab;
    stash_main(app);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("totp-grab".into())
        .spawn(move || {
            let _ = tx.send(platform::capture_all(accurate));
        });
    let shots = match spawned {
        Ok(_) => rx.recv_timeout(GRAB_TIMEOUT).unwrap_or_else(|_| {
            tracing::error!("扫屏幕上的二维码：系统抓屏迟迟没有返回，放弃");
            Err(AppError::Capture(
                "系统抓屏没有响应，请稍后再试；一直这样的话重启一下 DATO OCR".into(),
            ))
        }),
        Err(err) => Err(err.into()),
    };
    let ui = app.clone();
    app.run_on_main_thread(move || restore_main(&ui, true))?;
    shots
}

pub fn image_id(session: u64, monitor: MonitorId) -> String {
    format!("cap-{session}-{}", monitor.0)
}

/// 热键 / 托盘入口。抓屏是重活，放工作线程。
pub fn trigger(app: &AppHandle, intent: CaptureIntent) {
    let st = state(app);
    recover_if_stuck(app);
    // 录制准备中按截图热键：收掉录制框。不经页面 —— 遮罩这时是穿透的，页面卡住、出错时这是用户最先会
    // 去按的键，得一定管用
    // 正在录的一律按录制处理（下面）：准备状态没清干净时走到这里会把录制整段丢掉
    if record_prep::is_active() && !crate::gif_record::is_active() {
        tracing::info!("录制准备中按了截图热键，收掉录制框");
        // 用户正在别的程序里（打开文件夹看录好的）：别把焦点抢回截图前的窗口
        record_prep::close(app, overlay::is_foreground(app));
        return;
    }
    if st.capture.busy.load(Ordering::SeqCst) {
        // 录制中按截图热键：照常开一次截图，录制不停 —— 用 DATO 截图的过程也录进去。
        // 录制的控制条先让位，截完再回来（见 `end_session`）
        if crate::gif_record::is_active() {
            // 上一下热键的截图还没开好：这一下不理。也不能落到下面转给页面 —— 页面还是录制的界面
            if st.capture.nesting.load(Ordering::SeqCst) {
                tracing::debug!("录制中的截图正在开，忽略这次热键");
                return;
            }
            if !st.capture.is_nested() {
                if st.capture.nesting.swap(true, Ordering::SeqCst) {
                    return;
                }
                let app = app.clone();
                std::thread::spawn(move || {
                    let _opening = NestingGuard(&app);
                    if let Err(err) = start(&app, intent, false, true) {
                        tracing::error!("录制中截图没开起来：{err}");
                        wm::toast(&app, "error", format!("截图失败：{err}"));
                    }
                });
                return;
            }
        }
        if st.capture.current().is_some() {
            let _ = app.emit(events::CAPTURE_HOTKEY, intent);
            // 页面卡死的话这一下没人理，整块屏还一直被它盖着：顺便看看它在不在
            // （长截图不靠页面收，见 `web_watch` 平时那一轮）
            if !st.longshot.is_active() {
                crate::web_watch::check_overlays(app);
            }
        }
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = start(&app, intent, false, false) {
            report_start_failure(&app, &err);
        }
    });
}

/// 录制中的截图开好了、没开成、放弃了都算完：放开 `nesting`
struct NestingGuard<'a>(&'a AppHandle);

impl Drop for NestingGuard<'_> {
    fn drop(&mut self) {
        state(self.0).capture.nesting.store(false, Ordering::SeqCst);
    }
}

/// 录制中开的截图抓完屏、真要换会话了，还能不能换。抓屏的这一会儿什么都可能变：另一次截图先换上了
/// （再换就把录制的会话挤没了，停下后录制框永远收不掉）、录制停了、录制的会话已经不在了
fn can_nest(outer_taken: bool, current: Option<u64>, recording: Option<u64>) -> bool {
    !outer_taken && recording.is_some() && current == recording
}

/// 截图遮罩真的盖着屏幕、收着键盘。录制、录制准备、长截图的遮罩是鼠标穿透的，不算；录制中开的截图算。
/// 遮罩在不在屏幕上要现看：会话没收干净的话（见 `recover_if_stuck`）不能一直当它盖着
pub fn covers_screen(app: &AppHandle) -> bool {
    let st = state(app);
    let through = record_prep::is_active() || crate::gif_record::is_active();
    if st.capture.current().is_none()
        || st.longshot.is_active()
        || (through && !st.capture.is_nested())
    {
        return false;
    }
    let mut visible = false;
    overlay::for_each(app, |w| visible = visible || w.is_visible().unwrap_or(false));
    visible
}

/// 我们自己的窗口 `label` 拿到了键盘（`lib.rs` 的窗口事件，主线程上）：截图遮罩正盖着它的话，键盘还给遮罩。
///
/// 截图时才冒出来的窗口（上一张图的识字窗口刚建好、刚录完的剪辑窗口）在遮罩底下，用户看不见，键盘却归了它，
/// 按 Esc 退不出截图；macOS 上把那个窗口收掉，系统也不会把键盘还给遮罩（2026-12 用两个面板试过）。
/// macOS 的遮罩盖住所有窗口；Windows 上面板浮在遮罩上面，看得见、用得了，只管被盖住的那几个。
/// 贴图不算：从截图里点「贴图」时遮罩要等它画好才收，键盘本来就该归它
pub fn keep_keyboard(app: &AppHandle, label: &str) {
    let framed = wm::is_framed(label);
    let covered = framed || cfg!(target_os = "macos");
    if !covered
        || label.starts_with(overlay::LABEL_PREFIX)
        || label.starts_with(pin::LABEL_PREFIX)
        || !covers_screen(app)
    {
        return;
    }
    let Some(session) = state(app).capture.current() else {
        return;
    };
    let under_cursor = platform::cursor_position()
        .and_then(|(x, y)| session.monitors.iter().find(|m| m.info.bounds.contains_point(x, y)))
        .map(|m| m.info.id);
    // 还没上屏的那块不能给：要键盘会顺带把它提前亮出来
    let shown = session.shown.lock().clone();
    let up = |id: &MonitorId| shown.contains(&id.0);
    let Some(monitor) = under_cursor
        .filter(up)
        .or_else(|| session.focus_monitor().filter(up))
    else {
        return;
    };
    // 截完别把焦点还给截图前的程序：刚开出来的这个窗口会被压到后面，用户以为没开出来
    if framed {
        state(app).capture.focus_moved_elsewhere();
    }
    tracing::info!(session = session.id, label, "截图时别的窗口拿走了键盘，还给遮罩");
    overlay::refocus(app, monitor);
}

/// 截图没能开始。缺系统权限时光弹个提示不够：提示又小又短，而从主窗口点的截图，主窗口这时
/// 已经藏起来了，用户看到的就是"点了没反应"。把主窗口叫回来，停在设置页的系统权限那一组上。
fn report_start_failure(app: &AppHandle, err: &AppError) {
    tracing::error!("启动截图失败：{err}");
    let ui_app = app.clone();
    let _ = app.run_on_main_thread(move || restore_main(&ui_app, true));
    if platform::permissions().screen_capture == Some(false) {
        wm::show_main(app, Some("settings:permissions"));
        wm::toast(
            app,
            "error",
            "还没有「屏幕录制」权限，请按设置页里的说明授权",
        );
    } else {
        wm::toast(app, "error", format!("截图失败：{err}"));
    }
}

/// 瞬间截屏：按下热键就抓整个桌面（带鼠标指针），让一碰就消失的弹窗、悬停提示来不及反应。
/// 抓完按设置：照常框选 / 直接复制整屏 / 直接保存整屏。
pub fn trigger_instant(app: &AppHandle) {
    recover_if_stuck(app);
    if state(app).capture.busy.load(Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = start(&app, CaptureIntent::Normal, true, false) {
            report_start_failure(&app, &err);
        }
    });
}

/// `nested`：录制中开的截图（录制占着截图的"忙"，不再抢；录制的会话先收到 `outer`）
fn start(app: &AppHandle, intent: CaptureIntent, instant: bool, nested: bool) -> AppResult<()> {
    let st = state(app);
    if !nested && !st.capture.acquire_busy() {
        tracing::debug!("已在截图中，忽略这次热键");
        return Ok(());
    }
    let started = Instant::now();
    // 提示条、划词按钮平时能被抓屏看到（给远程控制的对面看），抓屏之前先排除
    wm::conceal_all_floating(app);
    let previous = platform::foreground_window();
    let previous_child = previous.and_then(platform::focused_child);
    let cursor = platform::cursor_position();
    let settings = st.settings.read().capture.clone();

    // 开着毛玻璃的面板先换成页面画的实心底（Windows 抓屏里系统背板的圆角裁剪不起作用），抓完换回来
    let glass = wm::GlassSnapshot::begin(app);
    // 窗口和子控件跟抓屏并行枚举，而且必须赶在遮罩出现之前：Chromium 系浏览器发现自己
    // 被完全遮住会把网页内容区那个子窗口藏起来，遮罩一盖上就枚举不到了
    let grabbed = grab_with_timeout(&settings);
    drop(glass);
    let (shots, windows, grab_ms, enum_ms) = match grabbed {
        Some(grabbed) => grabbed,
        None => {
            tracing::error!(
                timeout_ms = GRAB_TIMEOUT.as_millis() as u64,
                "系统抓屏迟迟没有返回，放弃这次截图"
            );
            (
                Err(AppError::Capture(
                    "系统抓屏没有响应，请稍后再试；一直这样的话重启一下 DATO OCR".into(),
                )),
                Vec::new(),
                GRAB_TIMEOUT.as_millis() as u64,
                0,
            )
        }
    };
    let mut shots = match shots {
        Ok(shots) => shots,
        Err(err) => {
            if !nested {
                st.capture.release_busy();
            }
            return Err(err);
        }
    };
    if instant && settings.instant_cursor {
        for (info, image) in &mut shots {
            platform::draw_cursor(image, (info.bounds.x, info.bounds.y));
        }
    }
    if instant && settings.instant_action != "select" {
        // 不进遮罩：鼠标所在那块屏的整屏图直接复制 / 保存
        st.capture.release_busy();
        let (cx, cy) = cursor.unwrap_or((0, 0));
        let pick = shots
            .iter()
            .position(|(info, _)| info.bounds.contains_point(cx, cy))
            .unwrap_or(0);
        if pick >= shots.len() {
            return Err(AppError::msg("没有抓到屏幕"));
        }
        let (info, image) = shots.swap_remove(pick);
        let action = if settings.instant_action == "save" {
            FinishAction::Save
        } else {
            FinishAction::Copy
        };
        let source_app = previous.and_then(platform::app_info_of).map(|a| a.name);
        tracing::info!(action = %settings.instant_action, "瞬间截屏（整屏）");
        return perform(
            app,
            action,
            Arc::new(image),
            info.scale_factor,
            Some(info.scale_factor),
            source_app,
            false,
            None,
            None,
        )
        .map(drop);
    }
    let capture_ms = started.elapsed().as_millis() as u64;
    if capture_ms > 100 * shots.len() as u64 {
        // 正常热态单屏 ~50ms。显著变慢通常是 GPU 状态丢了（驱动重置之类），留个痕迹
        // 抓屏和枚举窗口是并行的，分开记，看是哪个慢
        tracing::warn!(capture_ms, grab_ms, enum_ms, windows = windows.len(), "抓屏明显变慢");
    }

    let source_app = previous.and_then(platform::app_info_of).map(|a| a.name);

    let id = st.capture.next_id.fetch_add(1, Ordering::SeqCst) + 1;
    let monitors: Vec<MonitorShot> = shots
        .into_iter()
        .map(|(info, image)| {
            let image = Arc::new(image);
            st.images.put(image_id(id, info.id), image.clone());
            MonitorShot { info, image }
        })
        .collect();
    let session = Arc::new(Session {
        id,
        intent,
        monitors,
        windows,
        previous,
        previous_child,
        source_app,
        cursor,
        started,
        shown: Mutex::new(HashSet::new()),
        focus_moved: AtomicBool::new(false),
        secrets: SessionMarks::default(),
    });
    {
        let mut outer = st.capture.outer.lock();
        let mut current = st.capture.current.lock();
        if nested {
            let now = current.as_ref().map(|s| s.id);
            if !can_nest(outer.is_some(), now, crate::gif_record::running_session()) {
                tracing::info!(session = id, ?now, "抓屏期间录制停了或者已经开了一次截图，放弃这一次");
                drop(current);
                drop(outer);
                // 刚放进去的整屏图没人用了，一块屏就是几十 MB
                st.images.remove_prefix(&format!("cap-{id}-"));
                return Ok(());
            }
            *outer = current.take();
            crate::gif_record::suspend_ui();
        }
        *current = Some(session.clone());
    }
    tracing::info!(session = id, ?intent, capture_ms, nested, "截图会话开始");

    let ui_app = app.clone();
    let ui_session = session.clone();
    app.run_on_main_thread(move || {
        // 截图要收鼠标，每次开始都把穿透关掉。录制时遮罩本来是穿透的；平时也可能残留：按热键收录制框是
        // 当场做的，录制准备的后台线程刚发出去的"改成穿透"还排在事件循环里，会在藏起来之后才执行
        overlay::for_each(&ui_app, |w| {
            let _ = w.set_ignore_cursor_events(false);
        });
        let infos: Vec<MonitorInfo> = ui_session.monitors.iter().map(|m| m.info.clone()).collect();
        if let Err(err) = overlay::arrange(&ui_app, &infos) {
            tracing::error!("摆放遮罩失败：{err}");
            end_session(&ui_app, ui_session.id, true);
            return;
        }
        for m in &ui_session.monitors {
            if let Err(err) = platform::backdrop::load(m.info.id, &m.image, m.info.bounds) {
                tracing::error!(monitor = %m.info.id, "装载底图失败：{err}");
            }
            let label = overlay::label_for(m.info.id);
            let _ = ui_app.emit_to(
                label.as_str(),
                events::CAPTURE_SESSION_START,
                SessionStart {
                    session_id: ui_session.id,
                },
            );
        }
    })?;

    // 看门狗：遮罩迟迟不报到（页面没加载、网页进程没了、前端异常）就收回会话，
    // 否则之后每次热键都会被"已在截图中"挡掉，用户看到的是截图彻底失灵。
    // 只看"有没有一块报到"不够：多屏时别的屏好了、鼠标所在那块没好，用户眼前什么都没有，
    // 会话却一直挂着（远程桌面只看得到主屏时尤其如此）。所以鼠标所在那块没好就收回；
    // 没报到的遮罩页面重新加载，免得下次还是它
    let wd_app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(3000));
        let st = state(&wd_app);
        let Some(session) = st.capture.current().filter(|s| s.id == id) else {
            return;
        };
        let missing: Vec<MonitorId> = {
            let shown = session.shown.lock();
            session
                .monitors
                .iter()
                .map(|m| m.info.id)
                .filter(|m| !shown.contains(&m.0))
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let focus_missing = session.focus_monitor().is_none_or(|m| missing.contains(&m));
        let all_missing = missing.len() == session.monitors.len();
        drop(session);
        tracing::error!(
            session = id,
            missing = ?missing.iter().map(|m| m.0).collect::<Vec<_>>(),
            focus_missing,
            "遮罩 3 秒内未就绪"
        );
        if focus_missing || all_missing {
            tracing::error!(session = id, "鼠标所在屏的遮罩没出来，取消本次截图");
            end_session(&wd_app, id, true);
            wm::toast(&wd_app, "error", "截图界面没准备好，已重新加载，请再截一次");
        }
        for monitor in missing {
            // 录制中开的截图没出来，这块屏又正录着：页面一重新加载，录制的工具条也跟着没了
            if crate::gif_record::monitor_id() == Some(monitor) {
                page_lost(&wd_app);
            }
            if let Some(window) = wd_app.get_webview_window(&overlay::label_for(monitor)) {
                crate::web_watch::restart(&window);
            }
        }
    });
    Ok(())
}

type Grabbed = (
    AppResult<Vec<(MonitorInfo, RgbaImage)>>,
    Vec<WindowInfo>,
    u64,
    u64,
);

/// 抓全部显示器，同时枚举窗口和子控件（必须赶在遮罩出现之前，见 `start`）。放到单独的线程里做、
/// 最多等 `GRAB_TIMEOUT`：系统的抓屏服务卡住时这里会一直不返回，等不到就放弃（那个线程留着，
/// 哪天回来了结果直接丢掉），让上层收回"截图中"，下次热键还能再试。
fn grab_with_timeout(settings: &CaptureSettings) -> Option<Grabbed> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let settings = settings.clone();
    std::thread::Builder::new()
        .name("capture-grab".into())
        .spawn(move || {
            #[cfg(debug_assertions)]
            {
                let hang = TEST_GRAB_HANG_MS.swap(0, Ordering::SeqCst);
                if hang > 0 {
                    tracing::info!(hang, "测试：这次抓屏故意卡住");
                    std::thread::sleep(Duration::from_millis(hang));
                }
            }
            let grabbed = std::thread::scope(|scope| {
                let windows = scope.spawn(|| {
                    let t = Instant::now();
                    let w = enumerate_for_detection(&settings);
                    (w, t.elapsed().as_millis() as u64)
                });
                let t = Instant::now();
                let shots = platform::capture_all(settings.accurate_grab);
                let grab_ms = t.elapsed().as_millis() as u64;
                let (windows, enum_ms) = windows.join().unwrap_or_default();
                (shots, windows, grab_ms, enum_ms)
            });
            let _ = tx.send(grabbed);
        })
        .ok()?;
    rx.recv_timeout(GRAB_TIMEOUT).ok()
}

/// 调试版：下一次抓屏故意卡这么多毫秒（模拟系统抓屏服务不响应，见 `watchdog::run_demo`）
#[cfg(debug_assertions)]
pub static TEST_GRAB_HANG_MS: AtomicU64 = AtomicU64::new(0);

/// 调试版：造出"没收干净"的状态（见 `watchdog::run_demo`）。
/// `busy`：占着"截图中"却没有会话（像抓屏线程异常退出那样）；
/// `shown`：把当前会话标成遮罩已上屏（实际并没有），像遮罩显示过、后来没报结束就没了那样
#[cfg(debug_assertions)]
pub fn test_simulate(app: &AppHandle, what: &str) {
    let st = state(app);
    match what {
        "busy" => {
            let _ = st.capture.acquire_busy();
        }
        "shown" => {
            if let Some(session) = st.capture.current() {
                let mut shown = session.shown.lock();
                for m in &session.monitors {
                    shown.insert(m.info.id.0);
                }
            }
        }
        _ => {}
    }
}

/// 录制 / 长截图的线程卡在抓屏里（普通截图的抓屏有 `GRAB_TIMEOUT`，它们的循环里没有）：不等它了，
/// 收回会话。录制已经录到的部分会存下来，存好了由那边提示；长截图丢掉。收了返回 true
fn abandon_stalled_workers(app: &AppHandle) -> bool {
    if let Some(stalled) = crate::gif_record::take_if_stalled(app, WORKER_STALLED_AFTER) {
        record_changed(app);
        end_session(app, stalled.session_id, false);
        sweep_after_record(app, stalled.began);
        return true;
    }
    if state(app).longshot.stalled(WORKER_STALLED_AFTER) {
        tracing::error!("长截图的采集线程很久没动了（抓屏可能卡住），长截图丢掉、状态收回");
        longshot::abort(app);
        wm::toast(app, "error", "系统抓屏没有响应，已经收起长截图，请重新来一次");
        return true;
    }
    false
}

/// 上一次截图没收干净时把它收回来，免得之后每次热键都被"已在截图中"挡掉、截图彻底失灵。
/// 两种情况：
/// - "截图中"占着，却既没有会话、也过了抓屏能用的时间（抓屏线程异常退出之类）；
/// - 会话还在，遮罩却一块都不在屏幕上（遮罩页面被系统回收、前端出错没报结束之类）。
///
/// 长截图、录制、录制准备期间遮罩本来就可能不在前面，不动。热键 / 托盘入口调，在 UI 线程上。
fn recover_if_stuck(app: &AppHandle) {
    let st = state(app);
    // 收会话要排到 UI 线程上，这次热键多半还是被挡掉，下一次就好了
    if abandon_stalled_workers(app) {
        return;
    }
    if !st.capture.is_busy() || st.longshot.is_active() || crate::gif_record::is_active() {
        return;
    }
    let since = *st.capture.busy_since.lock();
    match st.capture.current() {
        None => {
            let stuck = since.is_some_and(|t| t.elapsed() >= STUCK_BUSY_AFTER);
            if stuck {
                tracing::warn!(
                    busy_ms = since.map_or(0, |t| t.elapsed().as_millis() as u64),
                    "上一次截图没收干净（没有会话却一直占着），收回"
                );
                st.capture.release_busy();
            }
        }
        Some(session) => {
            if st.capture.is_nested()
                || record_prep::is_active()
                || session.started.elapsed() < ORPHAN_SESSION_AFTER
            {
                return;
            }
            let mut visible = false;
            overlay::for_each(app, |w| {
                visible |= w.is_visible().unwrap_or(true);
            });
            if !visible {
                tracing::warn!(
                    session = session.id,
                    age_ms = session.started.elapsed().as_millis() as u64,
                    "上一次截图的会话还在，遮罩却都不在屏幕上，收回"
                );
                // 直接在这里收：`end_session` 把藏遮罩、放回"截图中"排到 UI 线程上，
                // 这次热键紧接着就要用，等不到那一轮
                if let Some(s) = st.capture.current.lock().take_if(|s| s.id == session.id) {
                    st.images.remove_prefix(&format!("cap-{}-", s.id));
                }
                record_prep::leave(app, false);
                overlay::hide_all(app);
                let _ = app.emit(events::CAPTURE_SESSION_END, ());
                restore_main(app, false);
                st.capture.release_busy();
            }
        }
    }
}

/// 自动框选用的窗口列表（按 Z 序）及各自的子控件。
fn enumerate_for_detection(settings: &CaptureSettings) -> Vec<WindowInfo> {
    if !settings.detect_windows {
        return Vec::new();
    }
    let mut windows = platform::enumerate_windows().unwrap_or_else(|err| {
        tracing::warn!("枚举窗口失败：{err}");
        Vec::new()
    });
    if settings.detect_child_windows {
        for w in &mut windows {
            let mut children = platform::enumerate_children(w.handle).unwrap_or_default();
            // 和窗口一样大（或更大）的子窗口没有区分意义，比如 Chromium 的 D3D 中间层
            children.retain(|c| c.area() < w.bounds.area());
            children.truncate(MAX_CHILDREN_PER_WINDOW);
            w.children = children;
        }
    }
    windows
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionStart {
    session_id: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: u64,
    pub intent: CaptureIntent,
    pub monitor: MonitorInfo,
    pub image_url_id: String,
    pub windows: Vec<WindowInfo>,
    /// 鼠标位置（本屏局部物理坐标）；不在本屏为 None
    pub cursor: Option<(i32, i32)>,
    pub has_focus: bool,
    /// 录制中开的截图：工具条上不放录制、长截图
    pub recording: bool,
    pub settings: CaptureSettings,
}

pub fn session_info(app: &AppHandle, monitor: MonitorId) -> AppResult<Option<SessionInfo>> {
    let st = state(app);
    let Some(session) = st.capture.current() else {
        return Ok(None);
    };
    let Some(shot) = session.monitor(monitor) else {
        return Ok(None);
    };
    let b = shot.info.bounds;
    let windows = session
        .windows
        .iter()
        .filter(|w| w.bounds.intersect(&b).is_some())
        .cloned()
        .collect();
    let settings = st.settings.read().capture.clone();
    Ok(Some(SessionInfo {
        session_id: session.id,
        intent: session.intent,
        monitor: shot.info.clone(),
        image_url_id: image_id(session.id, monitor),
        windows,
        cursor: session
            .cursor
            .filter(|(x, y)| b.contains_point(*x, *y))
            .map(|(x, y)| (x - b.x, y - b.y)),
        has_focus: session.focus_monitor() == Some(monitor),
        recording: st.capture.is_nested(),
        settings,
    }))
}

/// 遮罩已画好压暗层 → 和底图一起上屏。
pub fn overlay_ready(app: &AppHandle, session_id: u64, monitor: MonitorId) -> AppResult<()> {
    let st = state(app);
    let Some(session) = st.capture.current().filter(|s| s.id == session_id) else {
        return Ok(());
    };
    if !session.shown.lock().insert(monitor.0) {
        return Ok(());
    }
    let focus_monitor = session.focus_monitor();
    let focus = focus_monitor == Some(monitor);
    // 鼠标所在那块屏的遮罩是不是已经显示了（它先好、这块后好）
    let focused_shown = focus_monitor.filter(|m| !focus && session.shown.lock().contains(&m.0));
    let elapsed = session.started.elapsed().as_millis() as u64;
    let ui_app = app.clone();
    app.run_on_main_thread(move || {
        if let Err(err) = overlay::show_with_backdrop(&ui_app, monitor, focus) {
            tracing::error!(%monitor, "遮罩上屏失败：{err}");
        }
        // 多块屏：别的屏的遮罩后显示时会把键盘焦点带走（显示窗口就会抢），鼠标所在那块的遮罩
        // 就不是焦点窗口了 —— 第一下点击被系统拿去"激活窗口"，要再点一下才能拖。把焦点还回去
        if let Some(m) = focused_shown {
            overlay::refocus(&ui_app, m);
        }
        tracing::info!(session = session_id, %monitor, hotkey_to_visible_ms = elapsed, "遮罩可见");
    })?;
    Ok(())
}

/// 收掉一个会话之后遮罩归谁
#[derive(Debug, PartialEq, Eq)]
enum Closed<S> {
    /// 没有这个会话，早就收掉了
    Missing,
    /// 收的是压在底下的录制会话：遮罩还归现在这次截图用
    Beneath,
    /// 收的是录制中开的截图，录制还在录：会话、遮罩还给录制
    BackToRecording(S),
    /// 没有别人要用遮罩了，收起来。压在底下的那个（录制刚停、还没来得及收）一起收掉
    All(S, Option<S>),
}

/// 从两个位置里找出会话 `id` 收掉。两把锁由调用方一起拿着：分两次看的话，中间正好换会话
/// （录制中开截图）就两边都找不到，那个会话再也收不掉
fn close<S: Clone>(
    outer: &mut Option<S>,
    current: &mut Option<S>,
    id: u64,
    recording: bool,
    id_of: impl Fn(&S) -> u64,
) -> Closed<S> {
    if outer.take_if(|s| id_of(s) == id).is_some() {
        return Closed::Beneath;
    }
    let Some(session) = current.take_if(|s| id_of(s) == id) else {
        return Closed::Missing;
    };
    let below = outer.take();
    if recording && below.is_some() {
        *current = below;
        return Closed::BackToRecording(session);
    }
    Closed::All(session, below)
}

/// 结束会话：藏遮罩、释放像素、可选地把焦点还给截图前的窗口。
pub fn end_session(app: &AppHandle, session_id: u64, restore_focus: bool) {
    let st = state(app);
    // 录制还在录、被收的却是录制所属的会话（命令行取消之类）：录制跟着丢掉，不然遮罩都没了、录制线程还在后台
    // 录到时长上限。已经按了停止、要保存的不动（页面收的、页面没了的先停下再来收，见 `close_from_page`、
    // `page_lost`）。录制线程自己收会话前已经把 ACTIVE 清掉，不算在内；录制中开的截图结束（被收的是嵌套那次）
    // 也不算，会话照常还给录制
    if crate::gif_record::cancel_with_session(session_id) {
        tracing::warn!(
            session = session_id,
            "录制中录制所属的会话被收掉，录制一起丢掉"
        );
    }
    let closed = {
        let mut outer = st.capture.outer.lock();
        let mut current = st.capture.current.lock();
        close(
            &mut outer,
            &mut current,
            session_id,
            crate::gif_record::is_active(),
            |s: &Arc<Session>| s.id,
        )
    };
    let (session, back) = match closed {
        Closed::Missing => return,
        Closed::Beneath => {
            st.images.remove_prefix(&format!("cap-{session_id}-"));
            return;
        }
        Closed::BackToRecording(session) => (session, true),
        Closed::All(session, below) => {
            if let Some(below) = below {
                st.images.remove_prefix(&format!("cap-{}-", below.id));
            }
            (session, false)
        }
    };
    let restore_focus = restore_focus && session.restores_focus();
    // 录制准备的状态当场清掉；它占着的键盘监听最后再放（函数返回时），先让遮罩从屏幕上下来
    let was_prep = record_prep::is_active();
    let _listener = record_prep::detach();
    if was_prep {
        record_changed(app);
    }
    st.images.remove_prefix(&format!("cap-{session_id}-"));
    let previous = session.previous;
    let previous_child = session.previous_child;
    // 录制中开的截图结束了：会话、遮罩都还给录制，录制的控制条回来
    if back {
        let ui_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = ui_app.emit(events::CAPTURE_SESSION_END, ());
            crate::gif_record::resume_ui(&ui_app);
            if restore_focus {
                if let Some(prev) = previous {
                    let _ = platform::restore_focus(prev, previous_child);
                }
            }
        });
        return;
    }
    let ui_app = app.clone();
    let _ = app.run_on_main_thread(move || {
        overlay::hide_all(&ui_app);
        let _ = ui_app.emit(events::CAPTURE_SESSION_END, ());
        if restore_focus {
            if let Some(prev) = previous {
                let _ = platform::restore_focus(prev, previous_child);
            }
        }
        restore_main(&ui_app, restore_focus);
        state(&ui_app).capture.release_busy();
    });
}

/// 页面要收掉这次截图（`capture_cancel`）。平时是框选、录制准备时按了 Esc 之类，直接收。录制中、长截图中页面
/// 丢掉 / 取消各有自己的命令，走到这里的是页面渲染出错（`main.tsx` 的 `bailOutOverlay`），或者刚点了开始、
/// 界面还没换过来又按了 Esc：录像录到多少存多少（一帧都没有就什么都不留），长截图连采集线程一起停
pub fn close_from_page(app: &AppHandle, session_id: u64) {
    let st = state(app);
    if st.longshot.is_active() && st.capture.current().is_some_and(|s| s.id == session_id) {
        // 光收会话的话没人告诉采集线程，它接着吞 Enter / Esc / 退格
        longshot::abort(app);
        return;
    }
    let recording = crate::gif_record::finish_with_session(session_id);
    if recording {
        tracing::warn!(session = session_id, "录制中页面要收掉录制的会话：停下并保存");
    }
    // 录制时用户在别的程序里，别把焦点抢回截图前的窗口
    end_session(app, session_id, !recording);
}

/// 录制停下、会话也收过了，遮罩和"截图中"却没人管：可以收了没有。`began`：那次录制是什么时候开始的
fn left_behind(in_use: bool, busy_since: Option<Instant>, began: Instant) -> bool {
    // "截图中"从录制之前一直占到现在，才是录制留下的；录制之后才占上的，是用户刚开的新截图正在抓屏
    !in_use && busy_since.is_some_and(|since| since <= began)
}

/// 录制停下后的兜底。正常情况下会话在 `end_session` 里就收干净了，这里什么都不用做；会话对不上时
/// （那边找不到这个会话，直接返回）遮罩会一直留在屏幕上拦着鼠标，再没有别的出口。
/// 只在会话都空了、录制 / 准备 / 长截图都不在进行时才动手，不能误收用户刚开的新截图
pub fn sweep_after_record(app: &AppHandle, began: Instant) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let st = state(&ui);
        let in_use = !st.capture.session_ids().is_empty()
            || crate::gif_record::is_active()
            || record_prep::is_active()
            || st.longshot.is_active();
        let since = *st.capture.busy_since.lock();
        if !left_behind(in_use, since, began) {
            return;
        }
        tracing::error!("录制停了，会话也都不在了，遮罩却没人收：收起来");
        overlay::hide_all(&ui);
        let _ = ui.emit(events::CAPTURE_SESSION_END, ());
        restore_main(&ui, false);
        st.capture.release_busy();
    });
}

/// 遮罩页面没了（卡死了要重启、网页进程被系统结束）：页面重新加载后不认识旧会话，留着只会挡在屏幕上，
/// 先把进行中的都收掉。和 `cancel_current` 的差别：正在录的停下并保存 —— 录像好好的，只是界面没了
pub fn page_lost(app: &AppHandle) {
    if !crate::gif_record::is_active() {
        cancel_current(app);
        return;
    }
    // 已经停了、还在收尾的不用再提示（重启页面时网页进程没了，会再走到这里一次）
    let running = crate::gif_record::running_session().is_some();
    tracing::warn!(running, "录制中遮罩页面没了：停下并保存");
    // 先停再收会话：反过来的话 `end_session` 会把它当成不要了
    crate::gif_record::finish();
    // 录制中开的截图和录制自己的会话都收掉。不等录制线程来收：它停下后会回到录制准备，页面却已经不认识了
    for id in state(app).capture.session_ids() {
        end_session(app, id, false);
    }
    if running {
        wm::toast(app, "error", "录制界面没有响应，录制已停下，录到的部分会保存");
    }
}

/// 遮罩的网页进程被系统结束了、正要重新加载（只有 macOS 会）。普通截图不用管，页面加载完会接着原来的会话；
/// 正在录、录制准备中的那块屏不行：页面回来后按普通截图画，录制的工具条没了，压暗层还盖在上面。
/// `wait`：隔多久才重新加载（连着崩的越等越久，见 `web_watch`）
#[cfg(target_os = "macos")]
pub fn overlay_process_gone(app: &AppHandle, label: &str, wait: Duration) {
    let recording = crate::gif_record::monitor_id().or_else(record_prep::monitor_id);
    if recording.is_some_and(|m| overlay::label_for(m) == label) {
        page_lost(app);
        return;
    }
    // 要等好一阵的话，截图也收掉：死了的遮罩一直盖着整块屏，按 Esc、再按热键都没人理，用户没有出口。
    // 别的屏上还有活着的遮罩时不收，在那边照常能截完、能取消
    if wait < Duration::from_secs(1) || !label.starts_with(overlay::LABEL_PREFIX) || !covers_screen(app) {
        return;
    }
    let mut alive = false;
    overlay::for_each(app, |w| alive = alive || crate::lifecycle::is_ready(w.label()));
    if alive {
        return;
    }
    if let Some(session) = state(app).capture.current() {
        tracing::error!(session = session.id, label, "截图页面连着崩，先收掉这次截图");
        end_session(app, session.id, true);
        wm::toast(app, "error", "截图界面没有响应，已经收起并重新加载，请再截一次");
    }
}

/// 录制准备 / 录制开始、结束了：托盘的图标和那一项、开始 / 停止录制的快捷键都跟着变。
/// 热键回调里也会走到这里（按截图热键收录制框），所以快捷键那边不能当场注销，见 `hotkeys::refresh_record_key`
pub fn record_changed(app: &AppHandle) {
    crate::tray::refresh(app);
    crate::hotkeys::refresh_record_key(app);
}

/// 开始 / 停止录制的快捷键：离上一下、离录制框（重新）出来不到这么久的不算。连按的第二下不能把刚停下的又录起来
const RECORD_KEY_GUARD: Duration = Duration::from_millis(500);

#[derive(Debug, PartialEq, Eq)]
enum RecordKey {
    Ignore,
    Start,
    Stop,
}

/// 按了开始 / 停止录制的快捷键，该做什么。`recording` 见 `gif_record::recording`；`prep_age`：进录制准备多久了
fn record_key(
    since_last: Option<Duration>,
    recording: Option<bool>,
    prep_age: Option<Duration>,
) -> RecordKey {
    if since_last.is_some_and(|d| d < RECORD_KEY_GUARD) {
        return RecordKey::Ignore;
    }
    match (recording, prep_age) {
        (Some(true), _) => RecordKey::Stop,
        // 已经按了停止，还在收尾
        (Some(false), _) => RecordKey::Ignore,
        (None, Some(age)) if age >= RECORD_KEY_GUARD => RecordKey::Start,
        _ => RecordKey::Ignore,
    }
}

/// 「开始 / 停止录制」的快捷键。这里在主线程上、热键回调里，插件的锁还拿着：只许改标记，不许等任何东西，
/// 也不许注册、注销快捷键（见 hotkeys.rs 开头）。停止不经过页面，页面卡死了也停得下来；开始要页面来做
/// （选区、标注、倒数都在它手里），见 `record_prep::request_start`
pub fn toggle_record() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    // 每按一下都重新计时：连着猛按只算第一下
    let since_last = LAST.lock().replace(now).map(|t| now - t);
    match record_key(since_last, crate::gif_record::recording(), record_prep::age()) {
        RecordKey::Stop => {
            tracing::info!(session = ?crate::gif_record::session_id(), "快捷键：停止录制");
            crate::gif_record::finish();
        }
        RecordKey::Start => {
            tracing::info!(session = ?record_prep::session_id(), "快捷键：开始录制");
            record_prep::request_start();
        }
        RecordKey::Ignore => tracing::debug!("录制快捷键：这一下不理"),
    }
}

/// 托盘菜单的"收起录制框 / 停止录制"：录制中 = 停下并保存，录制准备中 = 收掉录制框
pub fn stop_record(app: &AppHandle) {
    if crate::gif_record::is_active() {
        tracing::info!(session = ?crate::gif_record::session_id(), "托盘菜单：停止录制");
        crate::gif_record::finish();
    } else {
        // 会话是 None：点的时候录制框已经不在了，什么都不会收
        tracing::info!(session = ?record_prep::session_id(), "托盘菜单：收起录制框");
        // 点过托盘菜单，焦点已经不在遮罩上了
        record_prep::close(app, false);
    }
}

/// 取消正在进行的截图 / 长截图（命令行 `--action=cancel`，脚本和自动化测试用）。
pub fn cancel_current(app: &AppHandle) {
    if state(app).longshot.is_active() {
        longshot::abort(app);
    } else {
        // 录制中（含录制中开的截图）：命令行取消，录制一起丢掉（页面卡死不走这里，见 `page_lost`）。
        // 录制中开的截图先照常结束、会话还给录制，录制线程停下时再把它收掉
        if crate::gif_record::is_active() {
            crate::gif_record::cancel();
        }
        if let Some(session) = state(app).capture.current() {
            end_session(app, session.id, true);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FinishAction {
    Copy,
    /// 拼图按「完成」或 Enter：先在编辑窗口里排版。明确按复制、保存、贴图等仍直接输出。
    Arrange,
    Save,
    Pin,
    Ocr,
    Translate,
    Longshot,
    /// 带着截图问 AI
    Ai,
    /// 录制选区为 GIF
    Gif,
    /// 录制选区为视频（MP4）
    Video,
    /// 录制选区，格式按设置（录制栏里选的 MP4 / GIF / APNG）
    Record,
    /// 传到图床（设置 → 截图 → 上传），链接写进剪贴板
    Upload,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishMeta {
    pub session_id: u64,
    pub monitor_id: MonitorId,
    /// 本屏局部物理坐标
    pub rect: PhysicalRect,
    pub action: FinishAction,
    /// 标注层 PNG 左上角（本屏局部物理坐标）；没有标注时为 None
    pub annotation_at: Option<(i32, i32)>,
    /// 自由选区的轮廓（本屏局部物理坐标）；`rect` 是它的外接矩形。轮廓以外截出来是透明的
    #[serde(default)]
    pub shape: Option<Vec<[f64; 2]>>,
    /// 多选框拼图：每一块的范围和轮廓，`rect` 是它们的外接矩形。没有、只有一块都按普通截图走
    #[serde(default)]
    pub frames: Option<Vec<CollageFrame>>,
    /// 拼图的空处怎么填。页面把拼图条上现在选着的一起传来：设置是排队存的，刚换了颜色就按回车时
    /// 这边手里还是旧的。没传才看设置
    #[serde(default)]
    pub collage: Option<CollageSettings>,
    /// 录制：摄像头这次用不用，和录制栏上显示的一致。检测过没有画面时是 false，设置里开着也不录；
    /// 刚点开、还在检测时是 true，设置还没存下来也要录。没说就按设置
    #[serde(default)]
    pub camera: Option<bool>,
}

/// 多选框拼图里的一块（本屏局部物理坐标）
#[derive(Clone, Debug, Deserialize)]
pub struct CollageFrame {
    pub rect: PhysicalRect,
    /// 自由画的轮廓，矩形的没有
    #[serde(default)]
    pub shape: Option<Vec<[f64; 2]>>,
}

/// 正在处理"完成"（见 `CaptureState::finishing`）
struct FinishingGuard<'a>(&'a AppHandle);

impl<'a> FinishingGuard<'a> {
    fn new(app: &'a AppHandle) -> Self {
        state(app).capture.finishing.fetch_add(1, Ordering::SeqCst);
        Self(app)
    }
}

impl Drop for FinishingGuard<'_> {
    fn drop(&mut self) {
        state(self.0).capture.finishing.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn finish(app: &AppHandle, meta: FinishMeta, annotation_png: Vec<u8>) -> AppResult<()> {
    let st = state(app);
    let _finishing = FinishingGuard::new(app);
    let session = st
        .capture
        .current()
        .filter(|s| s.id == meta.session_id)
        .ok_or_else(|| AppError::msg("截图会话已结束"))?;
    let shot = session
        .monitor(meta.monitor_id)
        .ok_or_else(|| AppError::msg("显示器不存在"))?;
    if meta.rect.is_empty() {
        return Err(AppError::msg("选区为空"));
    }
    let monitor = shot.info.clone();
    let global = PhysicalRect::new(
        monitor.bounds.x + meta.rect.x,
        monitor.bounds.y + meta.rect.y,
        meta.rect.width,
        meta.rect.height,
    );

    // 录制中开的截图：不能再开长截图、再录一段（遮罩、抓屏都占着）
    if st.capture.is_nested()
        && matches!(
            meta.action,
            FinishAction::Longshot | FinishAction::Gif | FinishAction::Video | FinishAction::Record
        )
    {
        return Err(AppError::msg("正在录制，先停下录制再用这个"));
    }
    if meta.action == FinishAction::Longshot {
        return longshot::start(app, session.clone(), monitor, global);
    }
    if matches!(
        meta.action,
        FinishAction::Gif | FinishAction::Video | FinishAction::Record
    ) {
        let format = match meta.action {
            FinishAction::Gif => crate::gif_record::RecordFormat::Gif,
            FinishAction::Video => crate::gif_record::RecordFormat::Mp4,
            _ => crate::gif_record::RecordFormat::parse(&st.settings.read().record.format),
        };
        return crate::gif_record::start(
            app,
            session.clone(),
            monitor,
            global,
            format,
            meta.camera,
        );
    }

    let annotated = meta.annotation_at.is_some() && !annotation_png.is_empty();
    let (image, global) = if let Some(frames) = meta.frames.as_ref().filter(|f| f.len() > 1) {
        let mut look = meta
            .collage
            .clone()
            .unwrap_or_else(|| st.settings.read().capture.collage.clone());
        look.sanitize();
        let layer = match meta.annotation_at.filter(|_| annotated) {
            Some(at) => Some((imaging::decode_layer(&annotation_png)?, at)),
            None => None,
        };
        let pieces: Vec<imaging::CollagePiece> =
            frames.iter().map(|f| (f.rect, f.shape.as_deref())).collect();
        let layer = layer.as_ref().map(|(img, at)| (img, *at));
        let pad = (f64::from(look.padding) * monitor.scale_factor).round() as u32;
        if meta.action == FinishAction::Arrange {
            let parts = crate::editor::Collage::prepare(&shot.image, &pieces, layer, look.rgba(), pad)?;
            let selections: Vec<_> = frames.iter().map(|f| f.rect).collect();
            let captured = crate::editor::Captured {
                app: session.source_app.clone(),
                annotated,
                focus_back: session.focus_back(),
                secret: session.secrets.known(meta.monitor_id, &selections) == Some(true),
            };
            end_session(app, session.id, false);
            return crate::editor::open_collage(app, parts, monitor, captured);
        }
        let (image, at) = imaging::collage(&shot.image, &pieces, layer, look.rgba(), pad)?;
        let global = PhysicalRect::new(
            monitor.bounds.x + at.x,
            monitor.bounds.y + at.y,
            at.width,
            at.height,
        );
        (image, global)
    } else {
        if meta.action == FinishAction::Arrange {
            return Err(AppError::msg("选区为空"));
        }
        let mut image = imaging::crop_opaque(&shot.image, meta.rect)?;
        if let Some((ax, ay)) = meta.annotation_at.filter(|_| annotated) {
            imaging::composite_png(
                &mut image,
                &annotation_png,
                i64::from(ax - meta.rect.x),
                i64::from(ay - meta.rect.y),
            )?;
        }
        if let Some(shape) = meta.shape.as_ref().filter(|s| s.len() >= 3) {
            let (ox, oy) = (f64::from(meta.rect.x), f64::from(meta.rect.y));
            let local: Vec<[f64; 2]> = shape.iter().map(|[x, y]| [x - ox, y - oy]).collect();
            imaging::mask_polygon(&mut image, &local);
        }
        (image, global)
    };
    let source_app = session.source_app.clone();
    if meta.action == FinishAction::Pin {
        // 贴图：遮罩先留着，等贴图窗口把图画出来再收（见 `pin::create`）。先收的话选区那块画面
        // 会消失两三百毫秒再冒出来，看着像跳了一下
        let image = Arc::new(image);
        let (end_app, session_id) = (app.clone(), session.id);
        pin::create(
            app,
            image.clone(),
            (global.x, global.y),
            monitor.scale_factor,
            Some(monitor.scale_factor),
            Some(Box::new(move || end_session(&end_app, session_id, false))),
        )?;
        if st.settings.read().capture.save_to_library {
            let (app, scale) = (app.clone(), monitor.scale_factor);
            library::later(move || {
                if let Err(err) = library::add(&app, &image, "normal", source_app, annotated, scale) {
                    tracing::warn!("写入截图库失败：{err}");
                }
            });
        }
        return Ok(());
    }
    // 遮罩自动扫码时扫到过两步验证的二维码：选区框到它了没有（没扫完是 None）
    let frames = meta.frames.as_deref().filter(|f| f.len() > 1);
    let selections = frames.map_or_else(|| vec![meta.rect], |f| f.iter().map(|x| x.rect).collect());
    let shaped = meta.shape.is_some() || frames.is_some_and(|f| f.iter().any(|x| x.shape.is_some()));
    let known = session.secrets.known(meta.monitor_id, &selections);
    let image = Arc::new(image);
    if meta.action == FinishAction::Copy {
        // capture_finish 已在工作线程中。把剪贴板写好才收遮罩，否则马上按 Ctrl+V
        // 会读到上一条内容。写入失败则把错误交回页面，保留原选区和标注供重试。
        let known = guard::recheck(&image, known, annotated || shaped);
        let settings = settings_for(&st.settings.read().capture, &image);
        let protected = copy_image(app, &image, monitor.scale_factor, &settings, known, Some(session.id))?;
        finish_in_background(app, move |app| {
            after_copy(app, &image, monitor.scale_factor, &settings, source_app, annotated, protected, None)
        });
        return Ok(());
    }
    let restore = matches!(meta.action, FinishAction::Save | FinishAction::Upload);
    end_session(app, session.id, restore);
    finish_in_background(app, move |app| {
        let known = guard::recheck(&image, known, annotated || shaped);
        perform(
            app,
            meta.action,
            image,
            monitor.scale_factor,
            Some(monitor.scale_factor),
            source_app,
            annotated,
            known,
            None,
        )
        .map(drop)
    });
    Ok(())
}

fn finish_in_background(
    app: &AppHandle,
    work: impl FnOnce(&AppHandle) -> AppResult<()> + Send + 'static,
) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = work(&app) {
            tracing::error!("截图完成动作失败：{err}");
            wm::toast(&app, "error", err.to_string());
        }
    });
}

/// 先决定是否加「别记」标记，再写一次。不能先写普通图、扫完码再覆盖：
/// 两次写之间用户可能已经复制了别的内容。
fn publish_copy(
    save: bool,
    known: Option<bool>,
    scan: impl FnOnce() -> bool,
    write: impl FnOnce(bool) -> AppResult<()>,
    ready: impl FnOnce(),
) -> AppResult<bool> {
    // 只复制时沿用原策略：未扫完的交由入库和历史各自检查。
    let protected = known.unwrap_or_else(|| save && scan());
    write(protected)?;
    ready();
    Ok(protected)
}

fn copy_image(
    app: &AppHandle,
    image: &RgbaImage,
    scale: f64,
    settings: &CaptureSettings,
    known: Option<bool>,
    session_id: Option<u64>,
) -> AppResult<bool> {
    publish_copy(
        settings.finish_action == "copyAndSave",
        known,
        || guard::has_secret(image),
        |protected| {
            let payload = ClipboardPayload::Image {
                image: image.clone(),
                png: imaging::clipboard_png(image, scale)?,
                scale,
            };
            // 扫码或 PNG 编码期间用户可以按 Esc 取消，不能让旧会话再覆盖剪贴板。
            if let Some(id) = session_id {
                if state(app).capture.current().is_none_or(|s| s.id != id) {
                    return Err(AppError::msg("截图会话已结束"));
                }
            }
            if protected {
                crate::clipboard::write_secret(app, &payload)
            } else {
                platform::clipboard_write(&payload)
            }
        },
        || {
            if let Some(id) = session_id {
                end_session(app, id, true);
            }
        },
    )
}

/// 剪贴板已经可用，保存文件、写入截图库不必再让遮罩等着。`shelf` 见 `perform`
#[allow(clippy::too_many_arguments)]
fn after_copy(
    app: &AppHandle,
    image: &Arc<RgbaImage>,
    scale: f64,
    settings: &CaptureSettings,
    source_app: Option<String>,
    annotated: bool,
    protected: bool,
    shelf: Option<&Arc<library::Shelf>>,
) -> AppResult<()> {
    let save = settings.finish_action == "copyAndSave";
    if protected {
        wm::toast(
            app,
            "success",
            if save {
                "已复制。图里有两步验证的二维码，没有自动存成文件"
            } else {
                "已复制。图里有两步验证的二维码，没有存进截图库和剪贴板历史"
            },
        );
        return Ok(());
    }
    if save {
        let write = || {
            let path = auto_save_path(settings)?;
            write_image_file(image, &path, settings, scale)?;
            Ok(path)
        };
        match shelf {
            Some(shelf) => shelf.save_once(image, write)?,
            None => write().map(drop)?,
        }
        wm::toast(app, "success", "已复制并保存");
    } else {
        wm::toast(app, "success", "已复制到剪贴板");
    }
    add_to_library(app, image, scale, settings, source_app, annotated, shelf);
    Ok(())
}

/// 存进截图库（扫二维码 + PNG 编码 + 缩略图）。放在用户可感知的动作之后，在旁边做，别拖慢"复制"：
/// 一张 5K 的图要一秒多，拼图窗口等它的话按钮一直转圈
fn add_to_library(
    app: &AppHandle,
    image: &Arc<RgbaImage>,
    scale: f64,
    settings: &CaptureSettings,
    source_app: Option<String>,
    annotated: bool,
    shelf: Option<&Arc<library::Shelf>>,
) {
    if !settings.save_to_library {
        return;
    }
    let (app, image) = (app.clone(), image.clone());
    let add = move |shelf: Option<&library::Shelf>| {
        let stored = match shelf {
            Some(shelf) => shelf.put(&app, &image, source_app, annotated, scale),
            None => library::add(&app, &image, "normal", source_app, annotated, scale),
        };
        if let Err(err) = stored {
            tracing::warn!("写入截图库失败：{err}");
        }
    };
    match shelf.cloned() {
        Some(shelf) => shelf.give_later(move |shelf| add(Some(shelf))),
        None => library::later(move || add(None)),
    }
}

/// `secret`：图里有没有两步验证的二维码，还不知道是 None。有的话走另一条路：能复制、能另存，
/// 但不进截图库和历史，识字前先抹掉，发出去之前先问（见 totp/guard.rs）。
/// `scale`：写进图里的缩放；`own_scale`：图自己是按几倍截的，说不清（拼了别处来的图）是 None。
/// `shelf`：还会接着改的图（拼图窗口里的）在截图库里是哪一条；截完直接输出的是 None，每次存一条。
/// 返回图真的给出去了没有：保存框里点了取消、问过之后不发了，是 false
#[allow(clippy::too_many_arguments)]
pub(crate) fn perform(
    app: &AppHandle,
    action: FinishAction,
    image: Arc<RgbaImage>,
    scale: f64,
    own_scale: Option<f64>,
    source_app: Option<String>,
    annotated: bool,
    secret: Option<bool>,
    shelf: Option<Arc<library::Shelf>>,
) -> AppResult<bool> {
    let st = state(app);
    let settings = settings_for(&st.settings.read().capture, &image);
    // 识字、上传、另存和贴图各有各的入库时机
    let add_to_library =
        || add_to_library(app, &image, scale, &settings, source_app.clone(), annotated, shelf.as_ref());
    match action {
        FinishAction::Copy => {
            // 瞬间截屏、单帧长截图和拼图窗口没有等着收的截图遮罩
            let protected = copy_image(app, &image, scale, &settings, secret, None)?;
            after_copy(app, &image, scale, &settings, source_app, annotated, protected, shelf.as_ref())?;
        }
        FinishAction::Save => {
            // 截完就走的图，点了取消也在截图库里留一份；拼图窗口里的还开着，取消了回去接着排，
            // 这时存的是没调好的稿子
            let staying = shelf.is_some();
            if !staying {
                add_to_library();
            }
            let Some(path) = ask_save_path(app, &settings)? else {
                return Ok(false);
            };
            write_image_file(&image, &path, &settings, scale)?;
            wm::toast(app, "success", "已保存");
            if staying {
                add_to_library();
            }
        }
        // 截图界面里点「贴图」贴在选区原地，不走这里（见 `finish`）；从拼图窗口贴的没有原来的位置
        FinishAction::Pin => {
            pin::create_centered(app, image.clone(), own_scale)?;
            add_to_library();
        }
        FinishAction::Ocr | FinishAction::Translate => {
            let mut picture = (*image).clone();
            // 识字记录里会存这张图：两步验证的二维码先抹掉，旁边的字照样认得出
            let shot_id = if guard::must_know(&image, secret) {
                guard::redact(&mut picture);
                guard::tell_kept_out(app);
                None
            } else if settings.save_to_library {
                match &shelf {
                    // 拼图窗口打开时已经仔细看过了，这里再看一眼很快
                    Some(shelf) => shelf.put(app, &image, source_app, annotated, scale),
                    // 遮罩扫整屏时没看到就先存（识字要用它的编号），旁边再仔细看一眼：整屏里很小的码会漏
                    None => library::add_then_check(app, &image, source_app, annotated, scale),
                }
                .map_err(|err| tracing::warn!("写入截图库失败：{err}"))
                .ok()
            } else {
                None
            };
            ocr::open_job(app, picture, shot_id, action == FinishAction::Translate)?;
        }
        // 图里有两步验证的二维码，问过用户、不发了。要发出去的一律仔细看一眼，不只听遮罩扫整屏的结果
        FinishAction::Ai | FinishAction::Upload
            if (secret == Some(true) || guard::has_secret(&image)) && !guard::confirm_send(app) =>
        {
            return Ok(false);
        }
        FinishAction::Ai => {
            let attached = ai::store_image(app, image.clone());
            ai::open_window(
                app,
                ai::AiContext {
                    images: vec![attached],
                    source: "capture".into(),
                    ..Default::default()
                },
            );
            add_to_library();
        }
        FinishAction::Upload => {
            // 上传失败了图也在截图库里，可以去那里再传
            add_to_library();
            // 这里是 `finish` 自己开的线程（不在异步运行时上），可以就地等上传完
            crate::upload::upload_image_blocking(app, &image)?;
        }
        FinishAction::Arrange
        | FinishAction::Longshot
        | FinishAction::Gif
        | FinishAction::Video
        | FinishAction::Record => {}
    }
    Ok(true)
}

pub fn save_directory(settings: &CaptureSettings) -> std::path::PathBuf {
    settings
        .save_directory
        .as_ref()
        .filter(|d| !d.trim().is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| platform::pictures_dir().map(|p| p.join(SAVE_DIR_NAME)))
        .unwrap_or_else(|| std::env::temp_dir().join(SAVE_DIR_NAME))
}

/// 默认保存位置：图片\DATO OCR
const SAVE_DIR_NAME: &str = "DATO OCR";

/// 品牌改名后，用默认保存位置的用户：把旧的"图片\DATO COR"文件夹改名过去，截图还在原来那些文件旁边。
/// 改不了名（文件被占用之类）就算了，新截图存到新文件夹，旧的不动。启动时调一次。
pub fn migrate_save_directory(settings: &CaptureSettings) {
    if settings
        .save_directory
        .as_ref()
        .is_some_and(|d| !d.trim().is_empty())
    {
        return;
    }
    let Some(pictures) = platform::pictures_dir() else {
        return;
    };
    let (old, new) = (pictures.join("DATO COR"), pictures.join(SAVE_DIR_NAME));
    if old.is_dir() && !new.exists() {
        match std::fs::rename(&old, &new) {
            Ok(()) => {
                tracing::info!(from = %old.display(), to = %new.display(), "默认保存文件夹跟着品牌改名")
            }
            Err(err) => tracing::warn!("默认保存文件夹改名失败，旧截图留在原处：{err}"),
        }
    }
}

pub fn file_name(settings: &CaptureSettings) -> String {
    file_name_at(settings, chrono::Local::now())
}

/// `now`：名字里写的时间
pub fn file_name_at(settings: &CaptureSettings, now: chrono::DateTime<chrono::Local>) -> String {
    let name = settings
        .file_name_template
        .replace("{yyyy}", &now.format("%Y").to_string())
        .replace("{MM}", &now.format("%m").to_string())
        .replace("{dd}", &now.format("%d").to_string())
        .replace("{HH}", &now.format("%H").to_string())
        .replace("{mm}", &now.format("%M").to_string())
        .replace("{ss}", &now.format("%S").to_string());
    let clean: String = name
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let ext = if settings.image_format == "jpg" {
        "jpg"
    } else {
        "png"
    };
    format!("{clean}.{ext}")
}

fn auto_save_path(settings: &CaptureSettings) -> AppResult<std::path::PathBuf> {
    let dir = save_directory(settings);
    std::fs::create_dir_all(&dir)?;
    let mut path = dir.join(file_name(settings));
    let mut n = 1;
    while path.exists() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = path
            .extension()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        path = dir.join(format!(
            "{}_{n}.{ext}",
            stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_')
        ));
        n += 1;
    }
    Ok(path)
}

pub fn ask_save_path(
    app: &AppHandle,
    settings: &CaptureSettings,
) -> AppResult<Option<std::path::PathBuf>> {
    let dir = save_directory(settings);
    let _ = std::fs::create_dir_all(&dir);
    let picked = app
        .dialog()
        .file()
        .set_title("保存截图")
        .set_directory(&dir)
        .set_file_name(file_name(settings))
        .add_filter("PNG 图片", &["png"])
        .add_filter("JPEG 图片", &["jpg", "jpeg"])
        .blocking_save_file();
    Ok(picked.and_then(|p| p.into_path().ok()))
}

/// 存这张图用的设置：图里有透明的地方（自由选区、透明的拼图）、格式又设成 JPG 时，这一次按 PNG 起文件名。
/// JPG 没有透明，照旧存的话空处悄悄变成白底，用户不知道为什么
pub fn settings_for(settings: &CaptureSettings, image: &RgbaImage) -> CaptureSettings {
    let mut s = settings.clone();
    if s.image_format == "jpg" && imaging::has_alpha(image) {
        s.image_format = "png".into();
    }
    s
}

/// 存成文件：PNG 无损；只有用户自己选了 JPG（设置里的格式、另存为时的扩展名）才按设置的质量压。
/// 带透明的图选了 JPG 垫白底
pub fn write_image_file(
    image: &RgbaImage,
    path: &std::path::Path,
    settings: &CaptureSettings,
    scale: f64,
) -> AppResult<()> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let bytes = if ext == "jpg" || ext == "jpeg" {
        let mut flat = std::borrow::Cow::Borrowed(image);
        if imaging::has_alpha(image) {
            imaging::flatten_white(flat.to_mut());
        }
        imaging::encode_jpeg(&flat, settings.jpg_quality)?
    } else {
        imaging::encode_png_scaled(image, scale)?
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_releases_focus_only_when_the_clipboard_is_ready() {
        let writes = std::cell::Cell::new(0);
        let released = std::cell::Cell::new(false);
        let result = publish_copy(
            false,
            None,
            || panic!("只复制时不应阻塞等待扫码"),
            |protected| {
                assert!(!protected);
                assert!(!released.get());
                writes.set(writes.get() + 1);
                Ok(())
            },
            || {
                assert_eq!(writes.get(), 1);
                released.set(true);
            },
        );
        assert!(!result.unwrap());
        assert!(released.get());
    }

    #[test]
    fn failed_copy_keeps_the_selection_for_retry() {
        let error = publish_copy(
            true,
            Some(false),
            || panic!("无需再次扫描"),
            |_| Err(AppError::msg("剪贴板被其他程序占用")),
            || panic!("失败后不能收掉遮罩"),
        );
        assert!(error.is_err());
    }

    #[test]
    fn protected_copy_is_never_published_as_a_normal_image() {
        for (save, known) in [(false, Some(true)), (true, Some(true)), (true, None)] {
            let writes = std::cell::RefCell::new(Vec::new());
            let protected = publish_copy(
                save,
                known,
                || {
                    assert!(known.is_none());
                    assert!(writes.borrow().is_empty());
                    true
                },
                |secret| {
                    writes.borrow_mut().push(secret);
                    Ok(())
                },
                || assert_eq!(&*writes.borrow(), &[true]),
            );
            assert!(protected.unwrap());
            assert_eq!(writes.into_inner(), [true]);
        }
    }

    /// 会话在测试里就用编号代替
    fn close_ids(outer: &mut Option<u64>, current: &mut Option<u64>, id: u64, rec: bool) -> Closed<u64> {
        close(outer, current, id, rec, |s| *s)
    }

    #[test]
    fn a_second_nested_capture_gives_up() {
        // 录制的会话是 1。第一下热键的截图抓完屏：换得上去
        assert!(can_nest(false, Some(1), Some(1)));
        // 第二下也抓完了，录制的会话已经被第一下收在底下：再换就把它挤没了
        assert!(!can_nest(true, Some(2), Some(1)));
        // 抓屏期间录制停了，或者会话已经换成别的、收掉了
        assert!(!can_nest(false, Some(1), None));
        assert!(!can_nest(false, None, Some(1)));
        assert!(!can_nest(false, None, None));
        assert!(!can_nest(false, Some(3), Some(1)));
    }

    #[test]
    fn closing_sessions_hands_the_overlay_to_the_right_one() {
        // 普通截图
        let (mut outer, mut current) = (None, Some(1));
        assert_eq!(close_ids(&mut outer, &mut current, 1, false), Closed::All(1, None));
        assert_eq!((outer, current), (None, None));
        // 再收一次：已经没有了
        assert_eq!(close_ids(&mut outer, &mut current, 1, false), Closed::Missing);

        // 录制（1）中开的截图（2）先结束：还给录制
        let (mut outer, mut current) = (Some(1), Some(2));
        assert_eq!(close_ids(&mut outer, &mut current, 2, true), Closed::BackToRecording(2));
        assert_eq!((outer, current), (None, Some(1)));

        // 录制先结束：只收底下那个，遮罩还归截图
        let (mut outer, mut current) = (Some(1), Some(2));
        assert_eq!(close_ids(&mut outer, &mut current, 1, false), Closed::Beneath);
        assert_eq!((outer, current), (None, Some(2)));

        // 录制刚停、它的会话还压在底下时截图结束：两个一起收，不能剩一个没人管
        let (mut outer, mut current) = (Some(1), Some(2));
        assert_eq!(close_ids(&mut outer, &mut current, 2, false), Closed::All(2, Some(1)));
        assert_eq!((outer, current), (None, None));

        // 不认识的编号什么都不动
        let (mut outer, mut current) = (Some(1), Some(2));
        assert_eq!(close_ids(&mut outer, &mut current, 9, true), Closed::Missing);
        assert_eq!((outer, current), (Some(1), Some(2)));
    }

    #[test]
    fn only_what_the_recording_left_behind_is_swept() {
        let began = Instant::now();
        let before = began.checked_sub(Duration::from_secs(5)).unwrap();
        // 录制之前占上的"截图中"还占着、又没有任何会话：是录制留下的
        assert!(left_behind(false, Some(before), began));
        // 还有会话 / 录制 / 准备在进行
        assert!(!left_behind(true, Some(before), began));
        // 已经放开了：正常收过了
        assert!(!left_behind(false, None, began));
        // 录制之后才占上的：用户刚开的新截图正在抓屏
        assert!(!left_behind(false, Some(began + Duration::from_secs(3)), began));
    }

    /// 按键状态表，一行一种情况。倒数中也是 `Start`：转给页面，由它取消倒数（见 recordGuard.ts 的 `recordKey`）
    #[test]
    fn record_key_covers_every_state() {
        use RecordKey::{Ignore, Start, Stop};
        let ms = |n| Some(Duration::from_millis(n));
        for (what, since_last, recording, prep_age, want) in [
            ("没有录制框（键晚一秒才放开，这期间还会收到）", None, None, None, Ignore),
            ("录制准备，第一次按", None, None, ms(3000), Start),
            ("录制准备 / 倒数中，隔了一会儿又按", ms(800), None, ms(3000), Start),
            ("等摄像头、正在录", ms(4000), Some(true), None, Stop),
            ("开始不是用这个键点的", None, Some(true), None, Stop),
            // 占上录制和退出准备是前后两步，中间按的算停止，不能又转一次「开始」
            ("刚点了开始，准备状态还没清掉", None, Some(true), ms(3000), Stop),
            ("已经按了停止，还在收尾", ms(900), Some(false), None, Ignore),
            ("还在收尾，准备状态没清干净", ms(900), Some(false), ms(3000), Ignore),
            ("录制框刚出来", None, None, ms(200), Ignore),
            ("刚停下、回到准备不到半秒", ms(700), None, ms(499), Ignore),
            ("回到准备满半秒", ms(700), None, ms(500), Start),
            ("录制中连着猛按", ms(499), Some(true), None, Ignore),
            ("录制准备中连着猛按", ms(120), None, ms(3000), Ignore),
            ("离上一下满半秒", ms(500), Some(true), None, Stop),
        ] {
            assert_eq!(record_key(since_last, recording, prep_age), want, "{what}");
        }
    }

    #[test]
    fn file_name_template_and_sanitizing() {
        let mut s = CaptureSettings {
            file_name_template: "shot:{yyyy}".into(),
            ..Default::default()
        };
        let name = file_name(&s);
        assert!(name.starts_with("shot_20"));
        assert!(name.ends_with(".png"));
        s.image_format = "jpg".into();
        assert!(file_name(&s).ends_with(".jpg"));
    }

    /// 格式设成 JPG 时：透明的图这一次默认存 PNG，不透明的照旧；用户在另存为里自己选了 .jpg，空处是白的
    #[test]
    fn clear_images_are_not_silently_saved_as_jpg() {
        let s = CaptureSettings {
            image_format: "jpg".into(),
            ..Default::default()
        };
        let solid = RgbaImage::from_pixel(16, 16, image::Rgba([20, 30, 40, 255]));
        // 透明像素里藏着黑色，直接丢掉 alpha 就露出来了
        let mut clear = RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 0]));
        for y in 4..12 {
            for x in 4..12 {
                clear.put_pixel(x, y, image::Rgba([20, 30, 40, 255]));
            }
        }
        assert!(file_name(&settings_for(&s, &solid)).ends_with(".jpg"));
        assert!(file_name(&settings_for(&s, &clear)).ends_with(".png"));

        let path = std::env::temp_dir().join(format!("dato-collage-{}.jpg", std::process::id()));
        write_image_file(&clear, &path, &s, 1.0).unwrap();
        let back = image::open(&path).unwrap().to_rgb8();
        let _ = std::fs::remove_file(&path);
        for (x, y) in [(0, 0), (15, 0), (0, 15), (15, 15)] {
            assert!(back.get_pixel(x, y).0.iter().all(|c| *c > 240), "{:?}", back.get_pixel(x, y));
        }
    }

    /// 页面传来的完成请求：不带拼图字段的照旧；带了的读得出每一块
    #[test]
    fn finish_request_with_and_without_frames() {
        let plain = r#"{"sessionId":1,"monitorId":0,"rect":{"x":1,"y":2,"width":3,"height":4},"action":"copy","annotationAt":null}"#;
        let meta: FinishMeta = serde_json::from_str(plain).unwrap();
        assert!(meta.frames.is_none() && meta.collage.is_none());
        let many = r##"{"sessionId":1,"monitorId":0,"rect":{"x":0,"y":0,"width":9,"height":9},"action":"pin","annotationAt":[1,2],"shape":null,
            "frames":[{"rect":{"x":0,"y":0,"width":3,"height":3},"shape":null},{"rect":{"x":5,"y":5,"width":4,"height":4},"shape":[[5,5],[8.5,5],[5,8]]}],
            "collage":{"fill":"color","color":"#F1F1F3","padding":16}}"##;
        let meta: FinishMeta = serde_json::from_str(many).unwrap();
        let frames = meta.frames.unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].shape.as_ref().unwrap().len(), 3);
        assert_eq!(meta.collage.unwrap().rgba(), [0xF1, 0xF1, 0xF3, 255]);
    }
}
