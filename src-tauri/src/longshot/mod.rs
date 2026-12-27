//! 长截图（规格 03）：默认手动滚动（铁律 5）；**自动滚动是可选的**（设置里的开关，或者这次长截图
//! 里点提示条上的按钮），见 `auto` 模块和下面的 `auto_step`。
//!
//! 框好区域后，遮罩变成鼠标穿透、底图隐藏，露出真实桌面；用户自己滚动滚轮。全局低级
//! 钩子听到滚轮就开始**连续拍**（一轮滚动），每一帧都交给拼接器跟踪位移，所以可以一口气
//! 从头滚到底，不用滚一下停一下。滚轮停了、画面也不动了，再按当前画面补一帧收尾，然后
//! 歇着等下一次滚轮。
//!
//! 遮罩穿透后拿不到键盘焦点，所以 Enter / Esc / Backspace 由钩子截获。提示条和预览条
//! 上的按钮要能点：鼠标移进它们的区域时临时关掉穿透，移出再打开。
//!
//! 连续拍下来的帧绝大多数只用来跟踪，拼接器说要留的（长图用得上的）才存：原图存在临时
//! 目录（每帧几 MB，全放内存会超过 200MB 的增长上限），只在最终合成时读回；预览用的是
//! 这些帧的缩略图。
//!
//! 自动滚动也跑在采集线程里：发一步合成滚轮（不握锁），然后走和手动一样的 `round` 连续拍、
//! 跟踪、拼接，停稳后看这一步滚了多少、长图长没长，交给 `auto::Planner` 决定下一步。用户自己
//! 滚了滚轮、按了任意键（空格就是暂停键）、在界面以外点了一下，都立刻停下回到手动；钩子能认出
//! 我们自己发的合成滚轮，不会把自己打断。

pub mod auto;
pub mod stitch;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::capture::{self, overlay, Session};
use crate::error::{AppError, AppResult};
use crate::platform::{
    self, HookEvent, HookKey, InputHookGuard, MonitorInfo, PhysicalRect, ScreenRecorder,
};
use crate::state::state;
use crate::{editor, events, imaging, library, wm};
use stitch::{Motion, Stitcher};

pub const PREVIEW_ID: &str = "longshot-preview";
/// 当前画面内容区的缩略图：还没并入的那段先用它在预览条上顶着
pub const LIVE_ID: &str = "longshot-live";
/// 预览条宽度（逻辑像素）
const PREVIEW_WIDTH: f64 = 180.0;

#[derive(Default)]
pub struct LongshotState {
    active: Mutex<Option<Active>>,
}

impl LongshotState {
    pub fn is_active(&self) -> bool {
        self.active.lock().is_some()
    }

    /// 长截图在进行、采集线程却超过 `max` 没动（系统抓屏卡住不返回之类）
    pub fn stalled(&self, max: Duration) -> bool {
        self.active
            .lock()
            .as_ref()
            .is_some_and(|a| a.beat.elapsed() >= max)
    }

    /// 采集线程报个平安
    fn beat(&self) {
        if let Some(a) = self.active.lock().as_mut() {
            a.beat = Instant::now();
        }
    }
}

struct Active {
    session_id: u64,
    monitor: MonitorInfo,
    local: PhysicalRect,
    stitcher: Stitcher,
    dir: PathBuf,
    next_index: usize,
    thumbs: std::collections::HashMap<usize, RgbaImage>,
    thumb_scale: f64,
    /// 最近跟踪上、还没存盘的那一帧：拼接器之后说要留（`Fed::keep_prev`）才存
    held: Option<(usize, RgbaImage)>,
    /// 连续几轮滚动都是跟丢收场
    failures: u32,
    /// 连续几轮滚轮后画面都没动（无限滚动的页面在加载下一批时也会这样）
    still: u32,
    preview_version: u64,
    /// 上一次报给界面的伸出量（缩略图像素），没变就不再报
    live_sent: (u32, u32),
    live_version: u64,
    max_height: u32,
    /// 可点击的界面区域（屏幕物理坐标）
    regions: Vec<PhysicalRect>,
    interactive: bool,
    /// 遮罩现在能不能被抓屏看到（远程控制、屏幕共享的对面才看得到提示条和预览）。
    /// 提示条、预览都在选区外面时才放开，压进选区就排除，免得被拼进长图
    capturable: bool,
    /// 被滚动的目标窗口：点过提示条按钮（焦点跑到遮罩上）之后要把焦点还给它
    target: Option<crate::platform::WindowHandle>,
    /// 截图时前台程序名（只采到一帧、按普通截图出图时记进截图库）
    source_app: Option<String>,
    /// 采集线程最近一次跑过一圈的时刻（见 `LongshotState::stalled`）
    beat: Instant,
    /// 自动滚动开着（含等着开始的那一会儿）。按钮、用户打断、到底都改这个，采集线程据此开停
    auto_on: bool,
    /// 新的开始请求，采集线程取走后开始一轮自动滚动
    auto_request: Option<AutoRequest>,
    _hook: InputHookGuard,
}

struct AutoRequest {
    /// 等多久再滚第一步
    delay: Duration,
    /// 没有权限时弹系统的授权引导（用户点按钮开的才弹，设置里自动开的不每次都弹）
    prompt: bool,
}

/// 自动滚动开了 / 停了，报给界面。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoEvent {
    pub running: bool,
    /// 开了但还要等这么久才滚第一步（毫秒）
    pub delay_ms: u64,
    /// 停下的原因：user | bottom | noeffect | lost | full | permission | error
    pub reason: Option<&'static str>,
}

