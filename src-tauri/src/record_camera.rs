//! 录屏时叠在角落的摄像头画面：什么时候开、画面算不算数、什么时候关。
//!
//! 设备的开和关都可能很慢，甚至卡住不返回（驱动没响应、刚被拔掉），所以全在自己的线程上做，录制线程只来取
//! 最新的一张：开得慢不耽误开始录，关不掉也不耽误录制收尾、换界面。
//!
//! 画面算不算数（`Gate`）：
//! - 摄像头刚打开的头几帧、镜头盖着时是全黑的，画出来就是一个带白边的黑圈，所以第一张有内容的画面到来之前
//!   当作没有。只看开头：录到一半画面变暗（关了灯、手挡住）照常画，不然圈会一闪一闪的
//! - 超过一秒没有新画面就是断开了，不再画（两个平台断开时都不会有别的通知，只是不再来帧）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::platform::{self, MediaAccess, MediaKind};
use crate::{events, wm};

/// 多久没有新画面算断开
const STALE_AFTER: Duration = Duration::from_secs(1);
/// 打开了却一直没有能用的画面，多久提示一次
const NO_PICTURE_AFTER: Duration = Duration::from_secs(6);
/// 等上一次用的摄像头放开最多等多久（平台那边关设备最多等 2 秒，探测最多几秒）
const DEVICE_WAIT: Duration = Duration::from_secs(5);
/// 没开成时再试几次、隔多久：上一段刚关，设备可能还没放开
const OPEN_RETRIES: u32 = 2;
const RETRY_EVERY: Duration = Duration::from_millis(700);
/// 开着时多久看一眼录制是不是已经停了（见 `Feed::open` 的 `over`）
const OVER_EVERY: Duration = Duration::from_millis(500);
/// 探测：打开之后最多等多久出画面（不少摄像头要预热一两秒）
const PROBE_WAIT: Duration = Duration::from_secs(4);
/// 探测用的画面边长，看得出是不是全黑就行
const PROBE_SIZE: u32 = 64;

/// 三个颜色都不超过这个亮度算黑（盖着镜头时有噪点，不是纯 0）
const BLACK: u8 = 24;

/// 摄像头同一时刻只开一次：探测、上一段录制还没关完时，下一段在自己的线程上等
static DEVICE: Mutex<()> = Mutex::new(());
/// 正在录的那一段开着摄像头
static RECORDING: AtomicBool = AtomicBool::new(false);

// ───────────────────────── 画面算不算数 ─────────────────────────

/// 几乎全黑：比 `BLACK` 亮的像素不到两百分之一
pub fn is_blank(img: &RgbaImage) -> bool {
    let total = img.width() as usize * img.height() as usize;
    let bright = img
        .pixels()
        .filter(|p| p.0[..3].iter().any(|&c| c > BLACK))
        .count();
    bright * 200 < total.max(1)
}

/// 摄像头没有画面了的两种情况
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trouble {
    /// 打开了，一直没有能用的画面
    NoPicture,
    /// 本来有，断了
    Lost,
}

#[derive(Default)]
struct Gate {
    /// 摄像头打开的时刻（还在打开时没有）
    opened: Option<Instant>,
    /// 最近一张能用的画面什么时候来的
    last: Option<Instant>,
}

impl Gate {
    /// 来了一张画面，要不要用。`blank` 只在第一张能用的画面之前问
    fn accept(&mut self, now: Instant, blank: impl FnOnce() -> bool) -> bool {
        if self.last.is_none() && blank() {
            return false;
        }
        self.last = Some(now);
        true
    }

    /// 现在有没有画面
    fn live(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|t| now.saturating_duration_since(t) <= STALE_AFTER)
    }

    fn trouble(&self, now: Instant) -> Option<Trouble> {
        match (self.last, self.opened) {
            (Some(_), _) => (!self.live(now)).then_some(Trouble::Lost),
            (None, Some(at)) => {
                (now.saturating_duration_since(at) > NO_PICTURE_AFTER).then_some(Trouble::NoPicture)
            }
            (None, None) => None,
        }
    }
}

#[derive(Default)]
struct Slot {
    gate: Gate,
    image: Option<Arc<RgbaImage>>,
    /// 摄像头线程已经退出：打不开、录制停了。不会再有画面了，别再等（见 `Feed::wait_picture`）
    over: bool,
}

