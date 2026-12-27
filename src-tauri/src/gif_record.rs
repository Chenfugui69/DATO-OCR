//! 录屏（GIF / APNG / MP4）：截图框好区域后点工具条上的「录制」，在录制栏里选好格式、效果，点开始。
//!
//! 和长截图一样：遮罩变成鼠标穿透、底图隐藏，露出真实桌面，用户在选区里正常操作；
//! 选区外面一圈红框和录制工具条（计时、停止、取消）。工具条要能点：录制线程每一拍顺便
//! 看鼠标在不在它上面，在就临时关掉遮罩的穿透。键盘不拦 —— 录的就是用户的操作，
//! 回车、Esc 都得照常给目标程序（开了按键显示时只是旁听，见 `platform::start_record_input`），
//! 所以录制中 Esc 不会停下录制，要按开始 / 停止录制的快捷键（`capture::toggle_record`，焦点在哪都行、
//! 不经过页面）、点工具条，或者用托盘菜单的"停止录制"。录制中按截图热键是照常开一次截图
//! （录 DATO 自己的操作，见 `suspend_ui`），录制不停。录制中能拖选区右下角的把手挪录制区域。
//!
//! 鼠标高亮、轨迹、点击涟漪、按着的键、滚动箭头、摄像头画面都直接画进每一帧（`record_fx`）。
//! 按键显示由页面画在选区角落：开了它时遮罩允许被抓屏，选区里除了按键显示什么都不画，
//! 红框和工具条都在选区外面。
//!
//! 两个线程：
//! - 录制：按帧率抓最新画面，裁出选区、画上效果和鼠标指针。画面、指针、效果都没变就不出帧
//!   （编码那边自动把上一帧拉长）
//! - 编码：边录边写进临时文件（GIF 或 APNG）。只编码和正在显示的画面相比变了的那一块（抓屏带的 ±1 抖动不算变），
//!   块里没变的像素设成透明（之前的内容留着），文件小、量化也快。编码跟不上时录制那边丢帧，不会越积越多
//!
//! 停下之后先换界面（回到录制准备或收掉会话），摄像头、抓屏的释放和编码收尾都在后面各做各的：
//! 哪一样卡住都不能把录制框留在屏幕上（见 `record`）。
//!
//! 停止标记和分工（录制线程、编码线程、看门狗、页面命令都看同一个标记）：
//! - `RUNNING` → `FINISH`：录完要保存（点停止、快捷键、托盘、到时长、抓屏断了、盘快满了、遮罩页面没了）
//! - → `CANCEL`：不要了（点丢掉、录制所属的会话被收掉）
//! - → `SALVAGE`：录制线程卡在系统抓屏里，看门狗不等它了，已经编进文件的就此收尾保存
//! - 谁把 `Active` 从 `ACTIVE` 里取走，收界面和保存这段就归谁，只取得走一次：平时是录制线程自己
//!   （`release`），它卡住时是看门狗（`take_if_stalled`）。录制线程后来醒了，发现已经被取走，就只放开
//!   抓屏和摄像头，不会再存一份，也不会删掉文件
//!
//! 录完存到截图保存目录，并把文件放进剪贴板（能直接粘贴到聊天软件里）。
//!
//! 同一套流程也录视频（MP4，工具条上的"录制视频"）：录制线程完全一样，编码线程换成
//! `platform::VideoWriter`（macOS 是系统的硬件 H.264 / H.265 编码）。视频的分辨率、帧率、画质、
//! 编码器、最长时长、系统声音 / 麦克风、摄像头画面（圆形叠在角落）按设置里的"录制"来。
//!
//! 文件大小：GIF 默认装进 720p、10 帧，只编码变了的块；视频默认 1080p，码率按画质给（屏幕内容
//! 大块不动，码率可以给得很低），只在画面变了的时候出帧。
//!
//! 开了"录完先剪辑"时，两个编码线程都顺手存一串小缩略图（每 250ms 一张，录得久了间隔加倍、总数有上限），
//! 剪辑窗口拿来当时间轴。
//! 录完：设置里开了"录完先剪辑"就交给 `record_edit`（打开剪辑窗口），否则直接保存；
//! 视频有两条音轨（系统声音 + 麦克风）时先混成一条再保存。

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::capture::regions::{Regions, SwitchLog};
use crate::capture::{self, overlay, Session};
use crate::error::{AppError, AppResult};
use crate::platform::{
    self, ClipboardPayload, MonitorId, MonitorInfo, PhysicalRect, ScreenRecorder,
};
use crate::state::state;
use crate::{events, imaging, record_camera, record_fx, wm};

/// GIF / APNG 最长录多久，到点自动结束（视频按设置）
pub const MAX_SECONDS: u64 = 60;
/// GIF"原始"分辨率时的最长边（物理像素）。选区更大就等比缩小，GIF 太大哪儿都发不出去
const MAX_SIDE: u32 = 1600;
/// 编码队列长度。编码跟不上时多出来的帧直接丢掉
const QUEUE: usize = 6;
/// 视频的最长边（"原始"分辨率时再大的选区也等比缩到这么大）
const VIDEO_MAX_SIDE: u32 = 3840;
/// 缩略图（剪辑窗口的时间轴和预览）：多久存一张、最长边
const THUMB_EVERY_MS: u64 = 250;
const THUMB_SIDE: u32 = 360;
/// 缩略图最多存几张（每张几十 KB）：录满一小时的视频按 250ms 一张要一万多张。
/// 超了就隔一张丢一张、间隔加倍
const MAX_THUMBS: usize = 480;

/// 开始录之前等主线程把遮罩换成录制的样子，最多等这么久
const UI_READY_WAIT: Duration = Duration::from_secs(2);
/// 遮罩换好之后再留这么一会儿给页面重画、屏幕合成
const UI_SETTLE: Duration = Duration::from_millis(150);
/// 按了停止、录制线程却这么久没动：它停在抓屏里回不来了，不用等到 `take_if_stalled` 的上限
const STOP_STALLED_AFTER: Duration = Duration::from_secs(5);
/// 录完给编码线程递最后一帧，队列一直是满的最多等这么久（编码卡死了）。看门狗接过来的那段，
/// 等编码线程写完也最多等这么久
const ENCODER_STALLED_AFTER: Duration = Duration::from_secs(60);
/// 录制要写的盘剩下不到这么多，就停下并保存。真写满的话这一段整个打不开（视频的目录最后才写），
/// 导出、系统自己也都要留点地方
const MIN_FREE: u64 = 1 << 30;
/// 隔多久看一眼盘
const DISK_EVERY: Duration = Duration::from_secs(5);
/// 开了摄像头：开始计时之前最多等这么久，等它出第一张能用的画面，不然成片开头缺一截人像
const CAMERA_WAIT: Duration = Duration::from_millis(1500);

/// 录成什么
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    Gif,
    Mp4,
    /// 会动的 PNG（全彩）
    Apng,
}

impl RecordFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Gif => "gif",
            Self::Mp4 => "mp4",
            Self::Apng => "png",
        }
    }

    /// 设置里的写法；不认识的、这个系统上录不了的按 GIF
    pub fn parse(s: &str) -> Self {
        match s {
            "mp4" if cfg!(any(target_os = "macos", windows)) => Self::Mp4,
            "apng" => Self::Apng,
            _ => Self::Gif,
        }
    }

    /// 动图（GIF / APNG）：剪辑、进度条是重新编码一遍
    pub fn is_animation(self) -> bool {
        self != Self::Mp4
    }

    fn time_limit(self, rec: &crate::settings::RecordSettings) -> Duration {
        Duration::from_secs(if self.is_animation() {
            MAX_SECONDS
        } else {
            u64::from(rec.max_seconds.clamp(10, crate::settings::RecordSettings::MAX_VIDEO_SECONDS))
        })
    }

    /// 给用户看的叫法
    pub fn label(self) -> &'static str {
        match self {
            Self::Gif => "GIF",
            Self::Mp4 => "视频",
            Self::Apng => "APNG",
        }
    }
}

// 停止标记，各是什么意思见文件开头
const RUNNING: u8 = 0;
const FINISH: u8 = 1;
const CANCEL: u8 = 2;
const SALVAGE: u8 = 3;

/// 录制线程多久没动算卡住：已经按了停止的不用等那么久
fn stall_limit(stop: u8, max: Duration) -> Duration {
    if stop == RUNNING {
        max
    } else {
        max.min(STOP_STALLED_AFTER)
    }
}

/// 录制线程卡住了，这段怎么办：用户说了不要的照样不要，别的都把录到的存下来
fn after_stall(stop: u8) -> u8 {
    if stop == CANCEL {
        CANCEL
    } else {
        SALVAGE
    }
}

/// 这段已经没有录制线程的事了：被看门狗接走了，或者不要了
fn gone(stop: u8) -> bool {
    matches!(stop, SALVAGE | CANCEL)
}

/// 正在写的录像：编码线程和它写的临时文件
struct Footage {
    encoder: std::thread::JoinHandle<AppResult<Stats>>,
    tmp: PathBuf,
    format: RecordFormat,
    /// 录完先打开剪辑窗口
    edit: bool,
    /// 录完 `ACTIVE` 马上清掉（好接着录下一段），编码收尾还要一会儿：这段时间另记"编码收尾中"，
    /// 界面出问题要自动重启时等它做完（见 `webview_env`），一直占到保存或打开剪辑窗口为止
    _work: crate::webview_env::WorkGuard,
}