/// 设置里开了自动滚动：进入长截图后先等这么久再滚，让用户看清选区、来得及按空格取消
const AUTO_START_DELAY: Duration = Duration::from_millis(1200);
/// 点按钮开的：稍等一下（鼠标还停在按钮上的话一直等到它移开，见 `worker`）
const AUTO_BUTTON_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LongshotStateEvent {
    pub active: bool,
    pub monitor_id: u64,
    /// 本屏局部物理坐标
    pub rect: PhysicalRect,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// 第一帧算 1，之后每轮带来新内容的滚动加 1（一轮 = 一个撤销点）
    pub frames: usize,
    pub width: u32,
    pub height: u32,
    /// first | added | revisited | bottom | failed | toolong | undone
    /// （added / failed 在一轮滚动途中也会发）
    pub status: &'static str,
    pub failures: u32,
    pub preview_version: u64,
    /// 最近接缝在预览图里的 y（预览像素）
    pub seam: Option<f64>,
    /// 最近一次是拼在长图最前面（往上滚）：预览条底边不动、往上长
    pub up: bool,
    /// 固定头部、尾部在预览图里的高度（预览像素）：往上伸出的部分插在头部下面，往下的插在尾部上面
    pub header: f64,
    pub footer: f64,
}

/// 逐帧报的"视口伸出长图多少"（还没并入的部分）。界面据此连续地把预览条长出去，
/// 伸出的那段用 `LIVE_ID` 这张当前画面的缩略图顶着；真正并入后由 `Progress` 接手。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    /// 基于哪一版预览图算的：和界面上显示的预览图版本不一致时界面不用
    pub preview_version: u64,
    pub live_version: u64,
    /// 伸出顶部、底部的高度（预览像素）
    pub up: f64,
    pub down: f64,
}

pub fn start(
    app: &AppHandle,
    session: Arc<Session>,
    monitor: MonitorInfo,
    global: PhysicalRect,
) -> AppResult<()> {
    let st = state(app);
    if st.longshot.is_active() {
        return Err(AppError::msg("长截图已在进行中"));
    }
    let local = PhysicalRect::new(
        global.x - monitor.bounds.x,
        global.y - monitor.bounds.y,
        global.width,
        global.height,
    );
    if local.width < 40 || local.height < 80 {
        return Err(AppError::msg("区域太小，无法长截图"));
    }
    let dir = st.paths.temp().join(format!("longshot-{}", session.id));
    std::fs::create_dir_all(&dir)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let hook = platform::install_input_hook(tx)?;
    let settings = st.settings.read().longshot.clone();
    let thumb_scale = (PREVIEW_WIDTH * monitor.scale_factor) / f64::from(local.width);
    // 选区中心的屏幕点：进入采集态后，鼠标穿透的遮罩下面那个窗口就是要滚动的目标
    let (cx, cy) = (
        global.x + global.width as i32 / 2,
        global.y + global.height as i32 / 2,
    );
    let fallback = session.previous;
    *st.longshot.active.lock() = Some(Active {
        session_id: session.id,
        monitor: monitor.clone(),
        local,
        stitcher: Stitcher::new(),
        dir,
        next_index: 0,
        thumbs: Default::default(),
        thumb_scale: thumb_scale.min(1.0),
        held: None,
        failures: 0,
        still: 0,
        preview_version: 0,
        live_sent: (0, 0),
        live_version: 0,
        max_height: settings.max_height,
        regions: Vec::new(),
        capturable: false,
        interactive: false,
        target: None,
        source_app: session.source_app.clone(),
        beat: Instant::now(),
        auto_on: settings.auto_scroll,
        auto_request: settings.auto_scroll.then_some(AutoRequest {
            delay: AUTO_START_DELAY,
            prompt: false,
        }),
        _hook: hook,
    });
    tracing::info!(session = session.id, ?local, "长截图开始");
    // 后面哪一步没成（采集线程没起来），心跳就不会动，由它收掉
    capture::session_watch::start(app);

    let ui_app = app.clone();
    let event = LongshotStateEvent {
        active: true,
        monitor_id: monitor.id.0,
        rect: local,
    };
    app.run_on_main_thread(move || {
        // 底图藏起来，露出真实桌面让用户滚动；遮罩全部鼠标穿透
        platform::backdrop::hide_all();
        overlay::for_each(&ui_app, |w| {
            let _ = w.set_ignore_cursor_events(true);
            // 先排除：提示条、预览条不能被拍进长图。页面报上来的界面区域都在选区外面时
            // 再放开（`set_regions`），远程那边才看得到
            platform::set_overlay_capturable(w, false);
        });
        let _ = ui_app.emit(events::LONGSHOT_STATE, event);
        // 焦点必须交给被滚动的窗口：遮罩虽然鼠标穿透了，但还握着键盘焦点的话，"滚动非活动
        // 窗口"关闭的系统上滚轮会发给遮罩，页面纹丝不动。Enter/Esc/Backspace 由全局钩子
        // 截获，遮罩用不着焦点。目标用 WindowFromPoint 现取（遮罩此时已穿透、底图已隐藏），
        // 这样选区落在 DATO OCR 自己的窗口上也能找对。
        let target = platform::window_at(cx, cy).or(fallback);
        if let Some(target) = target {
            if let Err(err) = platform::route_scroll_to(target) {
                tracing::debug!("长截图：把焦点交给目标窗口失败：{err}");
            }
        }
        if let Some(active) = state(&ui_app).longshot.active.lock().as_mut() {
            active.target = target;
        }
    })?;

    let worker_app = app.clone();
    let quiet = Duration::from_millis(settings.scroll_debounce_ms);
    let speed = auto::Speed::parse(&settings.auto_scroll_speed);
    std::thread::Builder::new()
        .name("longshot".into())
        .spawn(move || worker(worker_app, rx, quiet, speed))?;
    Ok(())
}

