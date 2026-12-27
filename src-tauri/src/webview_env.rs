//! 建窗口（网页）失败时自救，Windows 上所有窗口共用一个 WebView2 环境。
//!
//! 用户遇到过的"假死"：截图遮罩、剪贴板面板这些常驻窗口还好好的，但凡要**新建**的窗口全建不出来
//! （日志里每次都是 `failed to create webview ... 0x80010108 被调用的对象已与其客户端断开连接`）——
//! 主窗口、识字窗口、划词翻译面板、提示条都是用到才建、闲置一阵就释放的，于是托盘菜单点了没反应、
//! 划词小圆点点了不出面板，只有不靠网页的托盘右键菜单还能弹出来，只能退出重开。
//!
//! 两层办法：
//! - Windows：Tauri 默认每建一个窗口就重新向 WebView2 要一个"环境"（背后连着同一个浏览器进程）。
//!   这里把第一个窗口的环境记下来，之后建窗口都用它（微软也建议一个程序共用一个环境）；用它建失败了就丢掉，
//!   下次重新要一个。这个错是出在"要环境"还是"建控制器"那一步，报错文字里分不出来（wry 两步的错都包成
//!   同一句），所以每次失败都在日志里记下这次用的是不是共用环境，再出现时好判断共用环境管不管用。
//! - 两个平台：建窗口连着失败（[`FAILS_BEFORE_RESTART`] 次），或者 WebView2 的浏览器进程崩了
//!   （所有窗口的页面都跟着没了），就**待重启**：手上有活（见 [`Busy`]）先不重启，每隔
//!   [`CHECK_EVERY`] 看一次，闲下来再重启；同时弹一个系统原生的对话框（不靠网页）说明情况，
//!   用户可以选"现在就重启"。[`RESTART_GAP`] 里只自动重启一次，重启了还是建不出来就不再重启
//!   （免得反复重启），弹原生对话框请用户手动处理。注销、关机过程中不自动重启。
//!
//! 两种原因的取舍（[`Busy::blocker`]）：
//! - 窗口建不出来：已有窗口的页面都还活着，用户可能正在编辑图片、剪辑录制、看 AI 回答，这些都算忙，
//!   一直等到做完 / 关掉（或者用户在对话框里点了现在重启）。
//! - 浏览器进程崩了：所有页面已经死了，编辑窗口里的标注、AI 回答的显示都救不回来，再等也只是让程序
//!   一直半残（常驻的遮罩、剪贴板面板不会自己重建）。所以只等**后台**还在跑的活（录屏、长截图、编码保存、
//!   批量识字、下载安装、同步、上传）；后台有一份的先存下来：剪辑窗口里没处理的录制按原样保存，
//!   编辑窗口还没入库的底图按设置存进截图库（见 [`rescue`]）。
//!
//! 判断逻辑（[`decide`]、[`Busy::blocker`]、[`age_of`]）不碰系统，Mac 上也能跑单元测试。

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use tauri::{AppHandle, WebviewWindow, WebviewWindowBuilder};

use crate::state::state;

/// 连着几次建窗口失败就重启（中间有一次成功就重新数）
const FAILS_BEFORE_RESTART: u32 = 2;
/// 自动重启过之后，这么久里不再自动重启
const RESTART_GAP: Duration = Duration::from_secs(10 * 60);
/// 待重启时多久看一次闲下来没有
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// 最多等这么久（比如编辑窗口一直开着）；还忙就不等了，留在日志里（对话框里用户随时能点现在重启）
const MAX_WAIT: Duration = Duration::from_secs(2 * 60 * 60);
/// 收到注销 / 关机通知后这么久里不自动重启（注销可能被别的程序拦下取消，过了这段就当没这回事）
const ENDING_HOLD: Duration = Duration::from_secs(5 * 60);
/// 记"上次自动重启"的文件（放在日志目录里），重启后据此弹提示、判断"刚重启过"
const MARKER: &str = "webview-recovered";

static APP: OnceLock<AppHandle> = OnceLock::new();
static FAILS: AtomicU32 = AtomicU32::new(0);

// ───────────────────────── 判断（纯函数） ─────────────────────────