struct Active {
    monitor: MonitorInfo,
    /// 录制区域现在在哪（本屏局部物理坐标）：开始时的选区，拖把手挪过就是挪到的地方
    rect: PhysicalRect,
    /// 控制栏等可点击区域（本屏局部物理坐标）
    regions: Regions,
    interactive: bool,
    log: SwitchLog,
    /// 遮罩现在能不能被录进去（按键显示、演示标注要能）
    capturable: bool,
    /// 录制中开了一次截图：遮罩归截图用，不切穿透（见 `suspend_ui`）
    suspended: bool,
    stop: Arc<AtomicU8>,
    /// 用户拖了把手、录制区域挪到哪（本屏局部物理坐标）；录制线程下一拍取走
    moved: Option<PhysicalRect>,
    /// 录制所属的截图会话。这个会话被别人收掉（遮罩卡死、命令行取消）时录制要跟着停，
    /// 不然录制线程在后台一直录到时长上限
    session_id: u64,
    /// 点开始的时刻（见 `capture::sweep_after_record`）
    began: Instant,
    /// 录制线程最近一次跑过一拍的时刻。抓屏卡住不返回时它就不动了（见 `take_if_stalled`）
    beat: Instant,
    /// 开始计时的时刻（第 0 毫秒）。还在等摄像头、等抓屏就绪时没有
    started: Option<Instant>,
    /// 看门狗接手时录到了第几毫秒，编码线程据此收尾（见 `EncodeSide::cut`）
    cut: Arc<AtomicU64>,
    /// 编码线程起来之后才有
    footage: Option<Footage>,
    /// 录着的时候不熄屏、不休眠。放在这里而不是录制线程手上：它卡住时这份状态会被看门狗取走，
    /// 不管哪条路结束，取走的人一丢就恢复
    _awake: Option<platform::KeepAwake>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

pub fn is_active() -> bool {
    ACTIVE.lock().is_some()
}

/// 正在录制时，录制所属的截图会话
pub fn session_id() -> Option<u64> {
    ACTIVE.lock().as_ref().map(|a| a.session_id)
}

/// 正在录、还没按停止时，录制所属的截图会话
pub fn running_session() -> Option<u64> {
    ACTIVE
        .lock()
        .as_ref()
        .filter(|a| a.stop.load(Ordering::SeqCst) == RUNNING)
        .map(|a| a.session_id)
}

/// None 没在录；Some(true) 正在录；Some(false) 已经按了停止、还在收尾
pub fn recording() -> Option<bool> {
    ACTIVE
        .lock()
        .as_ref()
        .map(|a| a.stop.load(Ordering::SeqCst) == RUNNING)
}

/// 正在录的是哪块屏
pub fn monitor_id() -> Option<MonitorId> {
    ACTIVE.lock().as_ref().map(|a| a.monitor.id)
}

/// 看门狗接过来的那段：会话还要调用方收掉
pub struct Stalled {
    pub session_id: u64,
    pub began: Instant,
}

/// 录制线程超过 `max` 没动，就把这段从它手里取走，停止标记换成"就此收尾"（用户说了不要的除外）
fn detach_if_stalled(max: Duration) -> Option<Active> {
    let mut guard = ACTIVE.lock();
    let a = guard.as_ref()?;
    let stop = a.stop.load(Ordering::SeqCst);
    if a.beat.elapsed() < stall_limit(stop, max) {
        return None;
    }
    // 录到它最后动的那一刻为止，后面的都是定格。先写时间再换标记：编码线程看到标记就来取
    let recorded = a.started.map_or(Duration::ZERO, |t| a.beat.saturating_duration_since(t));
    a.cut.store(recorded.as_millis() as u64, Ordering::SeqCst);
    a.stop.store(after_stall(stop), Ordering::SeqCst);
    tracing::error!(
        session = a.session_id,
        stop,
        recorded_ms = recorded.as_millis() as u64,
        stalled_ms = a.beat.elapsed().as_millis() as u64,
        "录制线程很久没动了（抓屏可能卡住），不等它了：收界面，录到的部分收尾保存"
    );
    guard.take()
}

/// 录制线程超过 `max` 没跑一拍（系统抓屏卡住不返回之类；已经按了停止的不用等那么久）：不等它了，
/// 把这段从它手里接过来。状态当场清掉，已经编进文件的部分另起一条线程收尾保存（用户说了不要的照样删掉）；
/// 摄像头、麦克风看到停止标记自己放开。卡住的线程哪天醒了，发现这段已经不归它，自己退出（见 `record`）
pub fn take_if_stalled(app: &AppHandle, max: Duration) -> Option<Stalled> {
    let active = detach_if_stalled(max)?;
    let stalled = Stalled {
        session_id: active.session_id,
        began: active.began,
    };
    let discard = active.stop.load(Ordering::SeqCst) == CANCEL;
    let Some(footage) = active.footage else {
        // 编码线程都还没起来：没有东西可存
        if !discard {
            wm::toast(app, "error", STALLED_EMPTY);
        }
        return Some(stalled);
    };
    let ending = if discard {
        Ending::Discarded
    } else {
        Ending::Stalled
    };
    let app = app.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("rec-save".into())
        .spawn(move || wrap_up(&app, footage, ending))
    {
        tracing::error!("录制收尾的线程没起来，这段没存下来：{err}");
    }
    Some(stalled)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GifStateEvent {
    pub active: bool,
    pub monitor_id: u64,
    /// 本屏局部物理坐标
    pub rect: PhysicalRect,
    /// 录完回到录制准备（`active` = false 时）：录制框留在 `rect`，接着录下一段 / 打开文件夹
    pub prep: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    elapsed_ms: u64,
    max_ms: u64,
    frames: u32,
}

enum Msg {
    /// 开始计时的那一刻（第 0 毫秒）。视频拿它对齐声音
    Origin(Instant),
    /// 一帧画面和它的时间（从开始录起的毫秒数）
    Frame(RgbaImage, u64),
    /// 录完了，把最后一帧写完（结束时间在这之前用一个 0×0 的空帧带过来）
    End,
}

/// 编码线程和录制线程之间除了队列之外的约定
#[derive(Clone, Default)]
struct EncodeSide {
    /// 队列里排着几帧（录制线程放进去加一、编码线程取出来减一）：录制线程据此在整帧复制、
    /// 画效果之前就知道要不要丢这一帧。`SyncSender` 自己问不出还有没有空位
    queued: Option<Arc<AtomicUsize>>,
    /// 存剪辑窗口时间轴用的缩略图
    thumbs: bool,
    /// 录制的停止标记。录制线程卡住时（见 `take_if_stalled`）它既发不来 End 也断不开队列，
    /// 编码线程看这个知道不用等了，好把文件收尾、把麦克风放开
    stop: Option<Arc<AtomicU8>>,
    /// 标记是 `SALVAGE` 时，这段录到第几毫秒为止
    cut: Arc<AtomicU64>,
    /// 怎么问一个目录所在的盘还剩多少。没给就不盯（剪辑时重新编码，没有录制可停）
    free_space: Option<fn(&Path) -> Option<u64>>,
    /// 录完还要再导出一份（混音、剪辑、画进度条）：得给那一份也留出地方
    export_after: bool,
}

/// 盯着录像要写的那个盘
struct DiskWatch {
    /// 正在写的录像
    file: PathBuf,
    /// 剩到这么多就停；问不出来的不盯
    floor: Option<u64>,
    checked: Instant,
    /// 因为盘快满了停下的
    full: bool,
}

/// 开始录的时候还剩 `free`，剩到多少就停。平时是 `MIN_FREE`；本来就没剩多少的最多再用掉一半，
/// 不然盘有点紧的人连几秒的 GIF 都录不了
fn disk_floor(free: u64) -> u64 {
    MIN_FREE.min(free / 2)
}

/// 录像写到 `written` 字节时，剩到多少就停。录完还要再导出一份的，那份差不多一样大，
/// 停下的时候得还装得下它
fn stop_at(floor: u64, written: u64, export_after: bool) -> u64 {
    floor + if export_after { written } else { 0 }
}

/// 编码线程等到了什么
enum Next {
    Msg(Msg),
    /// 录制线程卡住了：就此收尾，录到这一毫秒为止
    WrapUp(u64),
    /// 不要了
    Dropped,
}

impl EncodeSide {
    /// 取下一条。排在队列里的先取完，再看停止标记
    fn next(&self, rx: &Receiver<Msg>) -> Next {
        loop {
            let gone = match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(msg) => return Next::Msg(msg),
                Err(err) => err == RecvTimeoutError::Disconnected,
            };
            let stop = self
                .stop
                .as_ref()
                .map_or(RUNNING, |s| s.load(Ordering::SeqCst));
            match stop {
                // 卡住的录制线程后来醒了、断开了队列也走这里：断开不等于不要
                SALVAGE => return Next::WrapUp(self.cut.load(Ordering::SeqCst)),
                CANCEL => return Next::Dropped,
                _ if gone => return Next::Dropped,
                _ => {}
            }
        }
    }

    fn disk_watch(&self, file: &Path) -> DiskWatch {
        let dir = file.parent().unwrap_or(file);
        let floor = self.free_space.and_then(|free| free(dir)).map(disk_floor);
        DiskWatch { file: file.to_path_buf(), floor, checked: Instant::now(), full: false }
    }

    /// 每收到一帧问一次，隔几秒才真的看一眼。盘快满了就让录制停下、保存，和到了时长一样。
    /// 放在编码线程上：盘卡住的话它反正也写不动，录制线程不能跟着等
    fn check_disk(&self, disk: &mut DiskWatch, now: Instant) {
        let (Some(free_space), Some(floor), Some(stop)) = (self.free_space, disk.floor, &self.stop)
        else {
            return;
        };
        if disk.full || now.saturating_duration_since(disk.checked) < DISK_EVERY {
            return;
        }
        disk.checked = now;
        let written = std::fs::metadata(&disk.file).map_or(0, |m| m.len());
        let limit = stop_at(floor, written, self.export_after);
        let dir = disk.file.parent().unwrap_or(&disk.file);
        let Some(free) = free_space(dir).filter(|free| *free < limit) else { return };
        // 已经按了停止、丢掉的不算
        disk.full = stop
            .compare_exchange(RUNNING, FINISH, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok();
        tracing::warn!(free, limit, written, stopped = disk.full, "录制要写的盘快满了，停下");
    }

    fn took_frame(&self) {
        if let Some(q) = &self.queued {
            // 新版 Rust 把它改名成 try_update；项目最低支持 1.82，那时还没有新名字
            #[allow(deprecated)]
            let _ = q.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                Some(v.saturating_sub(1))
            });
        }
    }
}

/// 剪辑窗口的一张缩略图：JPEG
#[derive(Clone)]
pub struct Thumb {
    pub ms: u64,
    pub jpeg: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Stats {
    pub frames: u32,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    /// 视频里的音轨数（两条要混成一条）
    pub audio_tracks: usize,
    /// 没开成的声音（没权限之类）
    pub warnings: Vec<String>,
    pub thumbs: Vec<Thumb>,
    /// 盘快满了，提前停下的
    pub disk_full: bool,
}

/// 每 THUMB_EVERY_MS 存一张小缩略图（`on` = false 时什么都不存：没开"录完先剪辑"用不上）
#[derive(Default)]
struct Thumbs {
    on: bool,
    list: Vec<Thumb>,
    next_ms: u64,
    /// 现在多久存一张（0 = THUMB_EVERY_MS；张数超了就加倍）
    every_ms: u64,
}

impl Thumbs {
    fn new(on: bool) -> Self {
        Self {
            on,
            ..Self::default()
        }
    }

    fn offer(&mut self, img: &RgbaImage, ms: u64) {
        if !self.on || (ms < self.next_ms && !self.list.is_empty()) {
            return;
        }
        if self.every_ms == 0 {
            self.every_ms = THUMB_EVERY_MS;
        }
        if self.list.len() >= MAX_THUMBS {
            // 隔一张丢一张，之后间隔加倍：总数封顶，时间轴照样从头铺到尾
            let mut i = 0;
            self.list.retain(|_| {
                i += 1;
                i % 2 == 1
            });
            self.every_ms *= 2;
        }
        self.next_ms = ms + self.every_ms;
        let (w, h) = img.dimensions();
        let k = (f64::from(THUMB_SIDE) / f64::from(w.max(h))).min(1.0);
        let (tw, th) = (
            ((f64::from(w) * k).round() as u32).max(1),
            ((f64::from(h) * k).round() as u32).max(1),
        );
        let small = image::imageops::thumbnail(img, tw, th);
        let rgb = image::DynamicImage::ImageRgba8(small).to_rgb8();
        let mut jpeg = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 72);
        if rgb.write_with_encoder(enc).is_ok() {
            self.list.push(Thumb { ms, jpeg });
        }
    }
}

/// `camera`：摄像头这次用不用。页面说了就按页面的（检测过没有画面是 false；刚点开、设置还没存完是 true），
/// 没说按设置
pub fn start(
    app: &AppHandle,
    session: Arc<Session>,
    monitor: MonitorInfo,
    global: PhysicalRect,
    format: RecordFormat,
    camera: Option<bool>,
) -> AppResult<()> {
    // 能先查的都在动准备状态之前查：查出不行时录制框还是原来的样子，改一下就能再点开始
    let local = PhysicalRect::new(
        global.x - monitor.bounds.x,
        global.y - monitor.bounds.y,
        global.width,
        global.height,
    );
    if local.width < 16 || local.height < 16 {
        return Err(AppError::msg("区域太小，无法录制"));
    }
    let st = state(app);
    let rec = st.settings.read().record.clone();
    let camera = camera.unwrap_or(rec.camera);
    let stop = Arc::new(AtomicU8::new(RUNNING));
    let cut = Arc::new(AtomicU64::new(0));
    let began = Instant::now();
    let awake = platform::keep_awake(true);
    {
        // 查和占是一步：连点两下开始时两次调用是并发的
        let mut active = ACTIVE.lock();
        if active.is_some() {
            return Err(AppError::msg("已经在录制了"));
        }
        *active = Some(Active {
            monitor: monitor.clone(),
            rect: local,
            regions: Regions::default(),
            interactive: false,
            log: SwitchLog::default(),
            capturable: rec.keystrokes,
            suspended: false,
            stop: stop.clone(),
            moved: None,
            session_id: session.id,
            began,
            beat: began,
            started: None,
            cut: cut.clone(),
            footage: None,
            _awake: awake,
        });
    }
    // 准备阶段的穿透和键盘监听先当场收掉，下面换录制自己的
    capture::record_prep::leave(app, false);
    capture::session_watch::start(app);
    tracing::info!(session = session.id, ?local, ?format, camera, "开始录制");
    let started = launch(
        app, &session, monitor, global, local, format, camera, rec, &stop, cut, began,
    );
    if let Err(err) = &started {
        // 准备状态已经退出、录制线程又没起来：没人管遮罩的穿透了，整个收掉，别把录制框留在屏幕上
        tracing::error!(session = session.id, "录制没开起来，收掉会话：{err}");
        // 编码线程已经起来的话，队列断开、又不是要保存，它自己删掉临时文件退出
        stop.store(CANCEL, Ordering::SeqCst);
        release(&stop);
        capture::end_session(app, session.id, false);
        // 遮罩收掉了，页面里的提示看不到
        wm::toast(app, "error", format!("录制失败：{err}"));
    }
    // 没开起来也要刷：上面退出准备状态时已经算"正在录"，托盘图标变红了
    capture::record_changed(app);
    started
}

/// 录制状态还是 `stop` 这一次的就取走：收界面、保存从此归调用方。已经被 `take_if_stalled` 接走、
/// 换成了下一段的不动，返回 None
fn release(stop: &Arc<AtomicU8>) -> Option<Active> {
    ACTIVE.lock().take_if(|a| Arc::ptr_eq(&a.stop, stop))
}

/// 录制状态还是 `stop` 这一次的才动它
fn with_mine<R>(stop: &Arc<AtomicU8>, f: impl FnOnce(&mut Active) -> R) -> Option<R> {
    ACTIVE
        .lock()
        .as_mut()
        .filter(|a| Arc::ptr_eq(&a.stop, stop))
        .map(f)
}