/// 收尾时最多补拍几次。很多控件（浏览器、RichEdit、WinUI）是平滑滚动，滚轮事件停了
/// 画面还在动；补拍到画面不再变化为止，最后一屏才不会漏。
const MAX_SETTLE_STEPS: u8 = 8;
/// 一轮滚动里等下一帧画面最多等多久
const FRAME_WAIT: Duration = Duration::from_millis(30);
/// macOS 的连续抓屏是"等一会儿再抓一张"，抓一张本身就要 20～30ms：固定先等 FRAME_WAIT 的话
/// 一帧要 60ms（实测一秒 16 帧，每帧页面滚了半屏，预览条一跳一跳的）。改成按节拍只等剩下的时间。
#[cfg(target_os = "macos")]
const FRAME_PERIOD: Duration = Duration::from_millis(16);
/// 滚轮停了这么久画面还在变（视频、动图），就不等它停了
const ROUND_CAP: Duration = Duration::from_millis(1500);
/// 一轮滚动途中多久刷新一次预览条
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

#[derive(PartialEq)]
enum Flow {
    Continue,
    Stop,
}

fn worker(app: AppHandle, rx: Receiver<HookEvent>, quiet: Duration, speed: auto::Speed) {
    // 等底图隐藏、遮罩换好界面再拍第一帧
    std::thread::sleep(Duration::from_millis(180));
    if let Some(frame) = grab(&app) {
        feed(&app, frame, true);
    }
    emit_progress(&app, "first");
    // 连续抓屏的会话一进来就开好：等第一下滚轮再开的话，开的那一百来毫秒里页面已经滚走了，
    // 用力一拨就直接跟丢
    let recorder = start_recorder(&app);
    let mut run: Option<AutoRun> = None;
    loop {
        if !state(&app).longshot.is_active() {
            break;
        }
        state(&app).longshot.beat();
        sync_auto(&app, &mut run, speed);
        let mut timeout = Duration::from_millis(250);
        if let Some(r) = run.as_mut() {
            let now = Instant::now();
            if now < r.next_at {
                timeout = (r.next_at - now).min(Duration::from_millis(100));
            } else if pointer_on_ui(&app) {
                // 鼠标在提示条 / 预览条上时遮罩不穿透，滚轮会落在遮罩上：等它移开
                timeout = Duration::from_millis(50);
            } else {
                if auto_step(&app, &rx, recorder.as_ref(), r) == Flow::Stop {
                    break;
                }
                continue;
            }
        }
        match rx.recv_timeout(timeout) {
            // 自动滚动自己发的，那一步的 `round` 已经收过了；晚到的不用管
            Ok(HookEvent::Wheel { injected: true, .. }) => {}
            Ok(HookEvent::Wheel { .. }) => {
                // 用户自己滚了：自动滚动（包括还在等着开始的）让位
                stop_auto(&app, "user");
                if round(&app, &rx, recorder.as_ref(), quiet, false).flow == Flow::Stop {
                    break;
                }
            }
            Ok(event) => {
                if handle(&app, event) == Flow::Stop {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // 钩子卸载时也会复位；这里先放掉，免得收尾那一会儿空格还被吞
    platform::set_longshot_space_capture(false);
}

/// 采集线程手里的一轮自动滚动。
struct AutoRun {
    planner: auto::Planner,
    speed: auto::Speed,
    /// 到这个时刻再滚下一步
    next_at: Instant,
    /// 选区中心、选区（屏幕物理坐标）：滚轮发到这里
    at: (i32, i32),
    region: PhysicalRect,
    /// 已经滚过几步（第一步时再报一次"在滚"，界面晚挂上也能收到）
    steps: u32,
}

/// 界面点了自动滚动的开始 / 暂停。
pub fn set_auto(app: &AppHandle, on: bool) {
    if !on {
        stop_auto(app, "user");
        return;
    }
    let st = state(app);
    let mut guard = st.longshot.active.lock();
    let Some(a) = guard.as_mut() else { return };
    if a.auto_on && a.auto_request.is_none() {
        // 已经在滚了
        return;
    }
    a.auto_on = true;
    a.auto_request = Some(AutoRequest {
        delay: AUTO_BUTTON_DELAY,
        prompt: true,
    });
}

/// 停下自动滚动（用户打断、到底、跟丢……）。没开着就什么都不做。
fn stop_auto(app: &AppHandle, reason: &'static str) {
    let was = {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else { return };
        a.auto_request = None;
        std::mem::replace(&mut a.auto_on, false)
    };
    if was {
        platform::set_longshot_space_capture(false);
        tracing::info!(reason, "长截图：自动滚动停了");
        let _ = app.emit(
            events::LONGSHOT_AUTO,
            AutoEvent {
                running: false,
                delay_ms: 0,
                reason: Some(reason),
            },
        );
    }
}

fn auto_running(app: &AppHandle) -> bool {
    state(app)
        .longshot
        .active
        .lock()
        .as_ref()
        .is_some_and(|a| a.auto_on)
}

fn pointer_on_ui(app: &AppHandle) -> bool {
    state(app)
        .longshot
        .active
        .lock()
        .as_ref()
        .is_some_and(|a| a.interactive)
}

/// 把 `Active` 上的开关同步到采集线程手里的 `AutoRun`：关了就扔掉，有新请求就开一轮。
fn sync_auto(app: &AppHandle, run: &mut Option<AutoRun>, speed: auto::Speed) {
    let (on, request, region, content, scale) = {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else {
            *run = None;
            return;
        };
        let region = PhysicalRect::new(
            a.monitor.bounds.x + a.local.x,
            a.monitor.bounds.y + a.local.y,
            a.local.width,
            a.local.height,
        );
        let (on, request) = (a.auto_on, a.auto_request.take());
        (on, request, region, a.stitcher.content_height(), a.monitor.scale_factor)
    };
    if !on {
        *run = None;
        return;
    }
    let Some(request) = request else { return };
    // 权限查询不握锁（macOS 弹授权引导要跨进程）
    if !platform::can_synthesize_scroll(request.prompt) {
        tracing::info!("长截图：没有发合成滚轮的权限，保持手动滚动");
        stop_auto(app, "permission");
        *run = None;
        return;
    }
    let content = if content == 0 { region.height } else { content };
    *run = Some(AutoRun {
        planner: auto::Planner::new(content, speed, platform::SCROLL_UNIT, scale),
        speed,
        next_at: Instant::now() + request.delay,
        at: (
            region.x + region.width as i32 / 2,
            region.y + region.height as i32 / 2,
        ),
        region,
        steps: 0,
    });
    platform::set_longshot_space_capture(true);
    tracing::info!(?speed, delay_ms = request.delay.as_millis() as u64, "长截图：自动滚动开始");
    let _ = app.emit(
        events::LONGSHOT_AUTO,
        AutoEvent {
            running: true,
            delay_ms: request.delay.as_millis() as u64,
            reason: None,
        },
    );
}

/// 视口位置、长图高、内容区高
fn view(app: &AppHandle) -> Option<(i64, u32, u32)> {
    let st = state(app);
    let guard = st.longshot.active.lock();
    let a = guard.as_ref()?;
    Some((
        a.stitcher.view_top(),
        a.stitcher.total_height(),
        a.stitcher.content_height(),
    ))
}

/// 自动滚动的一步：发滚轮 → 和手动一样连续拍到画面停稳 → 看滚了多少，定下一步。
fn auto_step(
    app: &AppHandle,
    rx: &Receiver<HookEvent>,
    recorder: Option<&ScreenRecorder>,
    run: &mut AutoRun,
) -> Flow {
    let Some((top0, total0, content)) = view(app) else {
        return Flow::Stop;
    };
    if content > 0 {
        run.planner.set_content(content);
    }
    if run.steps == 0 {
        let _ = app.emit(
            events::LONGSHOT_AUTO,
            AutoEvent {
                running: true,
                delay_ms: 0,
                reason: None,
            },
        );
    }
    run.steps += 1;
    let delta = run.planner.next_delta();
    // 发滚轮不能握着 `active` 锁：Windows 上要投递输入、可能挪一下指针
    if let Err(err) = platform::synthesize_scroll(run.at, run.region, delta) {
        tracing::warn!("长截图：自动滚动发滚轮失败：{err}");
        stop_auto(app, "error");
        return Flow::Continue;
    }
    let end = round(app, rx, recorder, run.speed.settle(), true);
    if end.flow == Flow::Stop {
        return Flow::Stop;
    }
    if !auto_running(app) {
        // 途中被用户打断了，这一轮已经按手动收尾
        return Flow::Continue;
    }
    let Some((top1, total1, _)) = view(app) else {
        return Flow::Stop;
    };
    let outcome = auto::Outcome {
        moved: top1 - top0,
        grew: total1 > total0,
        lost: end.lost,
        full: end.full,
    };
    let verdict = run.planner.observe(outcome);
    tracing::debug!(delta, ?outcome, ?verdict, "长截图：自动滚动一步");
    match verdict {
        auto::Verdict::Continue(pause) => run.next_at = Instant::now() + pause,
        auto::Verdict::Stop(reason) => stop_auto(app, reason.as_str()),
    }
    Flow::Continue
}

fn start_recorder(app: &AppHandle) -> Option<ScreenRecorder> {
    let (monitor, local) = {
        let st = state(app);
        let guard = st.longshot.active.lock();
        let a = guard.as_ref()?;
        (a.monitor.id, a.local)
    };
    ScreenRecorder::start(monitor, local)
        // 开不了就一张一张抓，慢一些（滚快了容易跟丢），但能用
        .inspect_err(|err| tracing::warn!("长截图：连续抓屏开不了，改成逐张抓：{err}"))
        .ok()
}

/// 滚轮以外的钩子事件。
fn handle(app: &AppHandle, event: HookEvent) -> Flow {
    match event {
        HookEvent::Wheel { .. } => {}
        HookEvent::MouseMove { x, y } => update_interactive(app, x, y),
        HookEvent::Key(HookKey::Enter) => {
            let app = app.clone();
            std::thread::spawn(move || finish(&app));
            return Flow::Stop;
        }
        HookEvent::Key(HookKey::Escape) => {
            abort(app);
            return Flow::Stop;
        }
        HookEvent::Key(HookKey::Backspace) => {
            stop_auto(app, "user");
            undo(app);
        }
        // 空格是自动滚动的暂停键；其他任意键也让自动滚动停下（键本身照常交给页面）
        HookEvent::Key(HookKey::Space | HookKey::Other) => stop_auto(app, "user"),
        HookEvent::MouseDown { x, y } => {
            // 点提示条、预览条上的按钮不算（暂停按钮自己会关）；点到别处就停
            if !on_ui(app, x, y) {
                stop_auto(app, "user");
            }
        }
    }
    Flow::Continue
}

fn on_ui(app: &AppHandle, x: i32, y: i32) -> bool {
    state(app)
        .longshot
        .active
        .lock()
        .as_ref()
        .is_some_and(|a| a.regions.iter().any(|r| r.contains_point(x, y)))
}

/// 一轮滚动里发生过什么。
#[derive(Default)]
struct Round {
    moved: bool,
    grew: bool,
    /// 最近一帧没对上
    lost: bool,
}

impl Round {
    fn note(&mut self, fed: Option<Fed>) {
        let Some(fed) = fed else { return };
        match fed.motion {
            Motion::First => {}
            Motion::Moved => {
                self.moved = true;
                self.lost = false;
            }
            Motion::Still => self.lost = false,
            Motion::Lost => self.lost = true,
        }
        self.grew |= fed.stored;
    }
}

/// 一轮滚动收尾时的样子（自动滚动据此定下一步）。
struct RoundEnd {
    flow: Flow,
    /// 停下时最后一帧没对上
    lost: bool,
    /// 长图到了高度上限
    full: bool,
}

impl RoundEnd {
    fn stop() -> Self {
        Self {
            flow: Flow::Stop,
            lost: false,
            full: false,
        }
    }
}

/// 一轮滚动：从第一下滚轮开始连续拍，拍到滚轮停了、画面也停了为止。整轮算一个撤销点。
/// `auto`：这一轮是自动滚动的一步 —— 画面没动时不在这里报"到底"，由自动滚动自己确认。
fn round(
    app: &AppHandle,
    rx: &Receiver<HookEvent>,
    recorder: Option<&ScreenRecorder>,
    quiet: Duration,
    auto: bool,
) -> RoundEnd {
    {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else {
            return RoundEnd::stop();
        };
        a.stitcher.checkpoint();
    }
    let started = Instant::now();
    let (mut frames, mut lost_frames, mut first_lost) = (0u32, 0u32, None);
    let (mut t_wait, mut t_feed, mut t_emit) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    let mut seen = Round::default();
    let mut last_wheel = Instant::now();
    let mut last_motion = Instant::now();
    let mut last_emit = Instant::now();
    let mut dirty = false;
    #[cfg(target_os = "macos")]
    let mut last_grab = Instant::now();
    loop {
        let mut stored_now = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                HookEvent::Wheel { injected, .. } => {
                    if !injected {
                        // 用户自己滚了：自动滚动停下，这一轮接着按手动拍
                        stop_auto(app, "user");
                    }
                    last_wheel = Instant::now();
                }
                other => {
                    if handle(app, other) == Flow::Stop {
                        return RoundEnd::stop();
                    }
                }
            }
        }
        if !state(app).longshot.is_active() {
            return RoundEnd::stop();
        }
        state(app).longshot.beat();
        let t0 = Instant::now();
        #[cfg(target_os = "macos")]
        let wait = {
            let wait = FRAME_PERIOD.saturating_sub(last_grab.elapsed());
            // 等完就开始抓：节拍从抓的那一刻算
            last_grab = Instant::now() + wait;
            wait
        };
        #[cfg(not(target_os = "macos"))]
        let wait = FRAME_WAIT;
        // 连续抓屏抓不下去了（显示器拔掉、显卡设备丢了）：和开不了时一样，一张一张抓
        let frame = match recorder.filter(|r| !r.lost()) {
            Some(r) => r.next(wait),
            None => {
                std::thread::sleep(FRAME_WAIT);
                grab(app)
            }
        };
        t_wait += t0.elapsed();
        if let Some(frame) = frame {
            let t0 = Instant::now();
            let fed = feed(app, frame, false);
            t_feed += t0.elapsed();
            if fed.is_some_and(|f| f.motion != Motion::Still) {
                last_motion = Instant::now();
            }
            frames += 1;
            if fed.is_some_and(|f| f.motion == Motion::Lost) {
                lost_frames += 1;
                first_lost.get_or_insert((frames, started.elapsed().as_millis() as u64));
            }
            let was_lost = seen.lost;
            seen.note(fed);
            stored_now = fed.is_some_and(|f| f.stored);
            dirty |= stored_now || seen.lost != was_lost;
        }
        // 长图变了马上报（预览条的逐帧伸长要接着新预览图算，晚了会顿一下）；只是跟丢状态变了才节流
        if dirty && (stored_now || last_emit.elapsed() >= PROGRESS_EVERY) {
            let t0 = Instant::now();
            emit_progress(app, if seen.lost { "failed" } else { "added" });
            t_emit += t0.elapsed();
            last_emit = Instant::now();
            dirty = false;
        }
        let wheel_idle = last_wheel.elapsed();
        if wheel_idle >= ROUND_CAP || (wheel_idle >= quiet && last_motion.elapsed() >= quiet) {
            break;
        }
    }
    // 画面停了：按现在的样子补一帧。连续抓屏给的帧可能慢半拍，这里单独抓一张最新的；
    // 途中并入的画面里没加载出来的图，也靠这一帧换成加载好的
    if let Some(frame) = grab(app) {
        seen.note(feed(app, frame, true));
    }
    // 途中被用户打断的话按手动这一轮的规矩收尾（先查好，下面握着锁不能再查）
    let auto = auto && auto_running(app);
    let (status, full) = {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else {
            return RoundEnd::stop();
        };
        tracing::info!(
            frames,
            ms = started.elapsed().as_millis() as u64,
            lost_frames,
            ?first_lost,
            wait_ms = t_wait.as_millis() as u64,
            feed_ms = t_feed.as_millis() as u64,
            emit_ms = t_emit.as_millis() as u64,
            recorder = recorder.is_some(),
            max_step = a.stitcher.max_step,
            content = a.local.height,
            height = a.stitcher.total_height(),
            ended_lost = seen.lost,
            "长截图：一轮滚动结束"
        );
        let full = a.stitcher.total_height() >= a.max_height;
        let status = if full {
            Some("toolong")
        } else if seen.lost {
            a.failures += 1;
            Some("failed")
        } else if seen.moved {
            a.failures = 0;
            a.still = 0;
            Some(if seen.grew { "added" } else { "revisited" })
        } else if auto {
            // 自动滚动这一步没滚动：是不是到底由 `auto::Planner` 多看几步再定
            None
        } else {
            // 一轮没动可能只是页面在加载下一批内容，连续两轮才提示"到底了"
            a.still += 1;
            (a.still >= 2).then_some("bottom")
        };
        (status, full)
    };
    if let Some(status) = status {
        emit_progress(app, status);
    }
    RoundEnd {
        flow: Flow::Continue,
        lost: seen.lost,
        full,
    }
}

fn update_interactive(app: &AppHandle, x: i32, y: i32) {
    // 要用的先拷出来、放了锁再动窗口：`route_scroll_to` 要跨进程发消息、等前台切换，
    // 握着锁做的话拼接线程（`feed`）和界面命令都得陪着等
    let (inside, monitor, target) = {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(active) = guard.as_mut() else { return };
        let inside = active.regions.iter().any(|r| r.contains_point(x, y));
        if inside == active.interactive {
            return;
        }
        active.interactive = inside;
        (inside, active.monitor.id, active.target)
    };
    let label = overlay::label_for(monitor);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.set_ignore_cursor_events(!inside);
    }
    // 离开按钮区域时把焦点还给被滚动的窗口（点过按钮后焦点会落在遮罩上）
    if !inside {
        if let Some(target) = target {
            let _ = platform::route_scroll_to(target);
        }
    }
}

pub fn set_regions(app: &AppHandle, regions: Vec<PhysicalRect>) {
    let st = state(app);
    let changed = {
        let mut guard = st.longshot.active.lock();
        let Some(active) = guard.as_mut() else { return };
        // 选区四周留几个像素：选区框画在外面紧挨着，提示条、预览贴得太近也算压进来
        let capturable = clear_of(active.local, &regions, 4);
        let origin = active.monitor.bounds;
        active.regions = regions
            .into_iter()
            .map(|r| PhysicalRect::new(r.x + origin.x, r.y + origin.y, r.width, r.height))
            .collect();
        (capturable != active.capturable).then(|| {
            active.capturable = capturable;
            capturable
        })
    };
    if let Some(on) = changed {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            overlay::for_each(&ui, |w| platform::set_overlay_capturable(w, on));
        });
    }
}