/// 为什么要重启
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// 新窗口连着建不出来（已有窗口的页面还活着）
    WindowsFail,
    /// WebView2 的浏览器进程崩了（所有页面都死了）
    BrowserCrashed,
}

/// 现在手上有哪些活（重启会打断的）
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Busy {
    pub screenshot: bool,
    pub longshot: bool,
    pub recording: bool,
    pub record_prep: bool,
    /// GIF / 视频编码收尾、剪辑导出、保存
    pub encoding: bool,
    pub editor_open: bool,
    /// 剪辑窗口里有还没处理（保存 / 丢掉）的录制
    pub recedit_pending: bool,
    pub ai_answering: bool,
    pub batch: bool,
    pub download: bool,
    pub sync: bool,
    pub upload: bool,
}

impl Busy {
    /// 挡着重启的那件事（给日志和对话框用）；不挡返回 None。
    ///
    /// 浏览器进程崩了时只等后台还在跑的活：截图、录制准备的界面在页面里，页面已死；编辑、剪辑窗口的页面
    /// 也已经死了（能存的先由 [`rescue`] 存下）；AI 回答是往页面里推的，页面没了推了也白推。
    pub fn blocker(&self, cause: Cause) -> Option<&'static str> {
        let crashed = cause == Cause::BrowserCrashed;
        // (在忙, 浏览器崩了时也要等, 说给用户听的)
        let items = [
            (self.recording, true, "正在录屏"),
            (self.longshot, true, "正在长截图"),
            (self.encoding, true, "正在保存录制"),
            (self.batch, true, "正在批量识字"),
            (self.download, true, "正在下载或安装"),
            (self.upload, true, "正在上传"),
            (self.sync, true, "正在同步"),
            (self.screenshot, false, "正在截图"),
            (self.record_prep, false, "正在准备录屏"),
            (self.recedit_pending, false, "剪辑录制窗口开着"),
            (self.editor_open, false, "编辑图片窗口开着"),
            (self.ai_answering, false, "AI 正在回答"),
        ];
        items
            .into_iter()
            .find(|&(on, when_crashed, _)| on && (when_crashed || !crashed))
            .map(|(_, _, what)| what)
    }

    /// 用户点了「重启更新」：手上的活让不让重启。`pins`：屏幕上有贴图（只记在内存里，重启就没了）。
    ///
    /// 和上面那份的差别：这次是用户自己挑的时间，界面也没坏，所以正在干的活一律不打断；
    /// 开着的窗口把会丢什么说清楚，用户点头才继续。新加了「正在进行」的状态，记得这里也要加。
    /// 同步不在这里：一轮很短，调用方等一等就行
    pub fn update_block(&self, pins: bool) -> Option<UpdateBlock> {
        let hard = [
            (self.recording, "正在录屏"),
            (self.longshot, "正在长截图"),
            (self.encoding, "正在保存录制"),
            (self.screenshot, "正在截图"),
            (self.record_prep, "正在准备录屏"),
            (self.batch, "正在批量识字"),
            (self.upload, "正在上传"),
            (self.download, "正在下载或安装"),
        ];
        if let Some((_, what)) = hard.into_iter().find(|(on, _)| *on) {
            return Some(UpdateBlock::Busy(what));
        }
        let lost: Vec<_> = [
            (self.editor_open, "编辑图片窗口还开着，没保存的拼图和标注会丢"),
            (self.recedit_pending, "剪辑录制窗口还开着，会先把录制按原样保存"),
            (self.ai_answering, "AI 正在回答，会中断"),
            (pins, "屏幕上的贴图会消失"),
        ]
        .into_iter()
        .filter_map(|(on, what)| on.then_some(what))
        .collect();
        (!lost.is_empty()).then_some(UpdateBlock::Unsaved(lost))
    }
}