/// 遮罩换成录制的样子、编码线程和录制线程跑起来
#[allow(clippy::too_many_arguments)]
fn launch(
    app: &AppHandle,
    session: &Session,
    monitor: MonitorInfo,
    global: PhysicalRect,
    local: PhysicalRect,
    format: RecordFormat,
    camera: bool,
    rec: crate::settings::RecordSettings,
    stop: &Arc<AtomicU8>,
    cut: Arc<AtomicU64>,
    began: Instant,
) -> AppResult<()> {
    let st = state(app);
    let settings = st.settings.read().capture.clone();
    let ui_app = app.clone();
    let event = GifStateEvent {
        active: true,
        monitor_id: monitor.id.0,
        rect: local,
        prep: false,
    };
    let (cx, cy) = (
        global.x + global.width as i32 / 2,
        global.y + global.height as i32 / 2,
    );
    let fallback = session.previous;
    // 开了按键显示：页面把按键画在选区角落，遮罩得能被抓进去（选区里别的什么都不画，红框、工具条在选区外面）
    let capturable = rec.keystrokes;
    // 遮罩换好了告诉录制线程一声，它才开始抓
    let (ui_tx, ui_ready) = sync_channel::<()>(1);
    app.run_on_main_thread(move || {
        // 点开始、按回车时键盘在遮罩上，要交给选区下面那个窗口，用户直接接着操作。用快捷键开始的话，用户
        // 正在某个程序里：焦点就留在那儿，别抢到选区下面的另一个窗口去
        let focus_is_ours = overlay::is_foreground(&ui_app);
        // 底图藏起来露出真实桌面，遮罩全部鼠标穿透
        platform::backdrop::hide_all();
        overlay::for_each(&ui_app, |w| {
            let _ = w.set_ignore_cursor_events(true);
            // 平时录制期间遮罩不能被录进去（控制条、选区框）
            platform::set_overlay_capturable(w, capturable);
        });
        let _ = ui_app.emit(events::GIF_STATE, event);
        let _ = ui_tx.try_send(());
        if focus_is_ours {
            if let Some(target) = platform::window_at(cx, cy).or(fallback) {
                // 底下多半是刚打开的资源管理器，正忙着：不能等它（见 `hand_over_focus`）
                let _ = platform::hand_over_focus(target);
            }
        }
    })?;

    // 输出尺寸：太大就等比缩小；视频的宽高还得是偶数
    // 动图（GIF / APNG）用动图的清晰度
    let resolution = if format.is_animation() {
        &rec.gif_resolution
    } else {
        &rec.resolution
    };
    let k = output_scale(format, resolution, local.width, local.height);
    let mut out = (
        ((f64::from(local.width) * k).round() as u32).max(1),
        ((f64::from(local.height) * k).round() as u32).max(1),
    );
    if format == RecordFormat::Mp4 {
        out = ((out.0 & !1).max(2), (out.1 & !1).max(2));
    }
    // 录完回到录制准备，同一次截图里能接着录好几段（上一段可能还在编码）：文件名带上开始的时间
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let tmp = st
        .paths
        .temp()
        .join(format!("rec-{}-{stamp}.{}", session.id, format.ext()));
    let (tx, rx) = sync_channel::<Msg>(QUEUE);
    let enc_path = tmp.clone();
    let video_fps = rec.fps.clamp(5, 60);
    let options = platform::VideoOptions {
        system_audio: rec.system_audio,
        microphone: rec.microphone,
        encoding: video_encoding(&rec),
    };
    let looping = rec.gif_loop;
    let queued = Arc::new(AtomicUsize::new(0));
    let side = EncodeSide {
        queued: Some(queued.clone()),
        thumbs: rec.edit_before_save,
        stop: Some(stop.clone()),
        cut,
        free_space: Some(platform::free_space),
        export_after: crate::record_edit::exports_after(&rec, format),
    };
    let encoder = std::thread::Builder::new()
        .name("rec-encode".into())
        .spawn(move || match format {
            RecordFormat::Mp4 => encode_video(rx, &enc_path, out, video_fps, options, side),
            _ => encode(rx, &enc_path, out, format, looping, side),
        })?;
    let footage = Footage {
        encoder,
        tmp,
        format,
        edit: rec.edit_before_save,
        _work: crate::webview_env::working(crate::webview_env::Work::Encode),
    };
    // 交给 `ACTIVE` 保管：谁把这次录制取走，保存就归谁
    if with_mine(stop, |a| a.footage = Some(footage)).is_none() {
        return Err(AppError::msg("录制线程没有响应"));
    }
    // 摄像头画面：大小、形状、位置按设置（录制栏里拖过的位置）
    let camera = camera.then(|| record_fx::CameraSpec::from_settings(&rec, monitor.scale_factor));

    let fx = record_fx::MouseFx::new(&rec, monitor.scale_factor);
    let ctx = RecordCtx {
        app: app.clone(),
        monitor,
        local,
        global,
        fps: if format.is_animation() {
            settings.gif_fps.clamp(5, 30)
        } else {
            video_fps
        },
        max: format.time_limit(&rec),
        camera,
        fx,
        keystrokes: rec.keystrokes,
        edit: rec.edit_before_save,
        format,
        cursor: settings.gif_cursor,
        stop: stop.clone(),
        tx,
        queued,
        out,
        session_id: session.id,
        began,
    };
    std::thread::Builder::new()
        .name("gif-record".into())
        .spawn(move || record(ctx, &ui_ready))?;
    Ok(())
}

/// 录制中拖了选区右下角的把手：录制区域挪到 `rect`（本屏局部物理坐标，大小不变）
pub fn move_to(rect: PhysicalRect) {
    if let Some(a) = ACTIVE.lock().as_mut() {
        let b = a.monitor.bounds;
        let x = rect.x.clamp(0, (b.width as i32 - rect.width as i32).max(0));
        let y = rect
            .y
            .clamp(0, (b.height as i32 - rect.height as i32).max(0));
        a.moved = Some(PhysicalRect::new(x, y, rect.width, rect.height));
        a.rect = PhysicalRect::new(x, y, rect.width, rect.height);
    }
}

/// 页面报上来能点的区域（本屏局部物理坐标）。只收录制所属的会话报的：录制中开的截图也是这个页面在画
pub fn set_regions(session: u64, seq: u64, regions: Vec<PhysicalRect>) {
    if let Some(a) = ACTIVE.lock().as_mut() {
        if a.session_id == session {
            a.regions.update(session, seq, regions);
        }
    }
}

/// 录制中遮罩能不能被录进去：选区里有演示用的标注、或者开了按键显示时要能（不然录不到），
/// 都没有的时候不能（全屏录制时工具条压在选区里，别把它录进去）
pub fn set_capturable(app: &AppHandle, on: bool) {
    {
        let mut guard = ACTIVE.lock();
        let Some(a) = guard.as_mut() else { return };
        a.capturable = on;
        // 截图占着遮罩：截完 `resume_ui` 再按这个设
        if a.suspended {
            return;
        }
    }
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        overlay::for_each(&ui, |w| platform::set_overlay_capturable(w, on));
    });
}

