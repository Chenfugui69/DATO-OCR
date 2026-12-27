//! 抓屏。
//!
//! 用 `CGWindowListCreateImage` 抓一块屏的范围：实测（macOS 26，3420×2224）热态 ~15ms，
//! 比 `CGDisplayCreateImage` 快，而且设了 `sharingType = none` 的窗口（我们自己的遮罩、面板）
//! 不会被拍进去。这个接口在新 SDK 里标了废弃，但系统里一直还在；哪天真没了，换
//! ScreenCaptureKit 的 `SCScreenshotManager` 即可，上层不用动。
//!
//! 抓回来的像素在显示器自己的色彩空间里，统一转成 sRGB 再交给上层（见 `util::rgba_from_cgimage`）。

use std::cell::RefCell;
use std::time::{Duration, Instant};

use image::RgbaImage;

use super::geometry::{self, Screen};
use super::{ffi, permissions, util};
use crate::error::{AppError, AppResult};
use crate::platform::{MonitorId, MonitorInfo, PhysicalRect, WindowHandle};

pub fn list_monitors() -> AppResult<Vec<MonitorInfo>> {
    Ok(enumerate()?.into_iter().map(|(_, info)| info).collect())
}

pub fn capture_all(_accurate: bool) -> AppResult<Vec<(MonitorInfo, RgbaImage)>> {
    permissions::ensure_screen_capture()?;
    // 每块屏一个线程同时抓：一块接一块抓的话，两块屏（尤其带一块 5K 的）热键按下去要等一百多毫秒
    let screens = enumerate()?;
    std::thread::scope(|scope| {
        let jobs: Vec<_> = screens
            .into_iter()
            .map(|(screen, info)| {
                scope.spawn(move || capture_one(&screen).map(|image| (info, image)))
            })
            .collect();
        jobs.into_iter()
            .map(|job| {
                job.join()
                    .unwrap_or_else(|_| Err(AppError::Capture("抓屏线程异常退出".into())))
            })
            .collect()
    })
}

pub fn capture_monitor(id: MonitorId) -> AppResult<RgbaImage> {
    let (screen, _) = enumerate()?
        .into_iter()
        .find(|(_, info)| info.id == id)
        .ok_or_else(|| AppError::Capture(format!("显示器 {id} 已不存在")))?;
    capture_one(&screen)
}

/// 录制时隔多久看一次那块屏还在不在
const PRESENCE_EVERY: Duration = Duration::from_millis(500);
/// 不在了这么久才算拔掉了：改分辨率、刚睡醒时也会有一下子不在
const GONE_AFTER: Duration = Duration::from_secs(2);

/// 盯着录的那块屏在不在。不看抓没抓到：屏拔掉以后去抓原来那个位置，系统不保证会报错
struct Presence {
    checked: Instant,
    /// 从什么时候起不在的
    missing: Option<Instant>,
}

impl Presence {
    fn new(now: Instant) -> Self {
        Self { checked: now, missing: None }
    }

    /// 每一拍都问，到时间才真的去看一次（`connected`）。拔掉了返回 true
    fn gone(&mut self, now: Instant, connected: impl FnOnce() -> bool) -> bool {
        if now.saturating_duration_since(self.checked) >= PRESENCE_EVERY {
            self.checked = now;
            self.missing = if connected() { None } else { self.missing.or(Some(now)) };
        }
        self.missing.is_some_and(|since| now.saturating_duration_since(since) >= GONE_AFTER)
    }
}

/// 连续录一块屏里的一个区域（GIF 用）。没有用 ScreenCaptureKit 的推流：GIF 一秒最多 30 帧，按拍子抓
/// 一张就够，实现也简单得多。只抓要录的那一块 —— 正式版实测整屏（3420×2224）一帧 64ms，5K 屏上还要翻倍，
/// 帧率就上不去了；1201×721 的选区一帧 21ms。画面没变化时照样返回一帧，要不要出帧由上层比较（编码时相同的帧不占体积）。
pub struct ScreenRecorder {
    /// 录的是哪块屏，还在不在
    display: u32,
    presence: RefCell<Presence>,
    /// 抓屏范围：全局点坐标，对齐到整点（把要录的区域包在里面）
    points: ffi::CGRect,
    /// 抓回来的图的像素尺寸
    size: (u32, u32),
    /// 要录的区域在抓回来的图里的位置
    crop: PhysicalRect,
}