/// 界面区域（遮罩坐标）都不碰选区四周 `margin` 像素以内
fn clear_of(sel: PhysicalRect, regions: &[PhysicalRect], margin: i32) -> bool {
    let (l, t) = (sel.x - margin, sel.y - margin);
    let (r, b) = (sel.right() + margin, sel.bottom() + margin);
    regions
        .iter()
        .all(|u| u.right() <= l || u.x >= r || u.bottom() <= t || u.y >= b)
}

fn frame_path(dir: &std::path::Path, index: usize) -> PathBuf {
    dir.join(format!("{index}.rgba"))
}

/// 单独抓一张选区当前的画面。
fn grab(app: &AppHandle) -> Option<RgbaImage> {
    let (monitor, local) = {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let a = guard.as_mut()?;
        // 收尾补拍（`finish`）时采集线程已经停了，心跳靠这里
        a.beat = Instant::now();
        (a.monitor.id, a.local)
    };
    platform::capture_monitor(monitor)
        .and_then(|img| imaging::crop_opaque(&img, local))
        .inspect_err(|err| tracing::warn!("长截图抓帧失败：{err}"))
        .ok()
}

#[derive(Clone, Copy)]
struct Fed {
    motion: Motion,
    /// 长图用上了新的帧（预览要刷新）
    stored: bool,
}