/// 录完、保存。
pub fn finish() {
    if let Some(a) = ACTIVE.lock().as_ref() {
        let _ = a
            .stop
            .compare_exchange(RUNNING, FINISH, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// 不要了。
pub fn cancel() {
    if let Some(a) = ACTIVE.lock().as_ref() {
        a.stop.store(CANCEL, Ordering::SeqCst);
    }
}

/// 录制所属的会话 `session` 被别人收掉了：还在录的跟着丢掉，不然录制线程在后台一直录到时长上限。
/// 已经按了停止、要保存的不动（页面卡死时先停下再收会话，见 `capture::page_lost`）。丢了返回 true
pub fn cancel_with_session(session: u64) -> bool {
    stop_with_session(session, CANCEL)
}

/// 录制所属的会话 `session` 要收掉，录到的留着：还在录的停下并保存，要在收会话之前调。停了返回 true
pub fn finish_with_session(session: u64) -> bool {
    stop_with_session(session, FINISH)
}

fn stop_with_session(session: u64, to: u8) -> bool {
    ACTIVE
        .lock()
        .as_ref()
        .filter(|a| a.session_id == session)
        .is_some_and(|a| {
            a.stop
                .compare_exchange(RUNNING, to, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        })
}

struct RecordCtx {
    app: AppHandle,
    monitor: MonitorInfo,
    local: PhysicalRect,
    global: PhysicalRect,
    fps: u32,
    cursor: bool,
    stop: Arc<AtomicU8>,
    tx: SyncSender<Msg>,
    /// 队列里排着几帧（见 `EncodeSide::queued`）
    queued: Arc<AtomicUsize>,
    /// 输出尺寸：录制线程先缩到这么大再入队（队列里的帧小，编码线程也少做一步）
    out: (u32, u32),
    session_id: u64,
    /// 点开始的时刻
    began: Instant,
    format: RecordFormat,
    max: Duration,
    camera: Option<record_fx::CameraSpec>,
    /// 鼠标的效果（高亮、轨迹、涟漪……）
    fx: record_fx::MouseFx,
    /// 按键显示：按下的键转给页面
    keystrokes: bool,
    /// 录完先打开剪辑窗口
    edit: bool,
}

impl RecordCtx {
    fn stop_state(&self) -> u8 {
        self.stop.load(Ordering::SeqCst)
    }
}

/// 设置里的视频编码（录制和剪辑导出都用）
pub fn video_encoding(rec: &crate::settings::RecordSettings) -> platform::VideoEncoding {
    platform::VideoEncoding {
        hevc: rec.codec == "hevc",
        quality: rec.quality,
        fps: rec.fps.clamp(5, 60),
    }
}

/// 输出比例：1080p / 720p / 480p 装进 1920×1080 / 1280×720 / 854×480（竖着的区域就装进 1080×1920）；
/// "原始"时 GIF 最长边 1600、视频最长边 3840。比上限小的不放大
fn output_scale(format: RecordFormat, resolution: &str, w: u32, h: u32) -> f64 {
    let (long, short) = (f64::from(w.max(h)), f64::from(w.min(h).max(1)));
    let k = match resolution {
        "1080p" => (1920.0 / long).min(1080.0 / short),
        "720p" => (1280.0 / long).min(720.0 / short),
        "480p" => (854.0 / long).min(480.0 / short),
        _ if format.is_animation() => f64::from(MAX_SIDE) / long,
        _ => f64::from(VIDEO_MAX_SIDE) / long,
    };
    k.min(1.0)
}

/// 录制线程。停下之后分三步，前面的不等后面的：
/// 1. 换界面：清掉 `ACTIVE`、通知页面、回到录制准备或收掉会话
/// 2. 编码收尾、保存：另起一条线程（见 `save_tail`）
/// 3. 放开抓屏：留在本线程做（Windows 上这些对象不能换线程）；摄像头在它自己的线程上关（见 `record_camera`）
fn record(mut ctx: RecordCtx, ui_ready: &Receiver<()>) {
    let app = ctx.app.clone();
    // 摄像头在后台打开，关不掉、打不开都不会把这条线程卡住
    let mut camera = ctx
        .camera
        .as_ref()
        .map(|spec| {
            let stop = ctx.stop.clone();
            record_camera::Feed::open(&app, spec.size, move || {
                stop.load(Ordering::SeqCst) != RUNNING
            })
        });
    // 等主线程把底图藏起来、遮罩换好，再留一会儿给页面重画、屏幕合成。光等固定的一小会儿不够：
    // 主线程正忙的话，准备时才有的提示、摄像头位置框会被录进开头几帧
    if ui_ready.recv_timeout(UI_READY_WAIT).is_err() {
        tracing::warn!("主线程迟迟没把遮罩换成录制的样子，不等了，直接开始录");
    }
    let settled = Instant::now() + UI_SETTLE;
    while !tend_toolbar(&ctx) && Instant::now() < settled {
        std::thread::sleep(Duration::from_millis(15));
    }
    // 开始计时之前等摄像头出画面，有上限；打不开的、中途按了停止的马上往下走
    if let Some(cam) = &camera {
        let started = Instant::now();
        let ready = cam.wait_picture(CAMERA_WAIT, || tend_toolbar(&ctx));
        tracing::info!(ready, waited_ms = started.elapsed().as_millis() as u64, "开始录之前等摄像头");
    }
    let (mut recorder, mut recorded, mut failed) = (None, Recorded::default(), None);
    // 等的时候已经停了就不用再去开抓屏
    if ctx.stop_state() == RUNNING {
        match ScreenRecorder::start(ctx.monitor.id, ctx.local) {
            Ok(rec) => recorded = run(&mut ctx, recorder.insert(rec), &mut camera),
            Err(err) => failed = Some(err),
        }
    }
    let stopped = Instant::now();

    // 录完（不是丢掉、没出错、不用先剪辑）：录制框留着，回到录制准备 —— 接着录下一段、打开文件夹看刚录的
    // 都方便，Esc / 关闭才收掉。丢掉、出错、要先剪辑（剪辑窗口别被遮罩压着）时整个收掉（见 `Ending::keeps_frame`）。
    // 界面先换，编码的收尾（GIF 可能还要一会儿）在后面等：这时已经能开始录下一段。
    // 只收自己的：卡太久被看门狗接走以后（`take_if_stalled`）可能已经开始了下一段录制，别把它的状态清了、
    // 界面换了，这段的文件也已经由看门狗在存
    let mine = release(&ctx.stop);
    let owned = mine.is_some();
    // 取走之后标记不会再变：取走之前点了丢掉的都算数
    let ending = match failed {
        Some(err) => Ending::Failed(err),
        None => Ending::of(ctx.stop_state(), recorded.frames),
    };
    let session = ctx.session_id;
    if owned {
        // 用户点了退出、只等这段存好（见 `crate::quit`）：录制框不用再回来。那块屏拔掉了也不留：
        // 框没地方画，系统会把它挪到别的屏上乱放着
        let keep = ending.keeps_frame(ctx.edit) && !recorded.screen_gone && !crate::quitting();
        restore_ui(&ctx, keep);
    }
    let ui_ms = stopped.elapsed().as_millis() as u64;
    if let Some(footage) = mine.and_then(|a| a.footage) {
        let tail = Tail {
            app,
            tx: ctx.tx,
            footage,
            end_ms: recorded.ms,
            ending,
        };
        if let Err(err) = std::thread::Builder::new()
            .name("rec-save".into())
            .spawn(move || save_tail(tail))
        {
            tracing::error!("录制收尾的线程没起来，这段没存下来：{err}");
        }
    } else {
        tracing::warn!(session, "录制线程缓过来了，这段已经由看门狗收尾，只放开抓屏和摄像头");
        drop(ctx.tx);
    }
    let releasing = Instant::now();
    drop(camera);
    // macOS 上抓屏没有要收的东西，Windows 上是关 WGC 会话
    #[allow(clippy::drop_non_drop)]
    drop(recorder);
    tracing::info!(
        session,
        owned,
        ui_ms,
        release_ms = releasing.elapsed().as_millis() as u64,
        "录制收尾：界面换好、抓屏放开了"
    );
}

/// 还没进录制循环（等遮罩换好、等摄像头出画面）时也得有人看鼠标在不在工具条上：停止、丢掉这时已经画出来了，
/// 遮罩一直穿透的话，点它们会落到底下的程序上，录制照常开始。顺便报个平安（心跳）。返回停了没有
fn tend_toolbar(ctx: &RecordCtx) -> bool {
    with_mine(&ctx.stop, |a| a.beat = Instant::now());
    update_interactive(&ctx.app, platform::cursor_position());
    ctx.stop_state() != RUNNING
}

/// 录制停了，换界面。`keep`：录制框留着、回到录制准备；否则收掉会话
fn restore_ui(ctx: &RecordCtx, keep: bool) {
    let app = &ctx.app;
    let back = keep
        && state(app)
            .capture
            .current()
            .is_some_and(|s| s.id == ctx.session_id);
    let _ = app.emit(
        events::GIF_STATE,
        GifStateEvent {
            active: false,
            monitor_id: if back { ctx.monitor.id.0 } else { 0 },
            rect: if back { ctx.local } else { PhysicalRect::default() },
            prep: back,
        },
    );
    if back {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            // 录制中按设置切过遮罩进不进录像（平时不进）：回到准备，和截图开着时一样
            overlay::for_each(&ui, |w| platform::set_overlay_capturable(w, true));
        });
        if let Err(err) = capture::record_prep::enter(app, ctx.session_id, ctx.monitor.id) {
            tracing::warn!("录完回到录制准备失败：{err}");
            capture::end_session(app, ctx.session_id, false);
            capture::sweep_after_record(app, ctx.began);
        }
    } else {
        capture::end_session(app, ctx.session_id, false);
        capture::sweep_after_record(app, ctx.began);
    }
    capture::record_changed(app);
}

/// 一段录像是怎么结束的
enum Ending {
    /// 正常停下，要保存
    Finished,
    /// 一帧都还没录到就停了（等摄像头时发现点错了、刚开始就停）：没有东西可存，不是出错
    Empty,
    /// 不要了
    Discarded,
    /// 抓屏没开成
    Failed(AppError),
    /// 录制线程卡住，看门狗接过来的（见 `take_if_stalled`）
    Stalled,
}

impl Ending {
    /// 录制线程自己停下来的，按停止标记和交给编码线程几帧看是哪一种
    fn of(stop: u8, frames: u32) -> Self {
        match stop {
            CANCEL => Self::Discarded,
            // 没人叫停就停了：编码线程先退出了（编码器、文件没开成）。照常走保存，由那边把原因报出来
            RUNNING => Self::Finished,
            _ if frames == 0 => Self::Empty,
            _ => Self::Finished,
        }
    }

    /// 录制框留不留着（回到录制准备）。`edit`：录完先打开剪辑窗口，录制框别压着它；什么都没录到就没有剪辑
    /// 窗口要开，照样留着
    fn keeps_frame(&self, edit: bool) -> bool {
        match self {
            Self::Finished => !edit,
            Self::Empty => true,
            Self::Discarded | Self::Failed(_) | Self::Stalled => false,
        }
    }
}

/// 录制循环录到了多少
#[derive(Default)]
struct Recorded {
    /// 录了多久（毫秒）
    ms: u64,
    /// 交给编码线程几帧
    frames: u32,
    /// 录着的那块屏拔掉了
    screen_gone: bool,
}

const STALLED_SAVED: &str = "系统抓屏没有响应，录制已停下，录到的部分已保存";
const STALLED_EDIT: &str = "系统抓屏没有响应，录制已停下，录到的部分在剪辑窗口里";
const STALLED_EMPTY: &str = "系统抓屏没有响应，已经收起录制框，请重新来一次";
const DISK_SAVED: &str = "磁盘快满了，录制已停下，录到的部分已保存";
const DISK_EDIT: &str = "磁盘快满了，录制已停下，录到的部分在剪辑窗口里";

/// 录制停下之后还没做完的事
struct Tail {
    app: AppHandle,
    tx: SyncSender<Msg>,
    footage: Footage,
    /// 按下"完成"时录了多久：最后一帧持续到那一刻
    end_ms: u64,
    ending: Ending,
}

/// 往编码队列里放，满了就等，最多等 `wait`。一直满着返回 false；编码线程已经退出了不算（等它的结果就知道原因）
fn send_within(tx: &SyncSender<Msg>, mut msg: Msg, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        msg = match tx.try_send(msg) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return true,
            Err(TrySendError::Full(msg)) => msg,
        };
        if Instant::now() >= deadline {
            tracing::error!(waited_ms = wait.as_millis() as u64, "编码队列一直是满的");
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 告诉编码线程录完了，等它写完，保存（或打开剪辑窗口）。单独一条线程：编码卡住不影响界面，
/// 抓屏、摄像头关不掉也不影响把录好的存下来
fn save_tail(t: Tail) {
    let app = t.app;
    // 发 End 让编码线程把最后一帧写完；取消时直接断开，编码线程收不到 End 就当作取消
    if matches!(t.ending, Ending::Finished) {
        let last = Msg::Frame(RgbaImage::new(0, 0), t.end_ms);
        let sent = send_within(&t.tx, last, ENCODER_STALLED_AFTER)
            && send_within(&t.tx, Msg::End, ENCODER_STALLED_AFTER);
        // 一直收不下，就是编码卡死了：不等它，它哪天醒了看到发送端没了会当作取消
        if !sent {
            wm::toast(&app, "error", "录制失败：编码没有响应");
            return;
        }
    }
    drop(t.tx);
    wrap_up(&app, t.footage, t.ending);
}

/// 等编码线程写完，然后保存（或打开剪辑窗口）、或者删掉临时文件。录制线程正常停下的、看门狗接过来的
/// 最后都走这里
fn wrap_up(app: &AppHandle, footage: Footage, ending: Ending) {
    let started = Instant::now();
    // 写完、混音、搬到保存位置可能要好一阵：电脑别自己休眠，屏幕熄不熄随它
    let _awake = platform::keep_awake(false);
    let stalled = matches!(ending, Ending::Stalled);
    let discarded = matches!(ending, Ending::Discarded | Ending::Empty);
    // 抓屏卡住多半是显卡出了问题，编码也可能跟着卡住：接过来的、不要了的那段不能一直等，
    // 不然"编码收尾中"一直占着，界面出问题时也重启不了
    if (stalled || discarded) && !finished_within(&footage.encoder, ENCODER_STALLED_AFTER) {
        tracing::error!(discarded, tmp = %footage.tmp.display(), "编码没有响应，不等它了");
        if stalled {
            wm::toast(app, "error", "录制失败：编码没有响应");
        }
        return;
    }
    let result = footage.encoder.join();
    tracing::info!(
        encode_ms = started.elapsed().as_millis() as u64,
        discarded,
        stalled,
        "录制收尾：编码写完了"
    );
    let tmp = footage.tmp;
    match ending {
        Ending::Finished | Ending::Stalled => {}
        Ending::Discarded => {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        Ending::Empty => {
            let _ = std::fs::remove_file(&tmp);
            match result {
                // 编码那边自己先出了错（编码器、文件没开成）：报它的原因
                Ok(Err(err)) if !is_dropped(&err) => {
                    tracing::error!("录制的编码失败：{err}");
                    wm::toast(app, "error", format!("录制失败：{err}"));
                }
                _ => wm::toast(app, "info", "没有录到画面"),
            }
            return;
        }
        Ending::Failed(err) => {
            tracing::error!("录制启动失败：{err}");
            wm::toast(app, "error", format!("录制失败：{err}"));
            let _ = std::fs::remove_file(&tmp);
            return;
        }
    }
    match result {
        Ok(Ok(stats)) => {
            // 从这儿到存好之间程序突然没了，下次启动还找得回来
            crate::record_rescue::mark(&tmp);
            for w in &stats.warnings {
                wm::toast(app, "error", format!("这次没录到声音：{w}"));
            }
            // 不是用户自己停的，说一声为什么：（在剪辑窗口里，已经保存）
            let why = if stalled {
                Some((STALLED_EDIT, STALLED_SAVED))
            } else {
                stats.disk_full.then_some((DISK_EDIT, DISK_SAVED))
            };
            // 正在退出：剪辑窗口开了也马上要关，直接按原样存
            if footage.edit && !crate::quitting() {
                crate::record_edit::open(app, tmp, footage.format, stats);
                if let Some((in_editor, _)) = why {
                    wm::toast(app, "error", in_editor);
                }
            } else {
                let saved =
                    crate::record_edit::finalize(app, &tmp, footage.format, &stats, None);
                // 没存成的话上面已经提示过了
                if let Some((_, kept)) = why.filter(|_| saved) {
                    wm::toast(app, "error", kept);
                }
            }
        }
        Ok(Err(err)) => {
            tracing::error!(stalled, "录制的编码失败：{err}");
            if stalled {
                // 多半是一帧都还没录到就卡住了
                wm::toast(app, "error", STALLED_EMPTY);
            } else {
                wm::toast(app, "error", format!("录制失败：{err}"));
            }
            let _ = std::fs::remove_file(&tmp);
        }
        Err(_) => {
            wm::toast(app, "error", "录制的编码线程异常退出");
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// 这条线程在 `wait` 之内跑完了没有
fn finished_within<T>(thread: &std::thread::JoinHandle<T>, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// 录制线程把画好效果的一帧缩到输出尺寸再入队：队列里压的是小图，编码线程也不用再缩。
/// 规则和编码线程那边一样（那边留着同样的判断兜底，尺寸对上了就是原样）：
/// 动图尺寸不等就等比缩；视频只差一两个像素（凑偶数）的直接交给编码线程裁
fn fit_output(frame: RgbaImage, (w, h): (u32, u32), format: RecordFormat) -> RgbaImage {
    let keep = if format == RecordFormat::Mp4 {
        frame.width() < w + 2 && frame.height() < h + 2
    } else {
        frame.dimensions() == (w, h)
    };
    if keep {
        frame
    } else {
        image::imageops::resize(&frame, w, h, image::imageops::FilterType::Triangle)
    }
}

/// 录制循环：按帧率取最新画面，有变化才出帧。返回录到了多少。抓屏和摄像头是调用方的：
/// 停下之后要先换界面再放开它们
fn run(
    ctx: &mut RecordCtx,
    recorder: &mut ScreenRecorder,
    camera: &mut Option<record_camera::Feed>,
) -> Recorded {
    // 抓屏开得很慢，这期间已经停了、或者已经被看门狗接走了：一拍都不录。也别去装键盘监听 —— 全程序只有一份，
    // 会把后来那次录制准备正用着的顶掉，那边就听不到 Esc 了
    if ctx.stop_state() != RUNNING {
        return Recorded::default();
    }
    let interval = Duration::from_micros(1_000_000 / u64::from(ctx.fps));
    let max = ctx.max;
    // 按键显示、滚动箭头要旁听键盘和滚轮（守卫丢掉就停）
    let (input_tx, input_rx) = std::sync::mpsc::channel();
    let _input = (ctx.keystrokes || !ctx.fx.is_off())
        .then(|| platform::start_record_input(input_tx).ok())
        .flatten();
    let started = Instant::now();
    with_mine(&ctx.stop, |a| {
        a.started = Some(started);
        a.beat = started;
    });
    let _ = ctx.tx.send(Msg::Origin(started));
    let mut next_tick = started;
    let mut clean: Option<RgbaImage> = None;
    let mut changed = false;
    let mut last_cursor: Option<(i32, i32)> = None;
    let mut frames = 0u32;
    let mut dropped = 0u32;
    let mut last_progress: Option<Instant> = None;
    let mut screen_gone = false;
    // 最近出的那一帧里画着摄像头
    let mut camera_drawn = false;
    loop {
        if ctx.stop.load(Ordering::SeqCst) != RUNNING {
            break;
        }
        if started.elapsed() >= max {
            let _ = ctx
                .stop
                .compare_exchange(RUNNING, FINISH, Ordering::SeqCst, Ordering::SeqCst);
            break;
        }
        // 显示器被拔掉、显卡设备丢了：再录也只是最后一帧定格，按"完成"收尾，录到的照常保存
        if recorder.lost() {
            // 显卡设备丢了的，那块屏可能还在
            screen_gone = platform::list_monitors()
                .is_ok_and(|all| all.iter().all(|m| m.id != ctx.monitor.id));
            tracing::warn!(screen_gone, "录屏中断：显示器断开或显卡设备丢了");
            wm::toast(&ctx.app, "error", "录屏中断（显示器断开或显卡出了问题），已保存录到的部分");
            let _ = ctx
                .stop
                .compare_exchange(RUNNING, FINISH, Ordering::SeqCst, Ordering::SeqCst);
            break;
        }
        // 用户拖了把手：录制区域换到新位置（大小不变），下一帧从新位置抓
        // 顺便报个平安（心跳），卡住的话自愈路径据此收回
        let moved = with_mine(&ctx.stop, |a| {
            a.beat = Instant::now();
            a.moved.take()
        })
        .flatten();
        if let Some(local) = moved {
            // 不重建录制会话（拖动时每 30ms 就来一次），只换裁剪位置
            match recorder.set_region(ctx.monitor.id, local) {
                Ok(img) => {
                    ctx.local = local;
                    ctx.global = PhysicalRect::new(
                        ctx.monitor.bounds.x + local.x,
                        ctx.monitor.bounds.y + local.y,
                        local.width,
                        local.height,
                    );
                    changed |= img.is_some();
                    clean = img;
                }
                Err(err) => tracing::warn!("挪录制区域失败：{err}"),
            }
        }
        // 等到下一拍，期间来的新画面只留最新的，只裁这一帧
        if let Some(img) = recorder.latest(next_tick) {
            clean = Some(img);
            changed = true;
        }
        // 刚才可能卡在抓屏里很久，这段已经被看门狗接走、正在收尾：后面的一步都别做。摄像头早关了，会被当成断开；
        // 攒着的按键会一下子全发给页面，画进正在录的下一段；再往里添帧，时间也对不上
        if gone(ctx.stop_state()) {
            break;
        }
        let now = Instant::now();
        if now < next_tick {
            continue;
        }
        next_tick += interval;
        if next_tick < now {
            next_tick = now + interval;
        }
        // 刚开始画面一直没变的话 WGC 不出帧，补抓一张当第一帧
        if clean.is_none() && started.elapsed() > Duration::from_millis(300) {
            if let Ok(img) = platform::capture_monitor(ctx.monitor.id)
                .and_then(|full| imaging::crop_opaque(&full, ctx.local))
            {
                clean = Some(img);
                changed = true;
            }
            // 补抓这一下也可能卡住，同上
            if gone(ctx.stop_state()) {
                break;
            }
        }
        let cursor = platform::cursor_position();
        update_interactive(&ctx.app, cursor);
        // 键盘、滚轮：按键交给页面显示，滚动给效果画箭头
        for input in input_rx.try_iter() {
            match input {
                platform::RecordInput::Key(label)
                    if ctx.keystrokes && !crate::hotkeys::is_record_key(&ctx.app, &label) =>
                {
                    let _ = ctx.app.emit(events::RECORD_KEY, label);
                }
                platform::RecordInput::Scroll(dy) => ctx.fx.scroll(now, dy),
                platform::RecordInput::Key(_) => {}
            }
        }
        let local_cursor = cursor
            .map(|(x, y)| (f64::from(x - ctx.global.x), f64::from(y - ctx.global.y)))
            .filter(|&(x, y)| {
                x >= 0.0
                    && y >= 0.0
                    && x < f64::from(ctx.local.width)
                    && y < f64::from(ctx.local.height)
            });
        ctx.fx.tick(now, local_cursor, platform::mouse_buttons());
        let Some(base) = clean.as_ref() else { continue };
        let picture = camera.as_mut().and_then(|cam| {
            // 按了停止，摄像头那边马上就关：没有新画面不是断开
            if ctx.stop_state() == RUNNING {
                cam.watch(&ctx.app, now);
            }
            cam.latest(now)
        });
        // 有摄像头画面时每一拍都出帧（人一直在动）；涟漪、轨迹没消完也是。摄像头刚断开时补一帧没有它的，
        // 不然桌面不动就不再出帧，断开前那张脸一直留在录像里
        let due = changed
            || picture.is_some()
            || camera_drawn
            || ctx.fx.animating(now)
            || (ctx.cursor && cursor != last_cursor);
        // 编码跟不上、队列已满：先别整帧复制、画效果，直接丢这一拍（`changed` 留着，下一拍再出）
        if due && ctx.queued.load(Ordering::Acquire) >= QUEUE {
            dropped += 1;
        } else if due {
            let mut frame = base.clone();
            ctx.fx.draw_under(&mut frame, now);
            if ctx.cursor {
                platform::draw_cursor(&mut frame, (ctx.global.x, ctx.global.y));
            }
            ctx.fx.draw_over(&mut frame, now);
            if let (Some(img), Some(spec)) = (picture.as_ref(), ctx.camera.as_ref()) {
                record_fx::draw_camera(&mut frame, img, spec);
            }
            let t = started.elapsed().as_millis() as u64;
            let frame = fit_output(frame, ctx.out, ctx.format);
            // 先记上再放：放进去之后编码线程马上取走、先减的话计数会多出一个
            ctx.queued.fetch_add(1, Ordering::AcqRel);
            match ctx.tx.try_send(Msg::Frame(frame, t)) {
                Ok(()) => {
                    frames += 1;
                    camera_drawn = picture.is_some();
                }
                // 编码跟不上：丢这一帧，下一拍再说
                Err(TrySendError::Full(_)) => {
                    ctx.queued.fetch_sub(1, Ordering::AcqRel);
                    dropped += 1;
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
            changed = false;
            last_cursor = cursor;
        }
        if last_progress.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
            last_progress = Some(Instant::now());
            let _ = ctx.app.emit(
                events::GIF_PROGRESS,
                Progress {
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    max_ms: max.as_millis() as u64,
                    frames,
                },
            );
        }
    }
    tracing::info!(frames, dropped, fps = ctx.fps, format = ?ctx.format, "录制结束");
    Recorded {
        ms: started.elapsed().as_millis() as u64,
        frames,
        screen_gone,
    }
}

/// 录制中开了一次截图（录 DATO 自己的操作）：录制照常录，控制条先让位，遮罩归截图用
pub fn suspend_ui() {
    if let Some(a) = ACTIVE.lock().as_mut() {
        a.suspended = true;
        a.interactive = false;
    }
}

/// 那次截图结束：遮罩还给录制（穿透、底图藏起来），页面换回录制的界面。**UI 线程。**
pub fn resume_ui(app: &AppHandle) {
    let (event, capturable) = {
        let mut guard = ACTIVE.lock();
        let Some(a) = guard.as_mut() else { return };
        a.suspended = false;
        a.interactive = false;
        (
            GifStateEvent {
                active: true,
                monitor_id: a.monitor.id.0,
                rect: a.rect,
                prep: false,
            },
            a.capturable,
        )
    };
    platform::backdrop::hide_all();
    overlay::for_each(app, |w| {
        let _ = w.set_ignore_cursor_events(true);
        platform::set_overlay_capturable(w, capturable);
    });
    let _ = app.emit(events::GIF_STATE, event);
}

/// 鼠标在控制栏上时关掉遮罩的穿透，按钮才点得到；移开再打开。
fn update_interactive(app: &AppHandle, cursor: Option<(i32, i32)>) {
    let mut guard = ACTIVE.lock();
    let Some(a) = guard.as_mut() else { return };
    if a.suspended {
        return;
    }
    // 区域是本屏局部坐标，鼠标位置是全局的：副屏（原点不在 0,0）上要先换过来
    let b = a.monitor.bounds;
    let inside = cursor.is_some_and(|(x, y)| a.regions.hit(x - b.x, y - b.y));
    if inside != a.interactive {
        a.interactive = inside;
        if let Some(w) = app.get_webview_window(&overlay::label_for(a.monitor.id)) {
            if let Err(err) = w.set_ignore_cursor_events(!inside) {
                tracing::warn!(inside, "录制中：切换遮罩穿透失败：{err}");
            }
        }
        a.log.note("record", inside, a.regions.count());
    }
}

// ───────────────────────── 编码 ─────────────────────────

fn gif_err(err: impl std::fmt::Display) -> AppError {
    AppError::msg(format!("GIF 编码失败：{err}"))
}

/// 编码线程没等到 End、发送端就断开了（见 `Next::Dropped`）
const DROPPED: &str = "已取消";

fn dropped() -> AppError {
    AppError::msg(DROPPED)
}

/// 是断开了才没写完的，不是编码自己出的错
fn is_dropped(err: &AppError) -> bool {
    matches!(err, AppError::Msg(m) if m == DROPPED)
}

/// 动图的写入器：GIF 或 APNG。帧要等下一帧来了才知道该持续多久，所以都是"写上一帧"
enum AnimWriter {
    Gif(gif::Encoder<BufWriter<File>>),
    Apng(crate::apng::ApngWriter),
}

/// 编好、还没写的一帧：GIF 是量化好的帧（量化最费时，收到就做），APNG 是那一块的像素
enum PendingFrame {
    Gif(gif::Frame<'static>),
    Apng(crate::apng::ApngFrame),
}

impl AnimWriter {
    fn create(
        path: &Path,
        (w, h): (u32, u32),
        format: RecordFormat,
        looping: bool,
    ) -> AppResult<Self> {
        if format == RecordFormat::Apng {
            return Ok(Self::Apng(crate::apng::ApngWriter::create(
                path, w, h, looping,
            )?));
        }
        let file = BufWriter::new(File::create(path)?);
        let mut enc = gif::Encoder::new(file, w as u16, h as u16, &[]).map_err(gif_err)?;
        if looping {
            enc.set_repeat(gif::Repeat::Infinite).map_err(gif_err)?;
        }
        Ok(Self::Gif(enc))
    }

    /// 一块变化（`Delta`）做成这个格式的帧
    fn prepare(&self, d: Delta) -> PendingFrame {
        match self {
            Self::Gif(_) => {
                let mut buf = d.rgba;
                let mut f = gif::Frame::from_rgba_speed(
                    d.width as u16,
                    d.height as u16,
                    &mut buf,
                    speed_for((d.width * d.height) as usize),
                );
                f.left = d.x as u16;
                f.top = d.y as u16;
                f.dispose = gif::DisposalMethod::Keep;
                PendingFrame::Gif(f)
            }
            Self::Apng(_) => PendingFrame::Apng(crate::apng::ApngFrame {
                x: d.x,
                y: d.y,
                width: d.width,
                height: d.height,
                rgba: d.rgba,
            }),
        }
    }

    fn write(&mut self, frame: PendingFrame, ms: u64) -> AppResult<()> {
        match (self, frame) {
            (Self::Gif(enc), PendingFrame::Gif(f)) => write_frame(enc, f, ms),
            (Self::Apng(w), PendingFrame::Apng(f)) => w.write(&f, ms),
            _ => Err(AppError::msg("录制编码出错")),
        }
    }

    fn finish(self) -> AppResult<()> {
        match self {
            Self::Gif(enc) => {
                let mut file = enc.into_inner().map_err(gif_err)?;
                file.flush()?;
                Ok(())
            }
            Self::Apng(w) => w.finish().map(|_| ()),
        }
    }
}

/// 边录边编码（GIF / APNG）。收到空帧（0×0）表示录制结束、给出结束时间；随后的 End 才算真的写完。
/// 发送端断开却没收到 End = 取消（文件删掉），录制线程卡住被接手的除外（见 `EncodeSide::next`）。`looping`：循环播放（关掉 = 放一遍停在最后一帧）
fn encode(
    rx: Receiver<Msg>,
    path: &Path,
    (w, h): (u32, u32),
    format: RecordFormat,
    looping: bool,
    side: EncodeSide,
) -> AppResult<Stats> {
    let mut enc = AnimWriter::create(path, (w, h), format, looping)?;
    let mut disk = side.disk_watch(path);
    // 现在显示的画面（下一帧和它比）
    let mut shown: Option<RgbaImage> = None;
    // 已经编好、还不知道该持续多久的那一帧，和它的开始时间
    let mut pending: Option<(PendingFrame, u64)> = None;
    let mut written = 0u32;
    let mut end_ms = 0u64;
    let mut thumbs = Thumbs::new(side.thumbs);
    loop {
        let msg = match side.next(&rx) {
            Next::Msg(msg) => msg,
            Next::WrapUp(ms) => {
                end_ms = end_ms.max(ms);
                break;
            }
            Next::Dropped => {
                drop(enc);
                let _ = std::fs::remove_file(path);
                return Err(dropped());
            }
        };
        if matches!(msg, Msg::Frame(..)) {
            side.took_frame();
        }
        match msg {
            Msg::Origin(_) => {}
            Msg::Frame(img, t) if img.width() == 0 => end_ms = t,
            Msg::Frame(img, t) => {
                side.check_disk(&mut disk, Instant::now());
                // 没有带结束时间的空帧时（录制线程卡住），至少录到最后一帧
                end_ms = end_ms.max(t);
                let img = if img.dimensions() == (w, h) {
                    img
                } else {
                    image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle)
                };
                let delta = if let Some(s) = shown.as_mut() {
                    delta_rect(s, &img)
                } else {
                    shown = Some(img.clone());
                    Some(full_rect(&img))
                };
                // 和上一帧一模一样：不出新帧，上一帧自然拉长
                let Some(delta) = delta else { continue };
                let frame = enc.prepare(delta);
                thumbs.offer(&img, t);
                if let Some((f, t0)) = pending.take() {
                    enc.write(f, t.saturating_sub(t0))?;
                    written += 1;
                }
                pending = Some((frame, t));
            }
            Msg::End => break,
        }
    }
    let Some((f, t0)) = pending.take() else {
        return Err(AppError::msg("没有录到画面"));
    };
    enc.write(f, end_ms.saturating_sub(t0).max(100))?;
    written += 1;
    enc.finish()?;
    Ok(Stats {
        frames: written,
        duration_ms: end_ms,
        width: w,
        height: h,
        thumbs: thumbs.list,
        disk_full: disk.full,
        ..Default::default()
    })
}

fn write_frame(
    enc: &mut gif::Encoder<BufWriter<File>>,
    mut frame: gif::Frame<'static>,
    ms: u64,
) -> AppResult<()> {
    // GIF 的时间单位是 10ms；小于 2 的浏览器会当成 10，反而变慢
    frame.delay = ((ms + 5) / 10).clamp(2, u64::from(u16::MAX)) as u16;
    enc.write_frame(&frame).map_err(gif_err)
}

/// 大块画面量化慢一点也没关系，但别拖住录制：面积大就用快一档的量化
fn speed_for(pixels: usize) -> i32 {
    if pixels > 800_000 {
        20
    } else {
        10
    }
}

/// 画面里变了的一块：位置、大小、像素（RGBA，没变的地方透明）
struct Delta {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// 第一帧：整张画面（不透明）
fn full_rect(img: &RgbaImage) -> Delta {
    let (w, h) = img.dimensions();
    let mut rgba = img.as_raw().clone();
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Delta {
        x: 0,
        y: 0,
        width: w,
        height: h,
        rgba,
    }
}

/// 每个通道差不超过这么多的像素不算变。抓屏时换色彩空间会带一点 ±1 的抖动，静止的画面相邻两帧
/// 也有一两千个像素差 1，散落在整个画面上 —— 不忽略的话每一帧的"变化范围"都被撑成整屏，静止的画面也整块
/// 重编（实测每帧比 Snow Shot 大十几倍）。差 3 以内肉眼看不出来，GIF 只有 256 色也表现不出来
const NOISE: u8 = 3;

/// 这个像素（`i` 是 RGBA 里的下标）和显示着的比算不算变了
fn changed(shown: &[u8], cur: &[u8], i: usize) -> bool {
    (0..3).any(|k| shown[i + k].abs_diff(cur[i + k]) > NOISE)
}

/// 和现在显示的画面（`shown`）比：只取变了的那块矩形，块里没变的像素设成透明（显示的还是之前的）。
/// 变了的像素写回 `shown`，没变的保持原样（慢慢变的颜色攒够了差值照样会更新）。完全没变返回 None。
fn delta_rect(shown: &mut RgbaImage, cur: &RgbaImage) -> Option<Delta> {
    let (w, h) = cur.dimensions();
    let row = (w * 4) as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0u32, 0u32);
    {
        let (sw, cw) = (shown.as_raw(), cur.as_raw());
        for y in 0..h {
            let start = y as usize * row;
            if sw[start..start + row] == cw[start..start + row] {
                continue;
            }
            let Some(first) = (0..w).find(|&x| changed(sw, cw, start + x as usize * 4)) else {
                continue;
            };
            let last = (0..w)
                .rev()
                .find(|&x| changed(sw, cw, start + x as usize * 4))
                .unwrap_or(first);
            x0 = x0.min(first);
            x1 = x1.max(last);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
    }
    if x1 < x0 || y1 < y0 {
        return None;
    }
    let (sw, sh) = (x1 - x0 + 1, y1 - y0 + 1);
    let mut buf = Vec::with_capacity((sw * sh * 4) as usize);
    let cw = cur.as_raw();
    let shown: &mut [u8] = shown;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let i = (y * w + x) as usize * 4;
            if changed(shown, cw, i) {
                buf.extend_from_slice(&[cw[i], cw[i + 1], cw[i + 2], 255]);
                shown[i..i + 3].copy_from_slice(&cw[i..i + 3]);
            } else {
                buf.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    Some(Delta {
        x: x0,
        y: y0,
        width: sw,
        height: sh,
        rgba: buf,
    })
}

/// 往视频里写画面：记着第一张和编码器没收下的
#[derive(Default)]
struct Pictures {
    /// 写进去几张
    written: u32,
    /// 编码器收不下、丢掉的最后一张（后面又写进去了就不要了）
    missed: Option<(RgbaImage, u64)>,
}

impl Pictures {
    /// `push` 返回写进去了没有。第一张真正写进去的算在第 0 毫秒：抓到它已经过去几十毫秒了，照实写的话
    /// 文件开头空着一截 —— 剪辑窗口打开时没有画面，导出以后那一截变成一张黑的
    fn put(
        &mut self,
        frame: RgbaImage,
        t: u64,
        thumbs: &mut Thumbs,
        push: impl FnOnce(&RgbaImage, u64) -> AppResult<bool>,
    ) -> AppResult<()> {
        let at = if self.written == 0 { 0 } else { t };
        if push(&frame, at)? {
            thumbs.offer(&frame, at);
            self.written += 1;
            self.missed = None;
        } else {
            self.missed = Some((frame, t));
        }
        Ok(())
    }
}

/// 视频编码线程：帧缩到输出尺寸（视频要偶数宽高，多半只是裁掉一个像素），交给 VideoWriter。
/// 和 GIF 一样：空帧（0×0）带结束时间，End 才算写完；没收到 End 就断开 = 取消，录制线程卡住被接手的除外。
fn encode_video(
    rx: Receiver<Msg>,
    path: &Path,
    (w, h): (u32, u32),
    fps: u32,
    options: platform::VideoOptions,
    side: EncodeSide,
) -> AppResult<Stats> {
    let mut writer = platform::VideoWriter::create(path, w, h, fps, options)?;
    let warnings = writer.warnings().to_vec();
    let mut disk = side.disk_watch(path);
    let mut pictures = Pictures::default();
    let mut end_ms = 0u64;
    let mut thumbs = Thumbs::new(side.thumbs);
    loop {
        match side.next(&rx) {
            Next::Msg(Msg::Origin(at)) => writer.start(at),
            Next::Msg(Msg::Frame(img, t)) => {
                side.took_frame();
                if img.width() == 0 {
                    end_ms = t;
                    continue;
                }
                side.check_disk(&mut disk, Instant::now());
                // 只差一两个像素（凑偶数）就直接裁，否则等比缩
                let frame = if img.width() < w + 2 && img.height() < h + 2 {
                    img
                } else {
                    image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle)
                };
                end_ms = end_ms.max(t);
                pictures.put(frame, t, &mut thumbs, |f, at| writer.push(f, at))?;
            }
            Next::Msg(Msg::End) => break,
            Next::WrapUp(ms) => {
                end_ms = end_ms.max(ms);
                break;
            }
            // 取消：文件不要了
            Next::Dropped => {
                drop(writer);
                let _ = std::fs::remove_file(path);
                return Err(dropped());
            }
        }
    }
    // 最后一张编码器没收下的话再给一次：结尾停在它上面；一张都没收下过的，没有它就等于什么都没录到
    if let Some((frame, t)) = pictures.missed.take() {
        pictures.put(frame, t, &mut thumbs, |f, at| writer.push(f, at))?;
    }
    let audio_tracks = writer.finish(end_ms)?;
    Ok(Stats {
        frames: pictures.written,
        duration_ms: end_ms,
        width: w,
        height: h,
        audio_tracks,
        warnings,
        thumbs: thumbs.list,
        disk_full: disk.full,
    })
}

// ───────────────────────── 剪辑 / 加进度条（动图） ─────────────────────────

/// 动图多大
fn animation_size(path: &Path, format: RecordFormat) -> AppResult<(u32, u32)> {
    if format == RecordFormat::Apng {
        let reader = png::Decoder::new(std::io::BufReader::new(File::open(path)?))
            .read_info()
            .map_err(|e| AppError::msg(format!("读取 APNG 失败：{e}")))?;
        return Ok((reader.info().width, reader.info().height));
    }
    let dec = gif::DecodeOptions::new()
        .read_info(std::io::BufReader::new(File::open(path)?))
        .map_err(gif_err)?;
    Ok((u32::from(dec.width()), u32::from(dec.height())))
}

/// 一帧帧读动图（GIF / APNG）：每帧叠好之后的整张画面和它显示多久（毫秒）。`f` 返回 false 就不再读了
fn read_animation(
    path: &Path,
    format: RecordFormat,
    mut f: impl FnMut(&RgbaImage, u64) -> bool,
) -> AppResult<()> {
    if format == RecordFormat::Apng {
        return crate::apng::read_frames(path, f);
    }
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut dec = opts
        .read_info(std::io::BufReader::new(File::open(path)?))
        .map_err(gif_err)?;
    let (w, h) = (u32::from(dec.width()), u32::from(dec.height()));
    let mut canvas = RgbaImage::new(w, h);
    while let Some(frame) = dec.read_next_frame().map_err(gif_err)? {
        let (fx, fy) = (u32::from(frame.left), u32::from(frame.top));
        let restore = (frame.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        // 透明像素保留底下的内容（我们自己录的 GIF 每块都是这样叠的）
        for (i, px) in frame.buffer.chunks_exact(4).enumerate() {
            let x = fx + i as u32 % u32::from(frame.width);
            let y = fy + i as u32 / u32::from(frame.width);
            if px[3] != 0 && x < w && y < h {
                canvas.put_pixel(x, y, image::Rgba([px[0], px[1], px[2], 255]));
            }
        }
        if !f(&canvas, u64::from(frame.delay) * 10) {
            break;
        }
        match frame.dispose {
            gif::DisposalMethod::Background => {
                for y in fy..(fy + u32::from(frame.height)).min(h) {
                    for x in fx..(fx + u32::from(frame.width)).min(w) {
                        canvas.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                    }
                }
            }
            gif::DisposalMethod::Previous => {
                if let Some(prev) = restore {
                    canvas = prev;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 送一帧去编码：给了进度条 / 播放时间就先画上
fn send_frame(
    tx: &SyncSender<Msg>,
    img: &RgbaImage,
    at: u64,
    decor: Option<&record_fx::Decor>,
    total: u64,
) -> bool {
    let mut frame = img.clone();
    if let Some(d) = decor {
        record_fx::draw_decor(&mut frame, d, at, total);
    }
    tx.send(Msg::Frame(frame, at)).is_ok()
}

/// 重新编码录好的动图：只留 `[start, end)` 一段、按倍速；`decor` 给了就每帧画上进度条 / 播放时间
/// （长时间不动的帧拆成一小段一小段，进度条才会走）。`total_ms` 是原来整段多长。
/// 还是只编码变了的块；帧间隔变得比 20ms 还短的帧合并掉（GIF 再短浏览器就当成 100ms 了）。
pub fn rework_animation(
    src: &Path,
    dst: &Path,
    format: RecordFormat,
    edit: platform::VideoEdit,
    total_ms: u64,
    looping: bool,
    decor: Option<record_fx::Decor>,
) -> AppResult<Stats> {
    let (w, h) = animation_size(src, format)?;
    let speed = edit.speed.clamp(0.25, 4.0);
    let (start, end) = (edit.start_ms, edit.end_ms.max(edit.start_ms + 1));
    let out_ms = |ms: u64| ((ms.saturating_sub(start)) as f64 / speed).round() as u64;
    let out_total = out_ms(end.min(total_ms.max(start + 1)));
    // 进度条每 100ms 走一格，播放时间每半秒换一次
    let step = match decor.map(|d| d.kind) {
        Some(record_fx::DecorKind::Bar) => 100,
        Some(record_fx::DecorKind::Time) => 500,
        None => u64::MAX,
    };
    let (tx, rx) = sync_channel::<Msg>(QUEUE);
    let out = dst.to_path_buf();
    let encoder = std::thread::Builder::new()
        .name("anim-edit".into())
        .spawn(move || encode(rx, &out, (w, h), format, looping, EncodeSide::default()))?;
    let mut t = 0u64;
    let mut last_sent: Option<u64> = None;
    // 开头之前的最后一帧：剪出来的第一帧要从它开始显示
    let mut before: Option<RgbaImage> = None;
    let deco = decor.as_ref();
    read_animation(src, format, |canvas, delay| {
        let (t0, t1) = (t, t + delay);
        t = t1;
        if t1 <= start {
            before = Some(canvas.clone());
            return true;
        }
        if t0 >= end {
            return false;
        }
        if let Some(first) = before.take() {
            if t0 > start {
                if !send_frame(&tx, &first, 0, deco, out_total) {
                    return false;
                }
                last_sent = Some(0);
            }
        }
        let (a, b) = (out_ms(t0.max(start)), out_ms(t1.min(end)));
        let mut at = a;
        loop {
            if !last_sent.is_some_and(|l| at < l + 20) {
                if !send_frame(&tx, canvas, at, deco, out_total) {
                    return false;
                }
                last_sent = Some(at);
            }
            at = at.saturating_add(step);
            if at >= b {
                break;
            }
        }
        true
    })?;
    if let Some(first) = before.take() {
        let _ = send_frame(&tx, &first, 0, deco, out_total);
    }
    let _ = tx.send(Msg::Frame(RgbaImage::new(0, 0), out_ms(end.min(t))));
    let _ = tx.send(Msg::End);
    drop(tx);
    encoder
        .join()
        .map_err(|_| AppError::msg("动图编码线程异常退出"))?
}

// ───────────────────────── 保存 ─────────────────────────

/// 把录好的文件挪到截图保存目录，按设置里的规则起名，重名就在后面加编号。返回挪到了哪。没挪成的话 `tmp` 不动
pub fn store(
    tmp: &Path,
    settings: &crate::settings::CaptureSettings,
    at: chrono::DateTime<chrono::Local>,
    ext: &str,
) -> std::io::Result<PathBuf> {
    let dir = capture::save_directory(settings);
    std::fs::create_dir_all(&dir)?;
    let stem = Path::new(&capture::file_name_at(settings, at))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "DATO OCR".into());
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stem}_{n}.{ext}"));
        n += 1;
    }
    // 临时目录可能和保存目录不在一个盘上，改名不行就复制
    let moved = std::fs::rename(tmp, &path).is_ok();
    if !moved {
        if let Err(err) = std::fs::copy(tmp, &path) {
            // 盘满了之类：拷了一半的别留在用户的文件夹里
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
    }
    crate::record_rescue::unmark(tmp);
    if !moved {
        let _ = std::fs::remove_file(tmp);
    }
    Ok(path)
}

/// 存到截图保存目录、放进剪贴板、提示一句。`tmp` 会被挪走
pub fn save(app: &AppHandle, tmp: &Path, stats: &Stats, format: RecordFormat) -> AppResult<()> {
    let settings = state(app).settings.read().capture.clone();
    let path = store(tmp, &settings, chrono::Local::now(), format.ext())?;
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    tracing::info!(
        frames = stats.frames,
        duration_ms = stats.duration_ms,
        width = stats.width,
        height = stats.height,
        size,
        ?format,
        "录制已保存"
    );
    // 截图库只认图片（GIF 也是图）；视频不进库
    if format == RecordFormat::Gif {
        if let Err(err) = crate::library::add_gif(app, &path) {
            tracing::warn!("GIF 存进截图库失败：{err}");
        }
    }
    // 诊断开关：自动化测试时不碰剪贴板（测试机的远程控制软件会把剪贴板同步到别的电脑）
    let skip_clipboard = std::env::var("CHENOCR_TEST_NO_CLIPBOARD").is_ok_and(|v| v == "1");
    let copied = !skip_clipboard
        && platform::clipboard_write(&ClipboardPayload::Files(vec![path.clone()])).is_ok();
    let secs = stats.duration_ms as f64 / 1000.0;
    let size = if size >= 1 << 20 {
        format!("{:.1} MB", size as f64 / f64::from(1 << 20))
    } else {
        format!("{} KB", (size >> 10).max(1))
    };
    let what = if copied {
        "已保存并复制"
    } else {
        "已保存"
    };
    // 设置里关了"导出完成后提示"就不提示
    if state(app).settings.read().record.notify_done {
        wm::toast(
            app,
            "success",
            format!("{}{what}（{secs:.1} 秒，{size}）", format.label()),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, c: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba(c))
    }

    #[test]
    fn video_preferences_are_independent_of_animation_limits() {
        let mut rec = crate::settings::RecordSettings::default();
        assert_eq!(RecordFormat::Mp4.time_limit(&rec).as_secs(), 3600);
        assert_eq!(video_encoding(&rec).quality, 70);
        assert_eq!(RecordFormat::Gif.time_limit(&rec).as_secs(), 60);
        assert_eq!(RecordFormat::Apng.time_limit(&rec).as_secs(), 60);
        rec.max_seconds = 900;
        rec.quality = 45;
        assert_eq!(RecordFormat::Mp4.time_limit(&rec).as_secs(), 900);
        assert_eq!(video_encoding(&rec).quality, 45);
    }

    #[test]
    fn sending_the_last_frame_never_waits_forever() {
        let short = Duration::from_millis(60);
        let (tx, rx) = sync_channel::<Msg>(1);
        assert!(send_within(&tx, Msg::End, short));
        // 队列满着、没人取：到点放弃
        let t = Instant::now();
        assert!(!send_within(&tx, Msg::End, short));
        assert!(t.elapsed() < Duration::from_secs(2));
        // 腾出了位置：放得进去
        let taker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let _ = rx.recv();
            rx
        });
        assert!(send_within(&tx, Msg::End, Duration::from_secs(5)));
        // 编码线程退出了：马上返回，不算卡住
        drop(taker.join().unwrap());
        assert!(send_within(&tx, Msg::End, Duration::from_secs(5)));
    }

    #[test]
    fn encoder_stops_waiting_when_the_recording_is_abandoned() {
        // 录制线程卡住了：发送端还在、也不会再来东西
        let (_tx, rx) = sync_channel::<Msg>(1);
        let stop = Arc::new(AtomicU8::new(CANCEL));
        let side = EncodeSide {
            stop: Some(stop),
            ..EncodeSide::default()
        };
        assert!(matches!(side.next(&rx), Next::Dropped));
    }

    #[test]
    fn stall_decisions() {
        let max = Duration::from_secs(20);
        // 正在录的等满 20 秒；已经按了停止、丢掉的 5 秒就不等了
        assert_eq!(stall_limit(RUNNING, max), max);
        assert_eq!(stall_limit(FINISH, max), STOP_STALLED_AFTER);
        assert_eq!(stall_limit(CANCEL, max), STOP_STALLED_AFTER);
        // 只有用户自己说了不要的才丢，别的都存下来
        assert_eq!(after_stall(RUNNING), SALVAGE);
        assert_eq!(after_stall(FINISH), SALVAGE);
        assert_eq!(after_stall(CANCEL), CANCEL);
    }

    #[test]
    fn stopping_before_the_first_frame_is_not_an_error() {
        // 等摄像头时就按了停止：没录到，录制框留着（开了先剪辑也没有东西可剪）
        let empty = Ending::of(FINISH, 0);
        assert!(matches!(empty, Ending::Empty));
        assert!(empty.keeps_frame(false) && empty.keeps_frame(true));
        // 录到了的照旧
        let done = Ending::of(FINISH, 1);
        assert!(matches!(done, Ending::Finished));
        assert!(done.keeps_frame(false) && !done.keeps_frame(true));
        // 说了不要的，有没有录到都是不要
        assert!(matches!(Ending::of(CANCEL, 0), Ending::Discarded));
        assert!(!Ending::of(CANCEL, 5).keeps_frame(false));
        // 没人叫停就停了，是编码那边先退出了：不能当成没录到，得把原因报出来
        assert!(matches!(Ending::of(RUNNING, 0), Ending::Finished));
    }

    #[test]
    fn an_empty_recording_leaves_no_file_and_no_encoder_error() {
        let path = std::env::temp_dir().join(format!("dato-gif-empty-{}.gif", std::process::id()));
        let (tx, rx) = sync_channel::<Msg>(1);
        tx.send(Msg::Origin(Instant::now())).unwrap();
        drop(tx);
        let side = EncodeSide {
            stop: Some(Arc::new(AtomicU8::new(FINISH))),
            ..EncodeSide::default()
        };
        let Err(err) = encode(rx, &path, (8, 8), RecordFormat::Gif, true, side) else {
            panic!("一帧都没有，不该写出文件");
        };
        assert!(is_dropped(&err));
        assert!(!path.exists());
        // 编码自己出的错要分得出来
        assert!(!is_dropped(&gif_err("x")));
    }

    #[test]
    fn the_first_picture_written_starts_at_zero() {
        // 编码器这几帧收不收，和写进去的时间
        let run = |frames: &[(u64, bool)]| {
            let mut thumbs = Thumbs::new(true);
            let mut pictures = Pictures::default();
            let mut wrote = Vec::new();
            for &(t, takes) in frames {
                let put = pictures.put(solid(4, 4, [t as u8, 0, 0, 255]), t, &mut thumbs, |f, at| {
                    if takes {
                        wrote.push((at, f.get_pixel(0, 0).0[0]));
                    }
                    Ok(takes)
                });
                put.unwrap();
            }
            let starts: Vec<u64> = thumbs.list.iter().map(|t| t.ms).collect();
            (wrote, pictures.written, pictures.missed.map(|m| m.1), starts)
        };
        assert_eq!(
            run(&[(40, true), (80, true)]),
            (vec![(0, 40), (80, 80)], 2, None, vec![0])
        );
        // 开头两张没收下：真正写进去的那一张从 0 开始，缩略图也是
        assert_eq!(
            run(&[(40, false), (80, false), (120, true), (160, true)]),
            (vec![(0, 120), (160, 160)], 2, None, vec![0])
        );
        // 结尾没收下的记着，收尾时再给一次；一张都没收下的也是
        assert_eq!(run(&[(40, true), (80, false)]).2, Some(80));
        assert_eq!(run(&[(40, false), (80, false)]), (vec![], 0, Some(80), vec![]));
    }

    #[test]
    fn a_nearly_full_disk_stops_and_saves() {
        const GB: u64 = 1 << 30;
        // 平时剩 1 GB 就停；本来就没剩多少的，最多用掉一半
        assert_eq!(disk_floor(80 * GB), GB);
        assert_eq!(disk_floor(GB), GB / 2);

        // 这个盘现在剩多少
        static FREE: AtomicU64 = AtomicU64::new(80 * GB);
        FREE.store(80 * GB, Ordering::SeqCst);
        let watch = |stop: u8| {
            let stop = Arc::new(AtomicU8::new(stop));
            let side = EncodeSide {
                stop: Some(stop.clone()),
                free_space: Some(|dir| {
                    assert_eq!(dir, Path::new("/录像"));
                    Some(FREE.load(Ordering::SeqCst))
                }),
                ..EncodeSide::default()
            };
            (side.disk_watch(Path::new("/录像/rec-1-1.mp4")), side, stop)
        };
        let (mut disk, side, stop) = watch(RUNNING);
        let (mut done, asked, cancel) = watch(CANCEL);
        let at = |s| Instant::now() + Duration::from_secs(s);
        side.check_disk(&mut disk, at(6));
        assert_eq!((disk.full, stop.load(Ordering::SeqCst)), (false, RUNNING));
        FREE.store(GB - 1, Ordering::SeqCst);
        // 还没到看的时候
        side.check_disk(&mut disk, at(8));
        assert!(!disk.full);
        // 停下、要保存，和到了时长一样
        side.check_disk(&mut disk, at(12));
        assert_eq!((disk.full, stop.load(Ordering::SeqCst)), (true, FINISH));
        // 用户已经说了不要的，不改成保存
        asked.check_disk(&mut done, at(12));
        assert_eq!((done.full, cancel.load(Ordering::SeqCst)), (false, CANCEL));
        // 剪辑时重新编码：没有录制可停，不盯
        let mut none = EncodeSide::default().disk_watch(Path::new("/录像/a.gif"));
        EncodeSide::default().check_disk(&mut none, at(60));
        assert!(!none.full);
    }

    /// 录完还要混音、剪辑的，得给导出的那一份也留出地方：不然刚因为盘快满停下，接着的导出就把盘写满
    #[test]
    fn a_recording_that_will_be_exported_leaves_room_for_the_copy() {
        const GB: u64 = 1 << 30;
        assert_eq!(stop_at(GB, 3 * GB, false), GB);
        assert_eq!(stop_at(GB, 3 * GB, true), 4 * GB);

        // 录像写了 100 字节，盘剩 1 GB 又 50 字节
        let file = std::env::temp_dir().join(format!("dato-disk-watch-{}.mp4", std::process::id()));
        std::fs::write(&file, [0u8; 100]).unwrap();
        for (export_after, stops) in [(false, false), (true, true)] {
            let side = EncodeSide {
                stop: Some(Arc::new(AtomicU8::new(RUNNING))),
                free_space: Some(|_| Some(GB + 50)),
                export_after,
                ..EncodeSide::default()
            };
            let mut disk = side.disk_watch(&file);
            disk.floor = Some(GB);
            side.check_disk(&mut disk, Instant::now() + DISK_EVERY);
            assert_eq!(disk.full, stops, "录完还要导出：{export_after}");
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn free_space_of_a_real_folder() {
        let dir = std::env::temp_dir();
        assert!(platform::free_space(&dir).is_some_and(|free| free > 0));
        assert_eq!(platform::free_space(&dir.join("没有这个目录/里面")), None);
    }

    #[test]
    fn a_recording_taken_away_is_left_alone() {
        assert!(gone(SALVAGE) && gone(CANCEL));
        // 按了停止的还要把这一拍录完
        assert!(!gone(RUNNING) && !gone(FINISH));
    }

    /// 一次正在进行的录制，录制线程 `idle` 之前动过
    fn active(session_id: u64, stop: u8, idle: Duration) -> Active {
        let beat = Instant::now().checked_sub(idle).unwrap();
        let bounds = PhysicalRect::new(0, 0, 1920, 1080);
        Active {
            monitor: MonitorInfo {
                id: MonitorId(1),
                name: String::new(),
                bounds,
                work_area: bounds,
                scale_factor: 1.0,
                is_primary: true,
            },
            rect: bounds,
            regions: Regions::default(),
            interactive: false,
            log: SwitchLog::default(),
            capturable: false,
            suspended: false,
            stop: Arc::new(AtomicU8::new(stop)),
            moved: None,
            session_id,
            began: beat,
            beat,
            started: beat.checked_sub(Duration::from_secs(3)),
            cut: Arc::default(),
            footage: None,
            _awake: None,
        }
    }

    /// `ACTIVE` 全程序只有一份，要动它的都放在这一个测试里
    #[test]
    fn whoever_takes_the_recording_owns_it() {
        let max = Duration::from_secs(20);
        // 正在录、才卡了 6 秒：还不动它；按了停止的 6 秒就不等了
        let a = active(7, RUNNING, Duration::from_secs(6));
        let stop = a.stop.clone();
        *ACTIVE.lock() = Some(a);
        assert_eq!((session_id(), running_session()), (Some(7), Some(7)));
        assert!(detach_if_stalled(max).is_none());
        finish();
        // 停了还没收完：会话还是它的，但不能再在上面开截图
        assert_eq!((session_id(), running_session()), (Some(7), None));
        // 会话被收掉：已经说了要保存，不改成丢掉
        assert!(!cancel_with_session(7));
        assert_eq!(stop.load(Ordering::SeqCst), FINISH);
        let taken = detach_if_stalled(max).unwrap();
        assert_eq!(taken.stop.load(Ordering::SeqCst), SALVAGE);
        assert_eq!(taken.cut.load(Ordering::SeqCst), 3000);
        // 录制线程这时醒过来：已经不归它了，也动不了后来的那一段
        assert!(release(&stop).is_none());
        *ACTIVE.lock() = Some(active(8, RUNNING, Duration::ZERO));
        assert!(release(&stop).is_none());
        assert!(with_mine(&stop, |_| ()).is_none());
        assert_eq!(session_id(), Some(8));
        // 还在录时会话被收掉：别人的会话不算，自己的跟着丢掉
        assert!(!cancel_with_session(7));
        assert!(cancel_with_session(8));
        assert_eq!(running_session(), None);
        // 页面收会话（渲染出错）：停下并保存，之后收会话不会再改成丢掉
        *ACTIVE.lock() = Some(active(9, RUNNING, Duration::ZERO));
        assert!(!finish_with_session(8));
        assert!(finish_with_session(9));
        assert!(!cancel_with_session(9));
        assert_eq!(
            ACTIVE.lock().as_ref().unwrap().stop.load(Ordering::SeqCst),
            FINISH
        );
        // 用户自己说了不要的，卡住了照样不要
        *ACTIVE.lock() = Some(active(8, CANCEL, Duration::ZERO));
        let mut guard = ACTIVE.lock();
        guard.as_mut().unwrap().beat = Instant::now().checked_sub(Duration::from_secs(6)).unwrap();
        drop(guard);
        let taken = detach_if_stalled(max).unwrap();
        assert_eq!(taken.stop.load(Ordering::SeqCst), CANCEL);
        assert!(!is_active());
    }

    /// 录制线程卡住时编码线程的样子：两帧已经排进队列，之后再也不来东西、也不断开
    fn stuck_encoder(
        path: &Path,
        stop: u8,
    ) -> (
        SyncSender<Msg>,
        std::thread::JoinHandle<AppResult<Stats>>,
    ) {
        let (tx, rx) = sync_channel(8);
        let mut b = solid(40, 30, [10, 20, 30, 255]);
        tx.send(Msg::Frame(b.clone(), 0)).unwrap();
        b.put_pixel(3, 3, image::Rgba([255, 255, 255, 255]));
        tx.send(Msg::Frame(b, 200)).unwrap();
        let side = EncodeSide {
            stop: Some(Arc::new(AtomicU8::new(stop))),
            cut: Arc::new(AtomicU64::new(900)),
            ..EncodeSide::default()
        };
        let p = path.to_path_buf();
        let h = std::thread::spawn(move || {
            encode(rx, &p, (40, 30), RecordFormat::Gif, true, side)
        });
        (tx, h)
    }

    #[test]
    fn a_stalled_recording_keeps_what_was_recorded() {
        let path = std::env::temp_dir().join(format!("dato-gif-stall-{}.gif", std::process::id()));
        // 发送端一直握着、不断开：看到"就此收尾"就把录到的写完，长度算到录制线程最后动的那一刻
        let (tx, h) = stuck_encoder(&path, SALVAGE);
        assert!(finished_within(&h, Duration::from_secs(10)));
        let stats = h.join().unwrap().unwrap();
        assert_eq!((stats.frames, stats.duration_ms), (2, 900));
        assert_eq!(
            delays_and_reds(&path).iter().map(|g| g.0).collect::<Vec<_>>(),
            vec![20, 70]
        );
        drop(tx);
        // 录制线程后来醒了、直接断开：不能当成取消
        let (tx, h) = stuck_encoder(&path, SALVAGE);
        drop(tx);
        assert_eq!(h.join().unwrap().unwrap().frames, 2);
        assert!(path.exists());
        // 用户点了丢掉的照样丢，文件也删掉
        let (tx, h) = stuck_encoder(&path, CANCEL);
        assert!(h.join().unwrap().is_err());
        assert!(!path.exists());
        drop(tx);
    }

    /// 视频也一样：录制线程卡住时，已经编进去的画面收尾成一个能放的文件
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "要用系统的视频编码器：cargo test --lib stalled_video -- --ignored"]
    fn a_stalled_video_is_playable() {
        let path = std::env::temp_dir().join(format!("dato-mp4-stall-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (tx, rx) = sync_channel(8);
        tx.send(Msg::Origin(Instant::now())).unwrap();
        for i in 0..5u8 {
            let img = solid(64, 48, [i * 40, 20, 30, 255]);
            tx.send(Msg::Frame(img, u64::from(i) * 100)).unwrap();
        }
        let stop = Arc::new(AtomicU8::new(RUNNING));
        let side = EncodeSide {
            stop: Some(stop.clone()),
            cut: Arc::new(AtomicU64::new(1200)),
            ..EncodeSide::default()
        };
        let options = platform::VideoOptions {
            system_audio: false,
            microphone: false,
            encoding: video_encoding(&Default::default()),
        };
        let p = path.clone();
        let h = std::thread::spawn(move || encode_video(rx, &p, (64, 48), 30, options, side));
        std::thread::sleep(Duration::from_millis(300));
        // 发送端一直握着：看门狗换掉标记之后它才收尾
        assert!(!h.is_finished());
        stop.store(SALVAGE, Ordering::SeqCst);
        assert!(finished_within(&h, Duration::from_secs(20)));
        let stats = h.join().unwrap().unwrap();
        assert_eq!((stats.frames, stats.duration_ms), (5, 1200));
        assert!(std::fs::metadata(&path).unwrap().len() > 500);
        drop(tx);
        let _ = std::fs::remove_file(&path);
    }

    /// 真录时第一帧总是晚几十毫秒才到：文件从第 0 毫秒就有画面，从开头剪一段导出来也不是黑的
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "要用系统的视频编码器：cargo test --lib first_video_frame -- --ignored"]
    fn first_video_frame_is_there_from_the_start() {
        let dir = std::env::temp_dir();
        let raw = dir.join(format!("dato-mp4-first-{}.mp4", std::process::id()));
        let cut = dir.join(format!("dato-mp4-first-cut-{}.mp4", std::process::id()));
        let (tx, rx) = sync_channel(8);
        tx.send(Msg::Origin(Instant::now())).unwrap();
        for (t, color) in [(40, [210, 90, 30, 255]), (80, [30, 90, 210, 255])] {
            tx.send(Msg::Frame(solid(1280, 720, color), t)).unwrap();
        }
        tx.send(Msg::Frame(RgbaImage::new(0, 0), 600)).unwrap();
        tx.send(Msg::End).unwrap();
        let encoding = video_encoding(&Default::default());
        let options = platform::VideoOptions { system_audio: false, microphone: false, encoding };
        let side = EncodeSide { thumbs: true, ..EncodeSide::default() };
        let stats = encode_video(rx, &raw, (1280, 720), 30, options, side).unwrap();
        assert_eq!((stats.frames, stats.duration_ms, stats.thumbs[0].ms), (2, 600, 0));
        let edit = platform::VideoEdit { start_ms: 0, end_ms: 400, speed: 2.0 };
        platform::export_video(&raw, &cut, edit, encoding, true).unwrap();
        for (file, ms) in [(&raw, 600.0), (&cut, 200.0)] {
            let got = platform::probe_video(file);
            assert!((got.ms - ms).abs() < 4.0, "{}", got.ms);
            let (at, [r, g, b]) = got.frames[0];
            assert_eq!(at, 0.0);
            assert!(r > 190 && g.abs_diff(90) < 20 && b < 50, "{r} {g} {b}");
            let _ = std::fs::remove_file(file);
        }
    }

    /// 等摄像头时就按了停止：一帧都没有的视频直接丢掉，不留文件，也不当成编码出错
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "要用系统的视频编码器：cargo test --lib empty_video -- --ignored"]
    fn an_empty_video_is_dropped() {
        let path = std::env::temp_dir().join(format!("dato-mp4-empty-{}.mp4", std::process::id()));
        let (tx, rx) = sync_channel::<Msg>(1);
        tx.send(Msg::Origin(Instant::now())).unwrap();
        drop(tx);
        let side = EncodeSide {
            stop: Some(Arc::new(AtomicU8::new(FINISH))),
            ..EncodeSide::default()
        };
        let options = platform::VideoOptions {
            system_audio: false,
            microphone: false,
            encoding: video_encoding(&Default::default()),
        };
        let Err(err) = encode_video(rx, &path, (64, 48), 30, options, side) else {
            panic!("一帧都没有，不该写出文件");
        };
        assert!(is_dropped(&err));
        assert!(!path.exists());
    }

    #[test]
    fn stats_end_at_the_last_frame_when_nobody_says_when() {
        // 看门狗不知道录到哪儿（还没开始计时就卡住了）：至少算到最后一帧，时长不能是 0
        let path = std::env::temp_dir().join(format!("dato-gif-last-{}.gif", std::process::id()));
        let (tx, rx) = sync_channel(8);
        tx.send(Msg::Frame(solid(8, 8, [1, 2, 3, 255]), 0)).unwrap();
        // 和上一帧一样的帧不出新帧，但时间照算
        tx.send(Msg::Frame(solid(8, 8, [1, 2, 3, 255]), 700)).unwrap();
        drop(tx);
        let side = EncodeSide {
            stop: Some(Arc::new(AtomicU8::new(SALVAGE))),
            ..EncodeSide::default()
        };
        let stats = encode(rx, &path, (8, 8), RecordFormat::Gif, true, side).unwrap();
        assert_eq!((stats.frames, stats.duration_ms), (1, 700));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn identical_frames_produce_no_delta() {
        let mut a = solid(40, 30, [10, 20, 30, 255]);
        let b = a.clone();
        assert!(delta_rect(&mut a, &b).is_none());
    }

    #[test]
    fn capture_noise_is_not_a_change() {
        // 抓屏换色彩空间带的 ±1 抖动散在各处：不算变，不出帧
        let mut a = solid(40, 30, [10, 20, 30, 255]);
        let mut b = a.clone();
        for (x, y) in [(0, 0), (39, 29), (20, 3), (7, 25)] {
            b.put_pixel(x, y, image::Rgba([11, 19, 31, 255]));
        }
        assert!(delta_rect(&mut a, &b).is_none());
        // 一点点攒起来的变化够大了照样更新
        let c = solid(40, 30, [18, 20, 30, 255]);
        let f = delta_rect(&mut a, &c).unwrap();
        assert_eq!((f.width, f.height), (40, 30));
        assert_eq!(a.get_pixel(0, 0).0, [18, 20, 30, 255]);
    }

    #[test]
    fn delta_covers_only_the_changed_box() {
        let mut a = solid(40, 30, [10, 20, 30, 255]);
        let mut b = a.clone();
        b.put_pixel(5, 7, image::Rgba([200, 0, 0, 255]));
        b.put_pixel(12, 9, image::Rgba([0, 200, 0, 255]));
        let f = delta_rect(&mut a, &b).unwrap();
        assert_eq!((f.x, f.y, f.width, f.height), (5, 7, 8, 3));
        // 块里没变的像素是透明的
        assert!(f.rgba.chunks_exact(4).any(|p| p[3] == 0));
    }

    #[test]
    fn encodes_a_playable_gif() {
        let dir = std::env::temp_dir().join(format!("dato-gif-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.gif");
        let (tx, rx) = sync_channel(8);
        let p = path.clone();
        let h = std::thread::spawn(move || {
            encode(
                rx,
                &p,
                (40, 30),
                RecordFormat::Gif,
                true,
                Default::default(),
            )
        });
        let a = solid(40, 30, [10, 20, 30, 0]);
        let mut b = a.clone();
        b.put_pixel(3, 3, image::Rgba([255, 255, 255, 0]));
        tx.send(Msg::Frame(a.clone(), 0)).unwrap();
        tx.send(Msg::Frame(a, 100)).unwrap(); // 一样的帧，不出新帧
        tx.send(Msg::Frame(b, 200)).unwrap();
        tx.send(Msg::Frame(RgbaImage::new(0, 0), 500)).unwrap();
        tx.send(Msg::End).unwrap();
        let stats = h.join().unwrap().unwrap();
        assert_eq!(stats.frames, 2);
        // 读回来：两帧，第一帧持续 200ms，第二帧 300ms
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut dec = opts.read_info(File::open(&path).unwrap()).unwrap();
        let mut delays = Vec::new();
        while let Some(f) = dec.read_next_frame().unwrap() {
            delays.push(f.delay);
        }
        assert_eq!(delays, vec![20, 30]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 录一段 GIF：每 100ms 一帧，第 i 帧左上角那个像素的红色是 i
    fn sample_gif(path: &Path, frames: u8) {
        let (tx, rx) = sync_channel(64);
        let p = path.to_path_buf();
        let h = std::thread::spawn(move || {
            encode(
                rx,
                &p,
                (20, 10),
                RecordFormat::Gif,
                true,
                Default::default(),
            )
        });
        for i in 0..frames {
            let mut img = solid(20, 10, [0, 0, 0, 255]);
            img.put_pixel(0, 0, image::Rgba([i * 10, 0, 0, 255]));
            tx.send(Msg::Frame(img, u64::from(i) * 100)).unwrap();
        }
        tx.send(Msg::Frame(RgbaImage::new(0, 0), u64::from(frames) * 100))
            .unwrap();
        tx.send(Msg::End).unwrap();
        h.join().unwrap().unwrap();
    }

    fn delays_and_reds(path: &Path) -> Vec<(u16, u8)> {
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut dec = opts.read_info(File::open(path).unwrap()).unwrap();
        let mut out = Vec::new();
        let mut red = 0;
        while let Some(f) = dec.read_next_frame().unwrap() {
            // 左上角像素在这一块里、不透明时才是新值
            if f.left == 0 && f.top == 0 && f.buffer[3] != 0 {
                red = f.buffer[0];
            }
            out.push((f.delay, red));
        }
        out
    }

    #[test]
    fn edit_gif_trims_and_speeds_up() {
        let dir = std::env::temp_dir().join(format!("dato-gif-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dst) = (dir.join("a.gif"), dir.join("b.gif"));
        sample_gif(&src, 10);
        // 只要 250ms..650ms（第 2 帧后半到第 6 帧前半），2 倍速
        let stats = rework_animation(
            &src,
            &dst,
            RecordFormat::Gif,
            platform::VideoEdit {
                start_ms: 250,
                end_ms: 650,
                speed: 2.0,
            },
            1000,
            true,
            None,
        )
        .unwrap();
        assert_eq!(stats.duration_ms, 200);
        let got = delays_and_reds(&dst);
        // 第 2 帧剩 50ms → 25ms，第 3~5 帧各 100ms → 50ms；最后一帧编码器至少给 100ms（循环播放时别一闪而过）
        assert_eq!(
            got.iter().map(|g| g.1).collect::<Vec<_>>(),
            vec![20, 30, 40, 50, 60]
        );
        assert_eq!(
            got.iter().map(|g| g.0).collect::<Vec<_>>(),
            vec![3, 5, 5, 5, 10]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apng_records_and_gets_a_progress_bar() {
        let dir = std::env::temp_dir().join(format!("dato-apng-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dst) = (dir.join("a.png"), dir.join("b.png"));
        let (tx, rx) = sync_channel(8);
        let p = src.clone();
        let h = std::thread::spawn(move || {
            encode(
                rx,
                &p,
                (40, 30),
                RecordFormat::Apng,
                true,
                Default::default(),
            )
        });
        tx.send(Msg::Frame(solid(40, 30, [255, 255, 255, 255]), 0))
            .unwrap();
        tx.send(Msg::Frame(solid(40, 30, [250, 250, 250, 255]), 500))
            .unwrap();
        tx.send(Msg::Frame(RgbaImage::new(0, 0), 1000)).unwrap();
        tx.send(Msg::End).unwrap();
        let stats = h.join().unwrap().unwrap();
        assert_eq!((stats.frames, stats.duration_ms), (2, 1000));
        // 加进度条：一秒拆成十来帧，最后一帧的条几乎走满
        let decor = record_fx::Decor {
            kind: record_fx::DecorKind::Bar,
            color: [255, 0, 0, 255],
        };
        let out = rework_animation(
            &src,
            &dst,
            RecordFormat::Apng,
            platform::VideoEdit {
                start_ms: 0,
                end_ms: 1000,
                speed: 1.0,
            },
            1000,
            true,
            Some(decor),
        )
        .unwrap();
        assert!(out.frames >= 8);
        let mut last = None;
        crate::apng::read_frames(&dst, |img, _| {
            last = Some(img.clone());
            true
        })
        .unwrap();
        let last = last.unwrap();
        assert_eq!(last.get_pixel(30, 29).0, [255, 0, 0, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_scale_fits_the_resolution_box() {
        // 2560×1440 的区域：1080p → 1920×1080，720p → 1280×720，原始不缩
        assert!((output_scale(RecordFormat::Mp4, "1080p", 2560, 1440) - 0.75).abs() < 1e-9);
        assert!((output_scale(RecordFormat::Mp4, "720p", 2560, 1440) - 0.5).abs() < 1e-9);
        assert_eq!(output_scale(RecordFormat::Mp4, "original", 2560, 1440), 1.0);
        // 竖着的区域装进 1080×1920
        assert!((output_scale(RecordFormat::Mp4, "1080p", 1440, 2560) - 0.75).abs() < 1e-9);
        // 比上限小的不放大
        assert_eq!(output_scale(RecordFormat::Mp4, "720p", 800, 600), 1.0);
        assert!((output_scale(RecordFormat::Gif, "original", 3200, 1000) - 0.5).abs() < 1e-9);
        // GIF 默认 720p：retina 上 1600×1000 的选区缩到 1152×720；480p 装进 854×480
        assert!((output_scale(RecordFormat::Gif, "720p", 1600, 1000) - 0.72).abs() < 1e-9);
        assert!((output_scale(RecordFormat::Gif, "480p", 1600, 800) - 854.0 / 1600.0).abs() < 1e-9);
    }

    #[test]
    fn dropping_the_sender_without_end_cancels() {
        let path = std::env::temp_dir().join(format!("dato-gif-cancel-{}.gif", std::process::id()));
        let (tx, rx) = sync_channel(8);
        tx.send(Msg::Frame(solid(8, 8, [1, 2, 3, 255]), 0)).unwrap();
        drop(tx);
        assert!(encode(
            rx,
            &path,
            (8, 8),
            RecordFormat::Gif,
            true,
            Default::default()
        )
        .is_err());
        let _ = std::fs::remove_file(&path);
    }
}