fn offer(slot: &Mutex<Slot>, img: RgbaImage) {
    let mut slot = slot.lock();
    if slot.gate.accept(Instant::now(), || is_blank(&img)) {
        slot.image = Some(Arc::new(img));
    }
}

// ───────────────────────── 录制时用的一路画面 ─────────────────────────

/// 录制中的摄像头画面。丢掉就关（在它自己的线程上关，不等）
pub struct Feed {
    slot: Arc<Mutex<Slot>>,
    /// 提示过用户了（只提示一次）
    told: bool,
    /// 丢掉它，摄像头线程就收到断开、去关设备
    _alive: Sender<()>,
}

impl Feed {
    /// 马上返回，摄像头在后台打开；打开之前、出画面之前 `latest` 都是 None。
    /// `over`：录制停了没有。平时丢掉 `Feed` 就关；录制线程卡在抓屏里、这段被当作丢掉时没人来丢它，
    /// 靠这个知道该关了，不然摄像头一直亮着，下一段也打不开
    pub fn open(app: &AppHandle, size: u32, over: impl Fn() -> bool + Send + 'static) -> Self {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let (alive, closed) = channel::<()>();
        let (app, shared) = (app.clone(), slot.clone());
        let spawned = std::thread::Builder::new()
            .name("record-camera".into())
            .spawn(move || {
                hold(&app, size, &shared, &|wait| {
                    over() || is_closed(&closed, wait)
                });
                shared.lock().over = true;
            });
        if let Err(err) = spawned {
            tracing::error!("摄像头线程没起来：{err}");
            slot.lock().over = true;
        }
        Self {
            slot,
            told: false,
            _alive: alive,
        }
    }

    /// 最新的一张画面。第一张有内容的画面到来之前、断开之后是 None
    pub fn latest(&self, now: Instant) -> Option<Arc<RgbaImage>> {
        let slot = self.slot.lock();
        slot.gate.live(now).then(|| slot.image.clone()).flatten()
    }