/// 换新版本之前被什么挡住了
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateBlock {
    /// 正在干活：等做完，用户点头也不行
    Busy(&'static str),
    /// 重启会丢东西：把会丢什么都列出来，用户点了「仍然重启」才继续
    Unsaved(Vec<&'static str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// 现在重启
    Restart,
    /// 还忙，等着（带上在忙什么）
    Wait(&'static str),
    /// 刚自动重启过还是不行：不再自动重启，请用户手动处理
    TooSoon,
    /// 正在注销 / 关机：不重启
    Ending,
    /// 等太久了，不等了
    GiveUp,
}

/// 待重启时该怎么办。`since_restart`：离上次自动重启多久（没重启过是 None）；`waited`：已经等了多久
pub(crate) fn decide(
    cause: Cause,
    busy: &Busy,
    since_restart: Option<Duration>,
    ending: bool,
    waited: Duration,
) -> Verdict {
    if ending {
        return Verdict::Ending;
    }
    if since_restart.is_some_and(|age| age < RESTART_GAP) {
        return Verdict::TooSoon;
    }
    match busy.blocker(cause) {
        Some(_) if waited >= MAX_WAIT => Verdict::GiveUp,
        Some(what) => Verdict::Wait(what),
        None => Verdict::Restart,
    }
}

/// 文件修改时间到现在多久。系统时间往回调过、修改时间跑到了"未来"：当成刚刚
/// （宁可少重启一次，也别因为算不出间隔就当成"没重启过"，反复重启）
pub(crate) fn age_of(modified: SystemTime, now: SystemTime) -> Duration {
    now.duration_since(modified).unwrap_or(Duration::ZERO)
}

// ───────────────────────── 手上的活（计数） ─────────────────────────

/// 没有现成状态可查、要另外记的活。开始时 [`working`] 拿一个守卫，做完（守卫丢掉）就减掉
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// GIF / 视频编码收尾、剪辑导出、保存
    Encode,
    /// 识字引擎、公式模型、更新的下载安装
    Download,
    /// 多端同步的一轮传输
    Sync,
    /// 上传图床
    Upload,
}

static WORK: [AtomicU32; 4] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];

impl Work {
    fn counter(self) -> &'static AtomicU32 {
        &WORK[self as usize]
    }
}

/// 干活期间拿着；丢掉就算做完了
#[must_use]
pub struct WorkGuard(Work);

impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.0.counter().fetch_sub(1, Ordering::SeqCst);
    }
}

/// 开始一件重启会打断的活（界面出问题要自动重启时会等它做完）
pub fn working(work: Work) -> WorkGuard {
    work.counter().fetch_add(1, Ordering::SeqCst);
    WorkGuard(work)
}

fn is_working(work: Work) -> bool {
    work.counter().load(Ordering::SeqCst) > 0
}

fn busy_now(app: &AppHandle) -> Busy {
    let st = state(app);
    Busy {
        screenshot: st.capture.is_busy(),
        longshot: st.longshot.is_active(),
        recording: crate::gif_record::is_active(),
        record_prep: crate::capture::record_prep::is_active(),
        encoding: is_working(Work::Encode),
        editor_open: crate::editor::current().is_some(),
        recedit_pending: crate::record_edit::has_pending(),
        ai_answering: crate::ai::is_answering(),
        batch: crate::ocr::batch::is_running(),
        download: is_working(Work::Download),
        sync: is_working(Work::Sync),
        upload: is_working(Work::Upload),
    }
}

/// 现在能不能重启换新版本（见 [`Busy::update_block`]）
pub(crate) fn update_blocker(app: &AppHandle) -> Option<UpdateBlock> {
    busy_now(app).update_block(!state(app).pins.labels().is_empty())
}

/// 换数据位置要重启：有什么活挡着。用户在确认框里已经知道会重启，AI 回答、贴图这种他自己看得见的不挡；
/// 同步一轮很短、断了下次会补，也不挡。其余和窗口建不出来时的自救同一份名单
pub(crate) fn move_blocker(app: &AppHandle) -> Option<&'static str> {
    let busy = Busy {
        ai_answering: false,
        sync: false,
        ..busy_now(app)
    };
    busy.blocker(Cause::WindowsFail)
}

/// 正在录、正在长截图、正在保存录制：这时候别在后台开始下载，抢磁盘和网络
pub(crate) fn is_recording(app: &AppHandle) -> bool {
    let busy = busy_now(app);
    busy.recording || busy.longshot || busy.encoding
}

/// 有没有一轮同步在传
pub(crate) fn is_syncing() -> bool {
    is_working(Work::Sync)
}

/// 有没有录制在存盘（编码收尾、剪辑导出）
pub(crate) fn is_encoding() -> bool {
    is_working(Work::Encode)
}