/// 把一帧画面交给拼接器，并把它说要留的帧存下来。会话已结束或长图已到上限时返回 None。
/// `settled`：画面已经停稳（见 `Stitcher::feed`）。
fn feed(app: &AppHandle, frame: RgbaImage, settled: bool) -> Option<Fed> {
    let st = state(app);
    let mut guard = st.longshot.active.lock();
    let a = guard.as_mut()?;
    if a.stitcher.total_height() >= a.max_height {
        return None;
    }
    let index = a.next_index;
    a.next_index += 1;
    let fed = a.stitcher.feed(&frame, index, settled);
    let mut stored = false;
    if fed.keep || fed.keep_prev.is_some() {
        // 长图变了：预览图要重做，伸出量从新预览图重新算起
        a.live_sent = (0, 0);
    }
    let held = a.held.take();
    if let (Some(wanted), Some((i, image))) = (fed.keep_prev, held.as_ref()) {
        if wanted == *i {
            store(a, wanted, image);
            stored = true;
        }
    }
    if fed.keep {
        store(a, index, &frame);
        stored = true;
    } else if fed.motion == Motion::Lost {
        // 没对上的帧不要；手里那帧还是"最近跟踪上的"，留着
        a.held = held.filter(|(i, _)| fed.keep_prev != Some(*i));
    } else {
        let live = if stored { None } else { live_update(a, &frame) };
        a.held = Some((index, frame));
        drop(guard);
        if let Some((live, thumb)) = live {
            if let Some(thumb) = thumb {
                st.images.put(LIVE_ID, Arc::new(thumb));
            }
            let _ = app.emit(events::LONGSHOT_LIVE, live);
        }
        return Some(Fed {
            motion: fed.motion,
            stored,
        });
    }
    Some(Fed {
        motion: fed.motion,
        stored,
    })
}