impl ScreenRecorder {
    /// `region`：这块屏里要录的那一块（屏内物理像素）。
    pub fn start(id: MonitorId, region: PhysicalRect) -> AppResult<Self> {
        permissions::ensure_screen_capture()?;
        let (screen, _) = enumerate()?
            .into_iter()
            .find(|(_, info)| info.id == id)
            .ok_or_else(|| AppError::Capture(format!("显示器 {id} 已不存在")))?;
        let whole = PhysicalRect::new(0, 0, screen.physical.width, screen.physical.height);
        let region = region
            .intersect(&whole)
            .ok_or_else(|| AppError::Capture("要录的区域不在这块屏上".into()))?;
        let s = screen.scale.max(1.0);
        // 区域的边不一定落在整点上（2x 屏上奇数像素就是半个点），往外扩到整点再抓，抓回来再裁
        let left = (f64::from(region.x) / s).floor();
        let top = (f64::from(region.y) / s).floor();
        let right = (f64::from(region.right()) / s).ceil();
        let bottom = (f64::from(region.bottom()) / s).ceil();
        let origin = screen.points.origin;
        let points = geometry::rect(origin.x + left, origin.y + top, right - left, bottom - top);
        let size = (
            ((right - left) * s).round() as u32,
            ((bottom - top) * s).round() as u32,
        );
        let crop = PhysicalRect::new(
            region.x - (left * s).round() as i32,
            region.y - (top * s).round() as i32,
            region.width,
            region.height,
        );
        Ok(Self {
            display: screen.id,
            presence: RefCell::new(Presence::new(Instant::now())),
            points,
            size,
            crop,
        })
    }

    /// 抓不下去了：那块屏拔掉了（Windows 上还有显卡设备丢了）。屏幕只是熄了不算
    pub fn lost(&self) -> bool {
        self.presence
            .borrow_mut()
            .gone(Instant::now(), || geometry::is_connected(self.display))
    }

    /// 等 `timeout`（上层给的是离下一拍还有多久）再抓一帧（只有要录的那一块，不透明 RGBA）。
    pub fn next(&self, timeout: std::time::Duration) -> Option<RgbaImage> {
        std::thread::sleep(timeout);
        // 那块屏不在了：这个位置抓到的是空的，别录进去
        if self.presence.borrow().missing.is_some() {
            return None;
        }
        let image = capture_rect(self.points, self.size, None).ok()?;
        crate::imaging::crop_opaque(&image, self.crop).ok()
    }

    /// 等到 `deadline` 再抓一帧（GIF 用，和 `next` 一样每拍抓一次）。
    pub fn latest(&mut self, deadline: std::time::Instant) -> Option<RgbaImage> {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        self.next(wait.max(std::time::Duration::from_millis(1)))
    }

    /// 录制区域换到这块屏的 `region`。这里没有常驻的录制会话，只是重算抓屏范围；
    /// 下一拍从新位置抓，所以不返回画面。
    pub fn set_region(
        &mut self,
        id: MonitorId,
        region: PhysicalRect,
    ) -> AppResult<Option<RgbaImage>> {
        *self = Self::start(id, region)?;
        Ok(None)
    }
}

/// 第一次抓屏要和系统的录屏服务建立连接（实测冷 ~550ms、热 ~15ms），启动时先空抓一次。
/// 没有权限时不抓，免得一启动就弹授权框。
pub fn warm_up(_accurate: bool) {
    if !permissions::screen_capture_granted() {
        tracing::info!("还没有屏幕录制权限，跳过抓屏预热");
        return;
    }
    let started = std::time::Instant::now();
    let result = enumerate().and_then(|screens| {
        let (screen, _) = screens
            .first()
            .ok_or_else(|| AppError::Capture("没有显示器".into()))?;
        capture_one(screen).map(|img| img.width())
    });
    match result {
        Ok(_) => tracing::debug!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            "抓屏预热完成"
        ),
        Err(err) => tracing::warn!("抓屏预热失败，首次截图会慢一些：{err}"),
    }
}