    /// 开始计时之前等第一张能用的画面，不然成片开头缺一截人像。最多等 `max`；打不开了、`stopped`
    /// （按了停止 / 丢掉）就不等了。返回等到没有。每 15ms 问一次 `stopped`，录制线程顺便在里面照看工具条
    pub fn wait_picture(&self, max: Duration, stopped: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + max;
        loop {
            let now = Instant::now();
            {
                let slot = self.slot.lock();
                if slot.gate.live(now) {
                    return true;
                }
                if slot.over {
                    return false;
                }
            }
            if now >= deadline || stopped() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// 录制线程每一拍看一眼：断开了、一直没画面就提示一次（录制照常继续）
    pub fn watch(&mut self, app: &AppHandle, now: Instant) {
        if self.told {
            return;
        }
        let Some(trouble) = self.slot.lock().gate.trouble(now) else {
            return;
        };
        self.told = true;
        tracing::warn!(?trouble, "录制中摄像头没有画面，录制继续");
        report(
            app,
            match trouble {
                Trouble::NoPicture => "摄像头没有画面，录制继续".into(),
                Trouble::Lost => "摄像头断开了，录制继续".into(),
            },
        );
    }
}

/// 提示用户，并告诉页面摄像头这会儿用不了（回到录制准备时按钮显示成没开、不画位置框）
fn report(app: &AppHandle, message: String) {
    wm::toast(app, "error", message);
    let _ = app.emit(events::RECORD_CAMERA, false);
}

/// 录制已经结束（`Feed` 丢掉了）
fn is_closed(closed: &Receiver<()>, wait: Duration) -> bool {
    closed.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected)
}

/// 摄像头线程：打开、一直拿着、录制结束时关掉。`finished`：最多等这么久，看录制结束了没有
fn hold(app: &AppHandle, size: u32, slot: &Arc<Mutex<Slot>>, finished: &dyn Fn(Duration) -> bool) {
    let started = Instant::now();
    let device = DEVICE.try_lock_for(DEVICE_WAIT);
    if device.is_none() {
        tracing::warn!("上一次用的摄像头迟迟没放开，直接再开一次试试");
    }
    let mut retries = OPEN_RETRIES;
    let camera = loop {
        if finished(Duration::ZERO) {
            return;
        }
        let sink = slot.clone();
        match platform::Camera::start(size, Arc::new(move |img| offer(&sink, img))) {
            Ok(camera) => break camera,
            Err(err) if retries > 0 && platform::camera_present() => {
                tracing::info!(retries, "摄像头没打开，稍后再试：{err}");
                retries -= 1;
                if finished(RETRY_EVERY) {
                    return;
                }
            }
            Err(err) => {
                tracing::warn!("摄像头打不开，这段不录摄像头：{err}");
                if !finished(Duration::ZERO) {
                    report(app, format!("这次没录摄像头：{err}"));
                }
                return;
            }
        }
    };
    slot.lock().gate.opened = Some(Instant::now());
    RECORDING.store(true, Ordering::SeqCst);
    tracing::info!(
        open_ms = started.elapsed().as_millis() as u64,
        "录制的摄像头打开了"
    );
    while !finished(OVER_EVERY) {}
    let closing = Instant::now();
    drop(camera);
    RECORDING.store(false, Ordering::SeqCst);
    tracing::info!(
        close_ms = closing.elapsed().as_millis() as u64,
        "录制的摄像头关掉了"
    );
}

// ───────────────────────── 探测 ─────────────────────────

/// 摄像头现在能不能用
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraProbe {
    /// 出得来画面
    Ready,
    /// 没有摄像头
    NoDevice,
    /// 没有权限
    Denied,
    /// 有设备，却打不开（被别的程序占着）或者一直是黑的（镜头盖着）
    NoPicture,
}

/// 打开摄像头看看有没有画面，看完马上关掉。要几百毫秒到几秒，**别在界面线程、异步线程上调**
pub fn probe() -> CameraProbe {
    let started = Instant::now();
    let result = probe_device();
    tracing::info!(
        ?result,
        ms = started.elapsed().as_millis() as u64,
        "检测摄像头"
    );
    result
}

fn probe_device() -> CameraProbe {
    match platform::media_access(MediaKind::Camera) {
        MediaAccess::Granted => {}
        MediaAccess::Unsupported => return CameraProbe::NoDevice,
        MediaAccess::Denied | MediaAccess::NotDetermined => return CameraProbe::Denied,
    }
    if !platform::camera_present() {
        return CameraProbe::NoDevice;
    }
    let Some(_device) = DEVICE.try_lock_for(DEVICE_WAIT) else {
        // 正在录的那一段开着它，那就是能用
        return if RECORDING.load(Ordering::SeqCst) {
            CameraProbe::Ready
        } else {
            CameraProbe::NoPicture
        };
    };
    let (tx, rx) = channel::<RgbaImage>();
    let sink = Arc::new(move |img| {
        let _ = tx.send(img);
    });
    let camera = match platform::Camera::start(PROBE_SIZE, sink) {
        Ok(camera) => camera,
        Err(err) => {
            tracing::warn!("检测摄像头：打不开：{err}");
            // 刚好在这时被拔掉、被收回权限
            return if platform::media_access(MediaKind::Camera) != MediaAccess::Granted {
                CameraProbe::Denied
            } else if platform::camera_present() {
                CameraProbe::NoPicture
            } else {
                CameraProbe::NoDevice
            };
        }
    };
    let found = has_picture(&rx, PROBE_WAIT);
    drop(camera);
    if found {
        CameraProbe::Ready
    } else {
        CameraProbe::NoPicture
    }
}

/// 等到一张有内容的画面。到点了、摄像头自己停了（发送端没了）都算没有
fn has_picture(rx: &Receiver<RgbaImage>, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while let Ok(img) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if !is_blank(&img) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn filled(c: [u8; 3]) -> RgbaImage {
        RgbaImage::from_pixel(40, 40, Rgba([c[0], c[1], c[2], 255]))
    }

    #[test]
    fn blank_frames() {
        assert!(is_blank(&filled([0, 0, 0])));
        // 盖着镜头的噪点
        assert!(is_blank(&filled([12, 9, 20])));
        assert!(!is_blank(&filled([60, 40, 30])));
        // 暗房间里只有脸被屏幕照亮：不算黑
        let mut dark = filled([5, 5, 5]);
        for x in 0..10 {
            for y in 0..10 {
                dark.put_pixel(x, y, Rgba([90, 70, 60, 255]));
            }
        }
        assert!(!is_blank(&dark));
        // 零星几个亮点（坏点）还是黑
        let mut hot = filled([0, 0, 0]);
        hot.put_pixel(3, 3, Rgba([255, 255, 255, 255]));
        assert!(is_blank(&hot));
    }

    #[test]
    fn black_frames_only_matter_before_the_first_picture() {
        let t = Instant::now();
        let mut g = Gate::default();
        assert!(!g.live(t));
        assert!(!g.accept(t, || true));
        assert!(!g.live(t));
        assert!(g.accept(t, || false));
        assert!(g.live(t));
        // 之后画面变暗照样用，也不再去数像素
        assert!(g.accept(t + Duration::from_millis(500), || unreachable!()));
        assert!(g.live(t + Duration::from_millis(1400)));
    }

    #[test]
    fn stale_picture_is_lost_and_can_come_back() {
        let t = Instant::now();
        let mut g = Gate {
            opened: Some(t),
            last: None,
        };
        g.accept(t, || false);
        assert_eq!(g.trouble(t + Duration::from_millis(900)), None);
        let later = t + Duration::from_millis(1100);
        assert!(!g.live(later));
        assert_eq!(g.trouble(later), Some(Trouble::Lost));
        assert!(g.accept(later, || false));
        assert!(g.live(later));
    }

    #[test]
    fn no_picture_is_reported_only_after_a_while() {
        let t = Instant::now();
        // 还在打开：不算
        assert_eq!(Gate::default().trouble(t + Duration::from_secs(60)), None);
        let mut g = Gate {
            opened: Some(t),
            last: None,
        };
        g.accept(t + Duration::from_secs(1), || true);
        assert_eq!(g.trouble(t + Duration::from_secs(5)), None);
        assert_eq!(
            g.trouble(t + Duration::from_secs(7)),
            Some(Trouble::NoPicture)
        );
    }

    #[test]
    fn latest_is_none_until_a_real_picture() {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let (alive, _closed) = channel();
        let feed = Feed {
            slot: slot.clone(),
            told: false,
            _alive: alive,
        };
        offer(&slot, filled([0, 0, 0]));
        assert!(feed.latest(Instant::now()).is_none());
        offer(&slot, filled([80, 80, 80]));
        assert!(feed.latest(Instant::now()).is_some());
        // 一秒多没有新的：断开了
        assert!(feed
            .latest(Instant::now() + Duration::from_millis(1100))
            .is_none());
    }

    #[test]
    fn waiting_for_the_first_picture_is_bounded() {
        let slot = Arc::new(Mutex::new(Slot::default()));
        let (alive, _closed) = channel();
        let feed = Feed {
            slot: slot.clone(),
            told: false,
            _alive: alive,
        };
        let long = Duration::from_secs(10);
        // 开头的黑帧不算，等到上限为止
        offer(&slot, filled([0, 0, 0]));
        let t = Instant::now();
        assert!(!feed.wait_picture(Duration::from_millis(60), || false));
        assert!(t.elapsed() < Duration::from_secs(2));
        // 中途按了停止：马上不等
        assert!(!feed.wait_picture(long, || true));
        // 别的线程交来第一张有内容的画面
        let later = slot.clone();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            offer(&later, filled([80, 80, 80]));
        });
        assert!(feed.wait_picture(long, || false));
        sender.join().unwrap();
        // 打不开：不用等满
        *slot.lock() = Slot {
            over: true,
            ..Slot::default()
        };
        assert!(!feed.wait_picture(long, || false));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn probe_picture_wait() {
        let (tx, rx) = channel();
        tx.send(filled([0, 0, 0])).unwrap();
        tx.send(filled([80, 80, 80])).unwrap();
        assert!(has_picture(&rx, Duration::from_millis(200)));
        // 摄像头自己停了：不用等满
        tx.send(filled([0, 0, 0])).unwrap();
        drop(tx);
        let t = Instant::now();
        assert!(!has_picture(&rx, Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(2));
    }
}