/// 视口伸出长图的量变了：把当前画面内容区缩成预览比例放进图片仓库，返回要报给界面的。
/// 并入了的这一帧不报（预览图马上要重做，伸出量对的是新预览图），由紧跟着的 `Progress` 接手。
fn live_update(a: &mut Active, frame: &RgbaImage) -> Option<(Live, Option<RgbaImage>)> {
    let s = a.thumb_scale;
    let (up, down) = a.stitcher.overhang();
    let px = |rows: u32| (f64::from(rows) * s).round() as u32;
    let sent = (px(up), px(down));
    if sent == a.live_sent {
        return None;
    }
    a.live_sent = sent;
    let mut thumb = None;
    if up > 0 || down > 0 {
        let (top, rows) = a.stitcher.content_band();
        let rows = rows.min(frame.height().saturating_sub(top));
        let (tw, th) = (
            ((f64::from(frame.width()) * s).round() as u32).max(1),
            px(rows).max(1),
        );
        // 最近邻缩放：每帧都要做，只求快（缩略图本来就小）
        let band = image::imageops::crop_imm(frame, 0, top, frame.width(), rows);
        thumb = Some(image::imageops::resize(&*band, tw, th, image::imageops::FilterType::Nearest));
    }
    a.live_version += 1;
    let live = Live {
        preview_version: a.preview_version,
        live_version: a.live_version,
        up: f64::from(up) * s,
        down: f64::from(down) * s,
    };
    Some((live, thumb))
}