/// 主屏排第一，其余按 x 再按 y。前端的显示顺序依赖这个稳定次序。
fn enumerate() -> AppResult<Vec<(Screen, MonitorInfo)>> {
    let screens = geometry::screens();
    if screens.is_empty() {
        return Err(AppError::Capture("没有可用的显示器".into()));
    }
    let extras = geometry::extras();
    let mut monitors: Vec<(Screen, MonitorInfo)> = screens
        .iter()
        .map(|s| {
            let extra = extras.get(&s.id);
            let work_area = extra
                .map(|e| geometry::rect_to_physical_in(&screens, e.visible))
                .and_then(|r| r.intersect(&s.physical))
                .unwrap_or(s.physical);
            let info = MonitorInfo {
                id: MonitorId(u64::from(s.id)),
                name: extra
                    .map(|e| e.name.clone())
                    .unwrap_or_else(|| "显示器".to_owned()),
                bounds: s.physical,
                work_area,
                scale_factor: s.scale,
                is_primary: s.is_primary,
            };
            (s.clone(), info)
        })
        .collect();
    monitors.sort_by(|(_, a), (_, b)| {
        b.is_primary
            .cmp(&a.is_primary)
            .then(a.bounds.x.cmp(&b.bounds.x))
            .then(a.bounds.y.cmp(&b.bounds.y))
    });
    Ok(monitors)
}

fn capture_one(screen: &Screen) -> AppResult<RgbaImage> {
    capture_rect(
        screen.points,
        (screen.physical.width, screen.physical.height),
        None,
    )
}

/// 屏幕上这一块现在的画面（按实际像素）。没有屏幕录制权限时不抓（不能为了一个按钮弹授权框）。
/// `below`：只要这个窗口底下的画面（它自己和盖在它上面的不算）；这个窗口得正显示着。
pub fn patch(rect: PhysicalRect, below: Option<WindowHandle>) -> Option<RgbaImage> {
    if !permissions::screen_capture_granted() || rect.width == 0 || rect.height == 0 {
        return None;
    }
    let below = below.map(|w| util::handle_window(w.0));
    let image = capture_rect(
        geometry::rect_to_points(rect),
        (rect.width, rect.height),
        below,
    )
    .ok()?;
    crate::imaging::crop_opaque(&image, PhysicalRect::new(0, 0, rect.width, rect.height)).ok()
}