/// 用户点了「仍然重启」：后台有一份的先存下来（剪辑窗口里的录制、编辑窗口的底图）。
/// 录制的存盘在后台线程上，调用方要等到 [`is_encoding`] 变回 false
pub(crate) fn save_before_restart(app: &AppHandle) {
    crate::record_edit::keep_pending(app);
    crate::editor::rescue(app, true);
}

// ───────────────────────── 对外 ─────────────────────────

/// 启动时调一次。上次是因为建不出窗口自动重启的，就告诉用户一声。
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    if marker_age(app).is_some_and(|age| age < Duration::from_secs(120)) {
        crate::wm::toast(
            app,
            "info",
            "界面刚才出了问题（窗口打不开），DATO OCR 已自动重启",
        );
    }
}

/// 启动时、建任何窗口之前调（`on_ready` 开头）。刚自动重启过的话先等一会儿：
/// 重启是旧进程拉起新进程后马上退出，旧进程的 WebView2 浏览器进程要过一两秒才跟着退干净；
/// 新进程这时就建窗口，会连到那个正在退出（可能本来就坏了）的浏览器进程上，照样建不出来。
///
/// 选"新进程先等一会儿"而不是"旧进程先关窗口、等浏览器进程退出再重启"：后者要在退出途中关掉所有窗口、
/// 再等浏览器的通知（通知要事件循环线程处理，等的地方不能在那条线程上，否则死锁），环节多、出岔子
/// 就卡在退出一半；前者只在刚自动重启过时多等几秒，此时还没有任何窗口、事件循环也没有别的事要等，
/// 阻塞一下不会卡住谁。等过了还建不出来，会走"刚重启过还是不行"那条路，弹对话框请用户手动处理。
pub fn settle_after_restart(app: &AppHandle) {
    #[cfg(windows)]
    if marker_age(app).is_some_and(|age| age < Duration::from_secs(60)) {
        tracing::info!("刚自动重启过：等旧的网页浏览器进程退干净再建窗口");
        std::thread::sleep(Duration::from_secs(3));
    }
    #[cfg(not(windows))]
    let _ = app;
}

/// 建窗口之前套上：Windows 上用记下来的共用环境。
pub fn attach<'a>(
    builder: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    #[cfg(windows)]
    {
        let env = shared::get();
        ATTACHED.with(|a| a.set(Some(env.is_some())));
        match env {
            Some(env) => builder.with_environment(env),
            None => builder,
        }
    }
    #[cfg(not(windows))]
    builder
}