fn store(a: &mut Active, index: usize, frame: &RgbaImage) {
    if let Err(err) = std::fs::write(frame_path(&a.dir, index), frame.as_raw()) {
        tracing::warn!("保存长截图帧失败：{err}");
    }
    let (tw, th) = (
        ((f64::from(frame.width()) * a.thumb_scale).round() as u32).max(1),
        ((f64::from(frame.height()) * a.thumb_scale).round() as u32).max(1),
    );
    a.thumbs
        .insert(index, image::imageops::thumbnail(frame, tw, th));
}

fn build_preview(a: &Active) -> Option<RgbaImage> {
    let s = a.thumb_scale;
    let (header, footer) = a.stitcher.bands();
    let total = a.stitcher.total_height();
    let width = ((f64::from(a.stitcher.width()) * s).round() as u32).max(1);
    let height = ((f64::from(total) * s).round() as u32).max(1);
    let mut out = RgbaImage::new(width, height);
    let mut cursor = 0u32;
    let paste =
        |out: &mut RgbaImage, thumb: &RgbaImage, src_y: u32, rows: u32, cursor: &mut u32| {
            let ty = ((f64::from(src_y) * s).round() as u32).min(thumb.height());
            let th = ((f64::from(rows) * s).round() as u32).min(thumb.height() - ty);
            if th == 0 {
                return;
            }
            let part =
                image::imageops::crop_imm(thumb, 0, ty, thumb.width().min(width), th).to_image();
            image::imageops::replace(out, &part, 0, i64::from(*cursor));
            *cursor += th;
        };
    let first = a.stitcher.slices().map(|s| s.frame).min()?;
    if header > 0 {
        paste(&mut out, a.thumbs.get(&first)?, 0, header, &mut cursor);
    }
    for slice in a.stitcher.slices() {
        if let Some(t) = a.thumbs.get(&slice.frame) {
            paste(&mut out, t, slice.src_y, slice.height, &mut cursor);
        }
    }
    if footer > 0 {
        let last = a.thumbs.keys().max()?;
        let t = a.thumbs.get(last)?;
        let h = t.height();
        let fy = ((f64::from(footer) * s).round() as u32).min(h);
        let part = image::imageops::crop_imm(t, 0, h - fy, t.width(), fy).to_image();
        image::imageops::replace(
            &mut out,
            &part,
            0,
            i64::from(cursor.min(height.saturating_sub(fy))),
        );
    }
    Some(out)
}

fn emit_progress(app: &AppHandle, status: &'static str) {
    let st = state(app);
    let progress = {
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else { return };
        if let Some(preview) = build_preview(a) {
            st.images.put(PREVIEW_ID, Arc::new(preview));
            a.preview_version += 1;
        }
        Progress {
            frames: a.stitcher.frame_count(),
            width: a.stitcher.width(),
            height: a.stitcher.total_height(),
            status,
            failures: a.failures,
            preview_version: a.preview_version,
            seam: a.stitcher.last_seam.map(|y| f64::from(y) * a.thumb_scale),
            up: a.stitcher.grew_up,
            header: f64::from(a.stitcher.bands().0) * a.thumb_scale,
            footer: f64::from(a.stitcher.bands().1) * a.thumb_scale,
        }
    };
    let _ = app.emit(events::LONGSHOT_PROGRESS, progress);
}

pub fn undo(app: &AppHandle) {
    {
        let st = state(app);
        let mut guard = st.longshot.active.lock();
        let Some(a) = guard.as_mut() else { return };
        if !a.stitcher.can_undo() {
            return;
        }
        a.stitcher.undo();
        a.held = None;
    }
    emit_progress(app, "undone");
}

fn take(app: &AppHandle) -> Option<Active> {
    let st = state(app);
    let active = st.longshot.active.lock().take();
    st.images.remove(PREVIEW_ID);
    st.images.remove(LIVE_ID);
    active
}

pub fn abort(app: &AppHandle) {
    let Some(active) = take(app) else { return };
    let _ = std::fs::remove_dir_all(&active.dir);
    let session = active.session_id;
    drop(active);
    stop_ui(app);
    capture::end_session(app, session, true);
}

fn stop_ui(app: &AppHandle) {
    let _ = app.emit(
        events::LONGSHOT_STATE,
        LongshotStateEvent {
            active: false,
            monitor_id: 0,
            rect: PhysicalRect::default(),
        },
    );
}