/// 抓屏幕上的一块。`points`：全局点坐标；`size`：这一块的像素尺寸；`below`：只抓这个窗口底下的。
fn capture_rect(
    points: ffi::CGRect,
    size: (u32, u32),
    below: Option<ffi::CGWindowID>,
) -> AppResult<RgbaImage> {
    let (option, relative) = match below {
        Some(window) => (ffi::kCGWindowListOptionOnScreenBelowWindow, window),
        None => (ffi::kCGWindowListOptionOnScreenOnly, ffi::kCGNullWindowID),
    };
    // SAFETY: 范围是全局点坐标；返回的图由 CgImage 负责释放。
    let image = unsafe {
        ffi::CGWindowListCreateImage(points, option, relative, ffi::kCGWindowImageBestResolution)
    };
    if image.is_null() {
        return Err(AppError::Capture("系统没有返回画面".into()));
    }
    let image = util::CgImage(image);
    util::rgba_from_cgimage(image.0, size.0, size.1, true)
        .ok_or_else(|| AppError::Capture("转换屏幕画面失败".into()))
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, Presence};
    use crate::platform::PhysicalRect;

    #[test]
    fn only_an_unplugged_screen_ends_the_recording() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut p = Presence::new(start);
        // 每一拍都问，半秒才真的看一次
        let mut looked = 0;
        for tick in 0..60 {
            let gone = p.gone(at(tick * 33), || {
                looked += 1;
                true
            });
            assert!(!gone);
        }
        assert_eq!(looked, 3);
        // 改分辨率、刚睡醒时不见了一下，又回来了：接着录
        assert!(!p.gone(at(2500), || false));
        assert!(p.missing.is_some());
        assert!(!p.gone(at(4000), || true));
        assert!(p.missing.is_none());
        assert!(!p.gone(at(4600), || false));
        assert!(!p.gone(at(6500), || false));
        // 一直不在：满两秒才算拔掉
        assert!(p.gone(at(6600), || false));
    }

    /// 正接着的屏都认得；没有的编号不算。只查列表，不抓屏
    #[test]
    fn connected_screens_are_known() {
        use super::geometry;
        for s in geometry::screens() {
            assert!(geometry::is_connected(s.id));
        }
        assert!(!geometry::is_connected(0xDEAD_BEEF));
    }

    /// 真机烟雾测试：需要屏幕录制权限，默认忽略。
    /// 把抓到的画面存成 PNG 人眼看：`CHENOCR_SMOKE_OUT=路径 cargo test -- --ignored smoke_save`
    #[test]
    #[ignore]
    fn smoke_save() {
        crate::platform::init_process();
        let out = std::env::var("CHENOCR_SMOKE_OUT").unwrap();
        let shots = super::capture_all(true).unwrap();
        let (_, img) = &shots[0];
        let small = image::imageops::thumbnail(img, img.width() / 4, img.height() / 4);
        small.save(&out).unwrap();
        println!("saved {out}");
    }

    /// 录屏一帧要多久（决定 GIF 实际能到的帧率）：`cargo test -- --ignored smoke_recorder --nocapture`
    #[test]
    #[ignore]
    fn smoke_recorder() {
        crate::platform::init_process();
        let monitor = super::list_monitors().unwrap().remove(0);
        let whole = PhysicalRect::new(0, 0, monitor.bounds.width, monitor.bounds.height);
        // 整屏，和一块边不落在整点上的区域
        for region in [whole, PhysicalRect::new(601, 441, 1201, 721)] {
            let recorder = super::ScreenRecorder::start(monitor.id, region).unwrap();
            let _ = recorder.next(std::time::Duration::ZERO);
            let started = std::time::Instant::now();
            let n = 10;
            for _ in 0..n {
                let frame = recorder.next(std::time::Duration::ZERO).unwrap();
                assert_eq!(
                    (frame.width(), frame.height()),
                    (region.width, region.height)
                );
            }
            println!(
                "{}×{} 每帧 {}ms",
                region.width,
                region.height,
                started.elapsed().as_millis() / n
            );
            if let Ok(out) = std::env::var("CHENOCR_SMOKE_OUT") {
                recorder
                    .next(std::time::Duration::ZERO)
                    .unwrap()
                    .save(format!("{out}-{}.png", region.width))
                    .unwrap();
            }
        }
    }

    #[test]
    #[ignore]
    fn smoke_capture_all() {
        crate::platform::init_process();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let shots = super::capture_all(true).unwrap();
            for (info, img) in &shots {
                println!(
                    "{} {:?} scale={} img={}x{} work={:?}",
                    info.name,
                    info.bounds,
                    info.scale_factor,
                    img.width(),
                    img.height(),
                    info.work_area
                );
            }
            println!("capture_all {}ms", started.elapsed().as_millis());
        }
    }

    /// 静止画面连抓几帧，看相邻两帧有多少像素不一样、差多少（录 GIF 时这些"噪声"会被当成画面变了）：
    /// `cargo test --lib -- --ignored static_frames_noise --nocapture`
    #[test]
    #[ignore]
    fn static_frames_noise() {
        let monitors = super::list_monitors().unwrap();
        let m = &monitors[0];
        let region = PhysicalRect::new(200, 200, 800, 600);
        let rec = super::ScreenRecorder::start(m.id, region).unwrap();
        let mut prev = rec.next(std::time::Duration::from_millis(1)).unwrap();
        for _ in 0..5 {
            let cur = rec.next(std::time::Duration::from_millis(150)).unwrap();
            let (mut changed, mut small, mut max) = (0usize, 0usize, 0u8);
            for (a, b) in prev.pixels().zip(cur.pixels()) {
                let d = (0..3).map(|i| a.0[i].abs_diff(b.0[i])).max().unwrap();
                if d > 0 {
                    changed += 1;
                    if d <= 3 {
                        small += 1;
                    }
                    max = max.max(d);
                }
            }
            println!(
                "changed={changed} small(<=3)={small} max={max} of {}",
                cur.width() * cur.height()
            );
            prev = cur;
        }
    }
}