thread_local! {
    /// 这条线程上一次 `attach` 套没套共用环境（`built` 里记日志用；建窗口都在同一条线程上先套后建）
    static ATTACHED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// 窗口的页面开始加载（`lib.rs` 的 `on_page_load`）：还没记下共用环境就记下这个窗口的。
pub fn remember(window: &WebviewWindow) {
    #[cfg(windows)]
    shared::remember(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// 建完一个窗口报一下结果（`builder.build()` 的结果）。
pub fn built<T, E: std::fmt::Display>(result: &Result<T, E>) {
    let shared_env = ATTACHED.with(Cell::take);
    match result {
        Ok(_) => {
            FAILS.store(0, Ordering::SeqCst);
            // 又建得出来了："窗口建不出来"引起的待重启取消；浏览器崩了引起的不取消（常驻窗口的页面已死）
            let mut pending = PENDING.lock();
            if pending.as_ref().is_some_and(|p| p.cause == Cause::WindowsFail) {
                *pending = None;
                tracing::info!("窗口又建得出来了，不用重启了");
            }
        }
        Err(err) => {
            let message = err.to_string();
            // 只管网页建不出来的情况，别的（参数不对之类）不算
            if !message.contains("create webview") {
                return;
            }
            #[cfg(windows)]
            shared::forget();
            let fails = FAILS.fetch_add(1, Ordering::SeqCst) + 1;
            // shared_env：Some(true) 用的是共用环境，Some(false) 是新要的环境，None 不知道（macOS 没这回事）
            tracing::error!(fails, ?shared_env, "建窗口失败（网页建不出来）：{message}");
            if fails >= FAILS_BEFORE_RESTART {
                request(Cause::WindowsFail);
            }
        }
    }
}

/// 同 [`built`]，把结果原样交回（接在 `.build()` 后面用）。
pub fn check<T, E: std::fmt::Display>(result: Result<T, E>) -> Result<T, E> {
    built(&result);
    result
}

/// 系统要注销 / 关机了（`lib.rs` 的系统事件）：这段时间不自动重启
pub fn session_ending() {
    *ENDING_AT.lock() = Some(Instant::now());
    tracing::info!("系统要注销 / 关机了：不再自动重启");
}

// ───────────────────────── 待重启 ─────────────────────────

struct Pending {
    cause: Cause,
    since: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);
/// 待重启的检查线程在跑
static CHECKER: AtomicBool = AtomicBool::new(false);
static ENDING_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// "要重启、在等手上的活"的对话框弹过了（每次运行只弹一次）
static ASKED: AtomicBool = AtomicBool::new(false);
/// "刚重启过还是不行"的对话框弹过了
static TOLD_TOO_SOON: AtomicBool = AtomicBool::new(false);
/// 浏览器崩了之后能存的已经存过了
static RESCUED: AtomicBool = AtomicBool::new(false);
/// 上一次记日志时在等什么（变了才再记，别每 5 秒刷一行）
static LAST_WAIT: Mutex<Option<&'static str>> = Mutex::new(None);

fn session_is_ending() -> bool {
    ENDING_AT
        .lock()
        .is_some_and(|at| at.elapsed() < ENDING_HOLD)
}

/// 要重启：记下来，交给检查线程（判断要查各模块的锁，不在调用方——常常是事件循环线程——上做）
fn request(cause: Cause) {
    {
        let mut pending = PENDING.lock();
        match pending.as_mut() {
            // 浏览器崩了比窗口建不出来严重：升级，按崩了的规矩办
            Some(p) => {
                if cause == Cause::BrowserCrashed {
                    p.cause = cause;
                }
            }
            None => {
                *pending = Some(Pending {
                    cause,
                    since: Instant::now(),
                })
            }
        }
    }
    tracing::warn!(?cause, "界面出了问题，待重启");
    start_checker();
}

fn start_checker() {
    if CHECKER.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("webview-recover".into())
        .spawn(|| loop {
            while !check_pending() {
                std::thread::sleep(CHECK_EVERY);
            }
            CHECKER.store(false, Ordering::SeqCst);
            // 收工和新的请求撞在一起：新请求以为线程还在、没起新的，这里接着干
            if PENDING.lock().is_none() || CHECKER.swap(true, Ordering::SeqCst) {
                break;
            }
        });
    if let Err(err) = spawned {
        CHECKER.store(false, Ordering::SeqCst);
        tracing::error!("起不了待重启的检查线程：{err}");
    }
}

/// 看一次。返回 true = 这件事了结了（重启了 / 不重启了 / 没有待重启）
fn check_pending() -> bool {
    let Some(app) = APP.get() else { return true };
    let Some((cause, since)) = PENDING.lock().as_ref().map(|p| (p.cause, p.since)) else {
        return true;
    };
    if cause == Cause::BrowserCrashed && !RESCUED.swap(true, Ordering::SeqCst) {
        rescue(app);
    }
    let verdict = decide(
        cause,
        &busy_now(app),
        marker_age(app),
        session_is_ending(),
        since.elapsed(),
    );
    match verdict {
        Verdict::Wait(what) => {
            let mut last = LAST_WAIT.lock();
            if *last != Some(what) {
                *last = Some(what);
                tracing::warn!(?cause, what, "该自动重启了，但手上有活，等做完再重启");
            }
            drop(last);
            ask_once(app, what);
            false
        }
        Verdict::Restart => {
            restart(app, cause);
            true
        }
        Verdict::TooSoon => {
            PENDING.lock().take();
            tracing::error!(?cause, "刚自动重启过还是不行，不再自动重启；请手动重启 DATO OCR");
            tell_too_soon(app);
            true
        }
        Verdict::Ending => {
            PENDING.lock().take();
            tracing::info!(?cause, "正在注销 / 关机，不自动重启");
            true
        }
        Verdict::GiveUp => {
            PENDING.lock().take();
            tracing::error!(?cause, "等了太久还在忙，不自动重启了；请手动重启 DATO OCR");
            true
        }
    }
}

/// 浏览器进程崩了：页面里的东西已经没了，后台有一份的先存下来
fn rescue(app: &AppHandle) {
    crate::record_edit::keep_pending(app);
    crate::editor::rescue(app, false);
}

fn restart(app: &AppHandle, cause: Cause) {
    if let Err(err) = std::fs::write(marker(app), b"") {
        // 记不下来就不重启：下次启动认不出"刚重启过"，万一还是不行会反复重启
        PENDING.lock().take();
        tracing::error!(?cause, "该自动重启了，但写不了标记文件，不重启：{err}");
        return;
    }
    PENDING.lock().take();
    FAILS.store(0, Ordering::SeqCst);
    tracing::error!(?cause, "界面坏了，自动重启 DATO OCR");
    // 让这次的日志先写出去
    std::thread::sleep(Duration::from_millis(300));
    // 不在事件循环线程上：tauri 走"请求退出 → 退出事件里重启"，单实例的锁在退出事件里先放掉
    app.restart();
}

/// 用户在对话框里点了"现在重启"
fn restart_now(app: &AppHandle) {
    if session_is_ending() {
        return;
    }
    let cause = PENDING
        .lock()
        .as_ref()
        .map_or(Cause::WindowsFail, |p| p.cause);
    let app = app.clone();
    std::thread::spawn(move || restart(&app, cause));
}

/// 不靠网页的提示（页面建不出来时网页做的提示条也出不来）：系统原生的消息框
fn ask_once(app: &AppHandle, what: &'static str) {
    if ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let text = crate::i18n::text(format!(
        "界面出了问题，需要重启 DATO OCR 才能恢复。{what}，做完后会自动重启。\n\n点「确定」现在就重启（没保存的内容会丢失），点「取消」等做完再重启。"
    ));
    let ui = app.clone();
    app.dialog()
        .message(text)
        .title("DATO OCR")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancel)
        .show(move |ok| {
            if ok {
                restart_now(&ui);
            }
        });
}

fn tell_too_soon(app: &AppHandle) {
    if TOLD_TOO_SOON.swap(true, Ordering::SeqCst) {
        return;
    }
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    let text = crate::i18n::text(
        "DATO OCR 的界面还是打不开（刚自动重启过一次）。请从托盘菜单退出 DATO OCR 再重新打开；还不行的话重启电脑。",
    );
    app.dialog()
        .message(text)
        .title("DATO OCR")
        .kind(MessageDialogKind::Error)
        .show(|_| {});
}

fn marker(app: &AppHandle) -> PathBuf {
    state(app).paths.logs().join(MARKER)
}

/// 上次自动重启到现在多久（没重启过就 None；时间在未来按刚刚算，见 [`age_of`]）
fn marker_age(app: &AppHandle) -> Option<Duration> {
    let modified = std::fs::metadata(marker(app)).ok()?.modified().ok()?;
    Some(age_of(modified, SystemTime::now()))
}

#[cfg(windows)]
mod shared {
    use parking_lot::Mutex;
    use tauri::WebviewWindow;
    use webview2_com::BrowserProcessExitedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment, ICoreWebView2Environment5,
        COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND, COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED,
    };
    use windows::core::Interface;

    struct Env {
        env: ICoreWebView2Environment,
        /// 浏览器进程退出通知的登记号（丢掉环境时摘掉）
        token: Option<i64>,
    }
    // SAFETY: 只在这里存着、取出来克隆一份（加引用计数）交给 Tauri 建窗口（Tauri 自己也是这么跨线程
    // 传环境的，见 `WebviewAttributes` 的 `unsafe impl Send`）；真正调它的方法、最后一次释放
    // 都放到事件循环线程上（见 `release`）。
    unsafe impl Send for Env {}

    static ENV: Mutex<Option<Env>> = Mutex::new(None);

    pub fn get() -> Option<ICoreWebView2Environment> {
        ENV.lock().as_ref().map(|e| e.env.clone())
    }

    pub fn forget() {
        let Some(old) = ENV.lock().take() else { return };
        tracing::warn!("共用的网页环境建不出窗口了，丢掉，下次重新要一个");
        release(old);
    }

    /// 摘掉退出通知、释放环境：放到事件循环线程上做（`forget` 可能在别的线程上被调）
    fn release(old: Env) {
        let Some(app) = super::APP.get() else {
            // 还没初始化（不会发生）：宁可漏掉这一份，也不在不确定的线程上释放
            std::mem::forget(old);
            return;
        };
        let _ = app.run_on_main_thread(move || {
            if let Some(token) = old.token {
                if let Ok(env5) = old.env.cast::<ICoreWebView2Environment5>() {
                    // SAFETY: 事件循环线程上，env5 有效，token 是当初登记时拿到的
                    let _ = unsafe { env5.remove_BrowserProcessExited(token) };
                }
            }
            drop(old);
        });
    }

    pub fn remember(window: &WebviewWindow) {
        if ENV.lock().is_some() {
            return;
        }
        let _ = window.with_webview(|webview| {
            let env = webview.environment();
            let mut slot = ENV.lock();
            if slot.is_some() {
                return;
            }
            // 登记通知不会当场回调，拿着锁登记没问题（回调里也要拿这把锁）
            let token = watch_browser(&env);
            *slot = Some(Env { env, token });
        });
    }

    /// 浏览器进程崩了（所有窗口的页面都跟着没了，光重新加载救不回来）：丢掉环境，待重启。
    /// 正常退出（窗口全关了）只丢掉环境。在事件循环线程上调。返回登记号。
    fn watch_browser(env: &ICoreWebView2Environment) -> Option<i64> {
        let env5 = env.cast::<ICoreWebView2Environment5>().ok()?;
        // 只记指针数值，不克隆环境：克隆的话环境挂着处理器、处理器又拿着环境，谁也释放不了
        let watched = env.as_raw() as usize;
        let handler = BrowserProcessExitedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND::default();
            if let Some(args) = args {
                // SAFETY: WebView2 回调里，args 有效
                let _ = unsafe { args.BrowserProcessExitKind(&mut kind) };
            }
            // 只认记下来的那个环境（之后换过新的就不管旧的了）。在回调里（事件循环线程上）丢掉
            let old = {
                let mut slot = ENV.lock();
                if slot.as_ref().is_some_and(|e| e.env.as_raw() as usize == watched) {
                    slot.take()
                } else {
                    None
                }
            };
            drop(old);
            if kind == COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED {
                tracing::error!("网页的浏览器进程崩了");
                super::request(super::Cause::BrowserCrashed);
            } else {
                tracing::info!("网页的浏览器进程退出了");
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: 事件循环线程上，env5 有效
        match unsafe { env5.add_BrowserProcessExited(&handler, &mut token) } {
            Ok(()) => Some(token),
            Err(err) => {
                tracing::debug!("挂浏览器进程退出的通知失败：{err}");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn idle_restarts() {
        let idle = Busy::default();
        for cause in [Cause::WindowsFail, Cause::BrowserCrashed] {
            assert_eq!(decide(cause, &idle, None, false, Duration::ZERO), Verdict::Restart);
            // 上次自动重启是很久以前
            assert_eq!(decide(cause, &idle, Some(30 * MIN), false, Duration::ZERO), Verdict::Restart);
        }
    }

    #[test]
    fn restarted_recently_gives_up_even_if_idle() {
        let idle = Busy::default();
        assert_eq!(
            decide(Cause::WindowsFail, &idle, Some(3 * MIN), false, Duration::ZERO),
            Verdict::TooSoon
        );
        // 时钟回拨：修改时间在未来，按刚刚算
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let future = now + Duration::from_secs(3600);
        let age = age_of(future, now);
        assert_eq!(age, Duration::ZERO);
        assert_eq!(
            decide(Cause::BrowserCrashed, &idle, Some(age), false, Duration::ZERO),
            Verdict::TooSoon
        );
        assert_eq!(age_of(now - MIN, now), MIN);
    }

    #[test]
    fn session_ending_never_restarts() {
        let idle = Busy::default();
        assert_eq!(decide(Cause::BrowserCrashed, &idle, None, true, Duration::ZERO), Verdict::Ending);
    }

    #[test]
    fn windows_fail_waits_for_open_work() {
        let editor = Busy {
            editor_open: true,
            ..Busy::default()
        };
        assert_eq!(
            decide(Cause::WindowsFail, &editor, None, false, MIN),
            Verdict::Wait("编辑图片窗口开着")
        );
        let ai = Busy {
            ai_answering: true,
            ..Busy::default()
        };
        assert_eq!(
            decide(Cause::WindowsFail, &ai, None, false, MIN),
            Verdict::Wait("AI 正在回答")
        );
        // 等太久了不等
        assert_eq!(
            decide(Cause::WindowsFail, &editor, None, false, MAX_WAIT),
            Verdict::GiveUp
        );
    }

    #[test]
    fn browser_crash_ignores_dead_pages_but_waits_for_backend_work() {
        // 页面已经死了的：不等
        let pages = Busy {
            editor_open: true,
            recedit_pending: true,
            ai_answering: true,
            screenshot: true,
            record_prep: true,
            ..Busy::default()
        };
        assert_eq!(pages.blocker(Cause::BrowserCrashed), None);
        assert_eq!(
            decide(Cause::BrowserCrashed, &pages, None, false, MIN),
            Verdict::Restart
        );
        // 后台还在跑的：等
        for (busy, what) in [
            (Busy { recording: true, ..Busy::default() }, "正在录屏"),
            (Busy { longshot: true, ..Busy::default() }, "正在长截图"),
            (Busy { encoding: true, ..Busy::default() }, "正在保存录制"),
            (Busy { batch: true, ..Busy::default() }, "正在批量识字"),
            (Busy { download: true, ..Busy::default() }, "正在下载或安装"),
            (Busy { sync: true, ..Busy::default() }, "正在同步"),
            (Busy { upload: true, ..Busy::default() }, "正在上传"),
        ] {
            assert_eq!(busy.blocker(Cause::BrowserCrashed), Some(what));
            assert_eq!(busy.blocker(Cause::WindowsFail), Some(what));
        }
    }

    #[test]
    fn update_waits_for_running_work_and_asks_about_open_windows() {
        let idle = Busy::default();
        assert_eq!(idle.update_block(false), None);
        // 同步不挡（调用方自己等一会儿）
        assert_eq!(Busy { sync: true, ..idle }.update_block(false), None);
        // 正在干的活：一律不让
        for (busy, what) in [
            (Busy { recording: true, ..idle }, "正在录屏"),
            (Busy { longshot: true, ..idle }, "正在长截图"),
            (Busy { encoding: true, ..idle }, "正在保存录制"),
            (Busy { screenshot: true, ..idle }, "正在截图"),
            (Busy { record_prep: true, ..idle }, "正在准备录屏"),
            (Busy { batch: true, ..idle }, "正在批量识字"),
            (Busy { upload: true, ..idle }, "正在上传"),
            (Busy { download: true, ..idle }, "正在下载或安装"),
        ] {
            assert_eq!(busy.update_block(true), Some(UpdateBlock::Busy(what)));
        }
        // 会丢东西的：全列出来
        let open = Busy {
            editor_open: true,
            ai_answering: true,
            ..idle
        };
        assert_eq!(
            open.update_block(true),
            Some(UpdateBlock::Unsaved(vec![
                "编辑图片窗口还开着，没保存的拼图和标注会丢",
                "AI 正在回答，会中断",
                "屏幕上的贴图会消失",
            ]))
        );
        // 又在录、窗口又开着：先说录屏
        let both = Busy {
            recording: true,
            editor_open: true,
            ..idle
        };
        assert_eq!(both.update_block(false), Some(UpdateBlock::Busy("正在录屏")));
    }

    #[test]
    fn work_guard_counts() {
        assert!(!is_working(Work::Upload));
        {
            let _a = working(Work::Upload);
            let _b = working(Work::Upload);
            assert!(is_working(Work::Upload));
        }
        assert!(!is_working(Work::Upload));
    }

    #[test]
    fn success_cancels_only_windows_fail() {
        *PENDING.lock() = Some(Pending {
            cause: Cause::WindowsFail,
            since: Instant::now(),
        });
        built::<(), String>(&Ok(()));
        assert!(PENDING.lock().is_none());
        *PENDING.lock() = Some(Pending {
            cause: Cause::BrowserCrashed,
            since: Instant::now(),
        });
        built::<(), String>(&Ok(()));
        assert!(PENDING.lock().is_some());
        PENDING.lock().take();
    }
}