pub fn finish(app: &AppHandle) {
    // 收尾前按当前画面补拍，直到画面停稳：用户滚完立刻按 Enter 时，平滑滚动可能还在动，
    // 最后一屏还没被拍到
    for _ in 0..MAX_SETTLE_STEPS {
        let moved = grab(app)
            .and_then(|frame| feed(app, frame, true))
            .is_some_and(|fed| fed.motion == Motion::Moved);
        if !moved {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    let Some(active) = take(app) else { return };
    let session = active.session_id;
    let (w, h) = (active.local.width, active.local.height);
    let dir = active.dir.clone();
    let single = active.stitcher.frame_count() == 1;
    let (scale, source_app) = (active.monitor.scale_factor, active.source_app.clone());
    let composed = active.stitcher.compose(|i| {
        let bytes = std::fs::read(frame_path(&dir, i)).ok()?;
        RgbaImage::from_raw(w, h, bytes)
    });
    drop(active);
    let _ = std::fs::remove_dir_all(&dir);
    stop_ui(app);
    // 在编辑窗口里点「完成」以后，焦点还给截图前的程序
    let previous = state(app)
        .capture
        .current()
        .filter(|s| s.id == session)
        .and_then(|s| s.focus_back());
    capture::end_session(app, session, false);

    let Some(image) = composed else {
        wm::toast(app, "error", "还没有采集内容");
        return;
    };
    tracing::info!(width = image.width(), height = image.height(), "长截图完成");
    if single {
        // 只采到一帧（没滚动就按了 Enter）：等同普通截图，直接复制出图（规格 03 §6）
        let result = capture::perform(
            app,
            capture::FinishAction::Copy,
            Arc::new(image),
            scale,
            Some(scale),
            source_app,
            false,
            None,
            None,
        );
        if let Err(err) = result {
            wm::toast(app, "error", err.to_string());
        }
        return;
    }
    // 长图可能有几百 MB：写剪贴板、入库、编辑窗口共用一份，以前三份同时在内存里
    // 截完就已经在剪贴板里了，不用再到编辑窗口里点一次复制（要标注的话标完再复制会盖掉这一份）
    // 写剪贴板只借用图片：把图放进去、写完再原样拿回来，不另外复制一份
    let payload = platform::ClipboardPayload::Image { image, png: None, scale };
    let copied = platform::clipboard_write(&payload);
    // 上面刚放进去的就是图片，走不到 else
    let platform::ClipboardPayload::Image { image, .. } = payload else {
        return;
    };
    let image = Arc::new(image);
    let to_library = state(app).settings.read().capture.save_to_library;
    // 先开编辑窗口让用户看到图，再入库（长图编码 PNG 要一会儿）
    let source = editor::Source {
        focus_back: previous,
        ..editor::Source::shot(None, scale)
    };
    match editor::open_shared(app, image.clone(), source) {
        Ok(doc_id) => {
            match copied {
                Ok(()) => wm::toast(app, "success", "长图已复制到剪贴板"),
                Err(err) => tracing::warn!("长图复制到剪贴板失败：{err}"),
            }
            if to_library {
                if let Ok(id) = library::add(app, &image, "longshot", None, false, scale) {
                    editor::attach_screenshot(&doc_id, id);
                }
            }
        }
        Err(err) => wm::toast(app, "error", format!("打开长图失败：{err}")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ui_clear_of_selection() {
        use crate::platform::PhysicalRect;
        let sel = PhysicalRect::new(100, 100, 200, 200);
        let r = |x, y, w, h| PhysicalRect::new(x, y, w, h);
        assert!(super::clear_of(sel, &[], 4));
        // 选区右边外面
        assert!(super::clear_of(sel, &[r(310, 100, 50, 50)], 4));
        // 贴得太近
        assert!(!super::clear_of(sel, &[r(302, 100, 50, 50)], 4));
        // 压进选区
        assert!(!super::clear_of(sel, &[r(250, 120, 80, 40)], 4));
        // 在下面但横向错开也不算
        assert!(super::clear_of(sel, &[r(0, 400, 50, 50)], 4));
    }

    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use super::stitch::{Motion, Stitcher};
    use crate::imaging;
    use crate::platform::{self, PhysicalRect, ScreenRecorder};

    /// 真机烟雾测试：连续抓屏 + 拼接，不经过界面。先开一个能滚的窗口（`scripts/test/scrollwin.ps1`），
    /// 跑起来后在选区里一口气往下滚。打印每帧耗时、跟丢几次、存了几帧，长图存成 PNG 人眼看：
    /// `CHENOCR_SMOKE_RECT=x,y,w,h CHENOCR_SMOKE_OUT=路径 cargo test --profile perf -- --ignored smoke_continuous --nocapture`
    /// （选区是主屏内的物理像素；`CHENOCR_SMOKE_SECS` 默认 6 秒）
    #[test]
    #[ignore]
    fn smoke_continuous() {
        platform::init_process();
        let rect: Vec<i32> = std::env::var("CHENOCR_SMOKE_RECT")
            .unwrap()
            .split(',')
            .map(|v| v.trim().parse().unwrap())
            .collect();
        let local = PhysicalRect::new(rect[0], rect[1], rect[2] as u32, rect[3] as u32);
        let secs = std::env::var("CHENOCR_SMOKE_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(6);
        let monitor = platform::list_monitors().unwrap().remove(0);
        let grab = || {
            let full = platform::capture_monitor(monitor.id).unwrap();
            imaging::crop_opaque(&full, local).unwrap()
        };

        let mut stitcher = Stitcher::new();
        let mut kept = HashMap::new();
        let mut held = None;
        let mut index = 0usize;
        let (mut moved, mut still, mut lost) = (0u32, 0u32, 0u32);
        let mut spent = Duration::ZERO;
        let mut feed = |frame: image::RgbaImage, settled: bool| {
            let started = Instant::now();
            let fed = stitcher.feed(&frame, index, settled);
            spent += started.elapsed();
            match fed.motion {
                Motion::Moved => moved += 1,
                Motion::Still => still += 1,
                Motion::Lost => lost += 1,
                Motion::First => {}
            }
            let prev: Option<(usize, image::RgbaImage)> = held.take();
            if let (Some(want), Some((i, image))) = (fed.keep_prev, prev.as_ref()) {
                assert_eq!(want, *i);
                kept.insert(want, image.clone());
            }
            if fed.keep {
                kept.insert(index, frame);
            } else if fed.motion == Motion::Lost {
                held = prev;
            } else {
                held = Some((index, frame));
            }
            index += 1;
        };

        feed(grab(), true);
        let recorder = ScreenRecorder::start(monitor.id, local).unwrap();
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(secs) {
            if let Some(frame) = recorder.next(super::FRAME_WAIT) {
                feed(frame, false);
            }
        }
        feed(grab(), true);
        let frames = index as u32;
        println!(
            "{frames} 帧（{:.0} 帧/秒），动 {moved} / 没动 {still} / 跟丢 {lost}，存了 {} 帧，拼接每帧 {:.1}ms，长图 {}×{}",
            f64::from(frames) / secs as f64,
            kept.len(),
            spent.as_secs_f64() * 1000.0 / f64::from(frames),
            stitcher.width(),
            stitcher.total_height(),
        );
        let image = stitcher.compose(|i| kept.get(&i).cloned()).unwrap();
        if let Ok(out) = std::env::var("CHENOCR_SMOKE_OUT") {
            image.save(&out).unwrap();
            println!("saved {out}");
        }
    }
}
