//! 屏幕上的贴图：摆在哪、多大、多透明，缩放和淡入淡出怎么一帧一帧走。登记、关掉、恢复这些在 `pin`。
//!
//! 图片、窗口、动画全归这里管，网页只收结果（`pin-state` 事件）：
//! - 每一帧由屏幕的刷新带着走（`pins::FrameClock`），图和窗口在同一次提交里改，鼠标底下的点不会晃；
//! - 缩放途中页面把文字层、按钮都藏起来，只留一个百分比，停下来再按最后的大小排一次；
//! - 没有动画时时钟是停的，不占任何东西。
//!
//! 状态都在主线程上（窗口和图层只能在那里碰），所以这里的函数除了注明的**都只能在主线程调用**。
//! 改一张贴图时先把它从表里取出来，改完放回去：摆窗口会同步引来别的窗口事件，那时再进来只会找不到，不会撞上借用。

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::pin_zoom::{self, Anchor, Corner, Rect, Zoom};
use crate::platform::{self, pins};
use crate::state::state;

/// 收起成小圆点时的直径（逻辑像素）
const DOT: f64 = 24.0;
/// 缩到最小时短边至少这么长（逻辑像素），再小就点不到了
const SHORTEST: f64 = 24.0;
/// 不透明度变过去用多久（秒）：菜单里选的、开关鼠标穿透时；滚轮一格一格调的要快些
const FADE: f64 = 0.16;
const FADE_ROLL: f64 = 0.08;
/// 关掉时淡出
const FADE_CLOSE: f64 = 0.12;
/// 不透明度最低到多少，滚一格变多少
const FAINTEST: f64 = 0.2;
const PER_NOTCH: f64 = 0.1;
/// 调不透明度的零头隔这么久就不算了
const ROLL_IDLE: Duration = Duration::from_millis(400);
/// 动的时候最多这么久告诉页面一次：页面只拿它写百分比，每帧都发是白发
const TELL_EVERY: Duration = Duration::from_millis(50);
/// 拖着贴图换了屏：隔这么久看一眼松手了没有，最多看这么多次（一分钟）
const DRAG_CHECK: Duration = Duration::from_millis(100);
const DRAG_CHECKS: u32 = 600;
/// 停稳这么久之后换上一张正好这么大的图
const SHARPEN_AFTER: Duration = Duration::from_millis(150);

/// 页面要的全部状态（`pin-state` 事件；`pin_info` 里也带一份）
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinState {
    /// 现在是原始大小的几倍
    pub zoom: f64,
    pub opacity: f64,
    /// 鼠标穿透中
    pub through: bool,
    pub collapsed: bool,
    /// 正在缩放：页面这时只留百分比
    pub zooming: bool,
    /// 正在淡出，马上就关
    pub closing: bool,
    /// 图片由原生图层画着；false = 页面自己画
    pub native: bool,
    /// 图片（收起时是小圆点）在窗口里的位置和大小，CSS 像素
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// 这次变化要不要亮一下读数：`zoom` 或 `opacity`
    pub hud: Option<Hud>,
    /// 读数放在窗口里的哪，CSS 像素；`None` = 图的左上角（见 `Live::hud_spot`）
    pub hud_at: Option<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Hud {
    Zoom,
    Opacity,
}

/// 一张贴图出现时的样子（"恢复刚关闭的贴图"要原样放回来）
#[derive(Clone, Copy, Debug)]
pub struct Start {
    /// 图片左上角（屏幕单位）
    pub origin: (f64, f64),
    pub zoom: f64,
    pub opacity: f64,
}

/// 从一个值匀着变到另一个值，开头快、收尾慢
#[derive(Clone, Copy, Debug)]
struct Fade {
    from: f64,
    to: f64,
    t: f64,
    len: f64,
}

impl Fade {
    fn at(value: f64) -> Self {
        Self {
            from: value,
            to: value,
            t: 0.0,
            len: 0.0,
        }
    }

    fn now(&self) -> f64 {
        if self.t >= self.len {
            return self.to;
        }
        let k = 1.0 - (1.0 - self.t / self.len).powi(3);
        self.from + (self.to - self.from) * k
    }

    fn go(&mut self, to: f64, len: f64) {
        *self = Self {
            from: self.now(),
            to,
            t: 0.0,
            len: if to == self.now() { 0.0 } else { len },
        };
    }

    fn running(&self) -> bool {
        self.t < self.len
    }

    fn step(&mut self, dt: f64) {
        self.t += dt.clamp(0.0, crate::spring::MAX_DT);
    }
}

/// 正拖着一个角：按下时鼠标在哪、那时多大
#[derive(Clone, Copy)]
struct Drag {
    corner: Corner,
    at: (f64, f64),
    from: f64,
}

struct Live {
    window: WebviewWindow,
    image: Arc<RgbaImage>,
    opaque: bool,
    /// 截图时那块屏的缩放
    scale: f64,
    /// 100% 时的大小（屏幕单位）
    base: (f64, f64),
    /// 图层；`None` = 挂不上，由页面画
    surface: Option<pins::Surface>,
    zoom: Zoom,
    /// 缩放时钉住不动的点
    anchor: Anchor,
    /// 图片（或小圆点）现在在屏幕上的矩形
    rect: Rect,
    /// 图片左上角离窗口左上角多远
    inset: (f64, f64),
    moving: bool,
    drag: Option<Drag>,
    /// 收成小圆点了：圆点的中心对着图里的哪个位置，展开时照着放回去
    dot: Option<Anchor>,
    opacity: Fade,
    /// 滚轮调不透明度时没取整的累计值，和上次滚的时刻
    rolled: Option<(f64, Instant)>,
    /// 正在淡出，淡完就关
    closing: Option<Fade>,
    clock: Option<pins::FrameClock>,
    told: Instant,
    /// 每动一次加一：后台缩好的图回来时对不上就不要了
    generation: Arc<AtomicU64>,
}

thread_local! {
    static LIVE: RefCell<HashMap<String, Live>> = RefCell::new(HashMap::new());
}

/// 取出来、改、放回去。改的过程中贴图被关掉了就不放回去
fn with<R>(label: &str, f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    let mut live = LIVE.with_borrow_mut(|all| all.remove(label))?;
    let out = f(&mut live);
    let alive = state(live.window.app_handle()).pins.contains(label);
    if alive {
        LIVE.with_borrow_mut(|all| all.insert(label.to_string(), live));
    }
    Some(out)
}

/// 100% 时的大小（屏幕单位）
fn base_size(image: &RgbaImage, scale: f64) -> (f64, f64) {
    let k = pins::px_per_unit(scale).max(0.1);
    (f64::from(image.width()) / k, f64::from(image.height()) / k)
}

/// 各块屏上能放东西的地方（扣掉菜单栏、任务栏），屏幕单位
fn work_areas() -> Vec<Rect> {
    let monitors = platform::list_monitors().unwrap_or_default();
    let area = |m: &platform::MonitorInfo| {
        let (w, k) = (m.work_area, pins::px_per_unit(m.scale_factor).max(0.1));
        let (x, y) = pins::to_units((w.x, w.y), w.width, w.height);
        Rect::new(x, y, f64::from(w.width) / k, f64::from(w.height) / k)
    };
    monitors.iter().map(area).collect()
}

/// 放回关掉的贴图之前看一眼：原来那块屏可能已经拔掉了，图不在任何一块屏上就挪到主屏中间，不然恢复了也看不到
pub fn on_screen(image: &RgbaImage, scale: f64, mut start: Start) -> Start {
    let screens = work_areas();
    let (w, h) = base_size(image, scale);
    let (w, h) = (w * start.zoom, h * start.zoom);
    let there = Rect::new(start.origin.0, start.origin.1, w, h);
    if let (None, Some(main)) = (there.seen_on(&screens), screens.first()) {
        // 比屏幕还大的从左上角放起
        start.origin = (
            main.x + ((main.w - w) / 2.0).max(0.0),
            main.y + ((main.h - h) / 2.0).max(0.0),
        );
    }
    start
}

/// 建窗口时该给的外框（逻辑像素）。建好后 `open` 会再按真正的位置摆一次
pub fn first_frame(image: &RgbaImage, scale: f64, start: &Start) -> Rect {
    let (w, h) = base_size(image, scale);
    let k = pins::css_unit(scale);
    let r = Rect::new(
        start.origin.0,
        start.origin.1,
        w * start.zoom,
        h * start.zoom,
    )
    .outer(pins::margin(crate::pin::MARGIN, scale));
    Rect::new(r.x / k, r.y / k, r.w / k, r.h / k)
}

/// 窗口建好了：挂上图、摆好位置（还没显示）。返回图是不是由原生图层画；false 时要等页面把图画出来再显示
pub fn open(
    window: &WebviewWindow,
    image: Arc<RgbaImage>,
    opaque: bool,
    scale: f64,
    start: Start,
) -> bool {
    let label = window.label().to_string();
    let surface = pins::Surface::attach(window, &image, opaque);
    if surface.is_none() {
        tracing::warn!("贴图的图层挂不上，改由页面画图");
    }
    let native = surface.is_some();
    let base = base_size(&image, scale);
    let rect = Rect::new(
        start.origin.0,
        start.origin.1,
        base.0 * start.zoom,
        base.1 * start.zoom,
    );
    let mut live = Live {
        window: window.clone(),
        image,
        opaque,
        scale,
        base,
        surface,
        zoom: Zoom::new(1.0, (f64::NEG_INFINITY, f64::INFINITY)),
        anchor: Anchor::center(rect),
        rect,
        inset: (0.0, 0.0),
        moving: false,
        drag: None,
        dot: None,
        opacity: Fade::at(start.opacity),
        rolled: None,
        closing: None,
        clock: None,
        told: Instant::now(),
        generation: Arc::new(AtomicU64::new(0)),
    };
    live.zoom = Zoom::new(start.zoom, live.limits());
    live.rect = rect.snapped(live.px());
    if let Some(surface) = &live.surface {
        surface.set_opacity(start.opacity);
    }
    live.place();
    live.remember(None);
    live.sharpen();
    LIVE.with_borrow_mut(|all| all.insert(label.clone(), live));
    pins::next_turn(move || {
        with(&label, |live| {
            if !live.moving {
                live.place();
                live.sharpen();
            }
        });
    });
    native
}

/// 贴图要关了：停掉时钟、摘下图层，返回它最后的样子
pub fn leave(label: &str) -> Option<Start> {
    let mut live = LIVE.with_borrow_mut(|all| all.remove(label))?;
    live.clock = None;
    live.generation.fetch_add(1, Ordering::Relaxed);
    if live.window.app_handle().get_webview_window(label).is_some() {
        live.sync();
    }
    let size = live.size_at(live.zoom.target());
    let rect = match live.dot.take() {
        Some(anchor) => anchor.moved_to(live.rect.center()).place(size),
        None if live.moving => live.anchor.place(size),
        None => live.rect,
    };
    Some(Start {
        origin: (rect.x, rect.y),
        zoom: live.zoom.target(),
        opacity: live.opacity.to,
    })
}

/// 滚轮、捏合。返回 false = 这不是我们管的贴图
pub fn input(label: &str, input: pins::Input) -> bool {
    with(label, |live| live.input(input)).is_some()
}

/// 以图片中心为准缩放到 `zoom`
pub fn zoom_to(label: &str, zoom: f64) {
    with(label, |live| {
        if live.dot.is_none() && live.closing.is_none() {
            live.sync();
            live.anchor = Anchor::center(live.rect);
            live.zoom.go(zoom);
            live.start_moving();
        }
    });
}

/// 按住了一个角：跟着鼠标改大小，松开左键为止
pub fn start_resize(label: &str, corner: Corner) {
    with(label, |live| {
        if live.dot.is_some() || live.closing.is_some() || !pressed() {
            return;
        }
        live.sync();
        live.zoom.halt();
        live.anchor = Anchor::opposite(live.rect, corner);
        live.drag = Some(Drag {
            corner,
            at: pins::cursor(),
            from: live.zoom.now(),
        });
        live.moving = true;
        live.stir();
        live.run_clock();
    });
}

/// 调到这个不透明度。`hud`：亮一下读数
pub fn set_opacity(label: &str, opacity: f64, hud: bool) {
    with(label, |live| {
        live.rolled = None;
        live.dim(opacity.clamp(FAINTEST, 1.0), FADE, hud);
    });
}

/// 现在的不透明度（正在变的话是变完之后的）
pub fn opacity(label: &str) -> Option<f64> {
    LIVE.with_borrow(|all| all.get(label).map(|live| live.opacity.to))
}

/// 收成小圆点 / 展开
pub fn set_collapsed(label: &str, on: bool) {
    with(label, |live| live.collapse(on));
}

/// 鼠标穿透开了 / 关了：窗口收不收鼠标，再告诉页面
pub fn set_through(label: &str, on: bool) {
    with(label, |live| {
        if let Err(err) = live.window.set_ignore_cursor_events(on) {
            tracing::warn!("贴图鼠标穿透没设上：{err}");
        }
        live.tell(None);
    });
}

/// 旋转、翻转之后换图：中心不动，倍数不变
pub fn replace(label: &str, image: Arc<RgbaImage>, opaque: bool) {
    with(label, |live| {
        live.sync();
        live.settle();
        live.base = base_size(&image, live.scale);
        live.image = image;
        live.opaque = opaque;
        live.zoom.set_limits(live.limits());
        pins::together(|| {
            let drawn = live
                .surface
                .as_ref()
                .is_none_or(|s| s.set_image(&live.image, opaque));
            if !drawn {
                live.surface = None;
            }
            if live.dot.is_none() {
                live.anchor = Anchor::center(live.rect);
                live.rect = live
                    .anchor
                    .place(live.size_at(live.zoom.now()))
                    .snapped(live.px());
            }
            live.place();
        });
        live.tell(None);
        live.sharpen();
    });
}

/// 开始淡出。返回 false = 不用淡（系统减少动态效果、没登记），直接关就行
pub fn fade_away(label: &str) -> bool {
    with(label, |live| {
        if still() {
            return false;
        }
        if live.closing.is_none() {
            let mut fade = Fade::at(1.0);
            fade.go(0.0, FADE_CLOSE);
            live.closing = Some(fade);
            live.tell(None);
            live.run_clock();
        }
        live.clock.is_some()
    })
    .unwrap_or(false)
}

/// 贴图所在的屏换了缩放（拖到另一块屏上、改了显示设置）：图片的大小不变，重新摆一次。哪个线程都能调
pub fn screen_changed(app: &AppHandle, label: &str) {
    let (app, label) = (app.clone(), label.to_string());
    // 事件处理完之后，窗口库才按新的缩放改窗口大小。绕一圈线程再回来，排在它后面
    std::thread::spawn(move || {
        let _ = app.run_on_main_thread(move || rescale(&label));
    });
}

fn rescale(label: &str) {
    let dragged = with(label, |live| {
        live.rescale();
        pressed().then(|| live.window.app_handle().clone())
    });
    // 换屏多半是用户正拖着它走，这时不能去动窗口：等松手了再来一次，对齐到新屏的整像素
    if let Some(Some(app)) = dragged {
        let label = label.to_string();
        std::thread::spawn(move || {
            for _ in 0..DRAG_CHECKS {
                std::thread::sleep(DRAG_CHECK);
                if !pressed() {
                    let _ = app.run_on_main_thread(move || {
                        with(&label, Live::rescale);
                    });
                    return;
                }
            }
        });
    }
}

fn tick(label: &str, dt: f64) {
    let done = with(label, |live| {
        live.frame(dt).then(|| live.window.app_handle().clone())
    });
    // 淡出走完了。要在 `with` 外面关：关的时候要把它从表里拿走
    if let Some(Some(app)) = done {
        crate::pin::close(&app, label);
    }
}

/// 左键按着
fn pressed() -> bool {
    platform::mouse_buttons() & 1 != 0
}

/// 系统要求减少动态效果：都一步到位
fn still() -> bool {
    platform::system_visuals().reduced_motion
}

impl Live {
    fn scale_factor(&self) -> f64 {
        self.window.scale_factor().unwrap_or(1.0).max(0.1)
    }

    fn px(&self) -> f64 {
        pins::pixel_scale(self.rect).max(0.1)
    }

    fn limits(&self) -> (f64, f64) {
        let shortest = SHORTEST * pins::css_unit(self.scale_factor());
        pin_zoom::limits(self.base, self.px(), shortest)
    }

    fn size_at(&self, zoom: f64) -> (f64, f64) {
        (self.base.0 * zoom, self.base.1 * zoom)
    }

    /// 图、窗口一次摆好
    fn place(&mut self) {
        let shape = pins::Shape {
            rect: self.rect,
            margin: pins::margin(crate::pin::MARGIN, self.scale_factor()),
            px: self.px(),
            dot: self.dot.is_some(),
        };
        if let Some(inset) = pins::place(&self.window, self.surface.as_ref(), &shape) {
            self.inset = inset;
        }
    }

    /// 用户可能刚拖着贴图走过：以窗口现在的位置为准
    fn sync(&mut self) {
        if let Some(w) = pins::window_rect(&self.window) {
            self.rect.x = w.x + self.inset.0;
            self.rect.y = w.y + self.inset.1;
        }
    }

    fn input(&mut self, input: pins::Input) {
        // 小圆点不缩放；正拖着贴图走时也不缩，两边会抢窗口的位置
        if self.dot.is_some() || self.closing.is_some() || pressed() {
            return;
        }
        if let pins::Input::Opacity { notches } = input {
            return self.roll_opacity(notches);
        }
        self.revive();
        self.sync();
        self.anchor = Anchor::grab(self.rect, pins::cursor());
        match input {
            pins::Input::Zoom { notches, direct } => self.zoom.roll(notches, direct),
            pins::Input::Pinch { by } => self.zoom.pinch(by),
            pins::Input::Opacity { .. } => {}
        }
        self.start_moving();
    }

    /// 显卡设备丢了（Windows 上驱动更新、睡眠唤醒后会有），画面跟着没了：重新挂一次，还不行就让页面画
    fn revive(&mut self) {
        if self.surface.as_ref().is_some_and(pins::Surface::lost) {
            tracing::info!("贴图的图层丢了，重新挂上");
            self.surface = None;
            self.surface = pins::Surface::attach(&self.window, &self.image, self.opaque);
            if let Some(surface) = &self.surface {
                surface.set_opacity(self.opacity.now());
            }
            self.place();
            self.tell(None);
        }
    }

    fn start_moving(&mut self) {
        self.stir();
        if still() {
            self.zoom.finish();
            return self.arrive();
        }
        let first = !self.moving;
        self.moving = true;
        self.run_clock();
        if first && self.moving {
            self.tell(Some(Hud::Zoom));
        }
    }

    /// 又动了：后台正在缩的那张图作废
    fn stir(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn run_clock(&mut self) {
        let timer = match &self.clock {
            Some(clock) if !clock.stalled() => return,
            Some(_) => true,
            None => false,
        };
        self.clock = None;
        self.clock = pins::FrameClock::start(&self.window, tick, timer);
        // 时钟起不来：不要动画，直接到位
        if self.clock.is_none() {
            self.opacity.t = self.opacity.len;
            self.show_opacity();
            if self.moving {
                self.drag = None;
                self.zoom.finish();
                self.arrive();
            }
        }
    }

    /// 走一帧。返回 true = 淡出走完了，该关了
    fn frame(&mut self, dt: f64) -> bool {
        if let Some(drag) = self.drag {
            if pressed() {
                let (x, y) = pins::cursor();
                let zoom = pin_zoom::corner_zoom(
                    drag.from,
                    self.base,
                    drag.corner,
                    x - drag.at.0,
                    y - drag.at.1,
                );
                let before = self.zoom.now();
                // 拖过头到了对面：停在最小
                self.zoom.jump(zoom.max(1e-3));
                if self.zoom.now() != before {
                    self.follow();
                    self.tell_sometimes();
                }
            } else {
                self.drag = None;
                // 只是在角上点了一下，没拖：不用亮读数
                self.settle_at(if self.zoom.now() == drag.from {
                    None
                } else {
                    Some(Hud::Zoom)
                });
            }
        } else if self.moving {
            // 按住了贴图要拖走：不跟系统抢窗口的位置
            if pressed() && self.rect.contains(pins::cursor()) {
                self.zoom.halt();
                self.arrive();
            } else if self.zoom.step(dt) {
                self.arrive();
            } else {
                self.follow();
                self.tell_sometimes();
            }
        }
        if self.opacity.running() || self.closing.is_some() {
            self.opacity.step(dt);
            if let Some(closing) = &mut self.closing {
                closing.step(dt);
                if !closing.running() {
                    self.clock = None;
                    return true;
                }
            }
            self.show_opacity();
        }
        if !self.moving && !self.opacity.running() && self.closing.is_none() {
            self.clock = None;
        }
        false
    }

    fn follow(&mut self) {
        self.rect = self.anchor.place(self.size_at(self.zoom.now()));
        self.place();
    }

    fn arrive(&mut self) {
        self.settle_at(Some(Hud::Zoom));
    }

    /// 停稳了：对齐到整像素，告诉页面，再换上一张清楚的
    fn settle_at(&mut self, hud: Option<Hud>) {
        self.moving = false;
        self.rect = self
            .anchor
            .place(self.size_at(self.zoom.now()))
            .snapped(self.px());
        self.place();
        self.tell(hud);
        self.sharpen();
    }

    /// 还在动的话直接到位，不出声
    fn settle(&mut self) {
        if self.moving {
            self.drag = None;
            self.zoom.finish();
            self.moving = false;
            self.rect = self
                .anchor
                .place(self.size_at(self.zoom.now()))
                .snapped(self.px());
        }
        self.stir();
    }

    fn show_opacity(&self) {
        if let Some(surface) = &self.surface {
            let fade = self.closing.as_ref().map_or(1.0, Fade::now);
            surface.set_opacity(self.opacity.now() * fade);
        }
    }

    fn dim(&mut self, to: f64, len: f64, hud: bool) {
        let changed = to != self.opacity.to;
        if changed {
            self.opacity.go(to, if still() { 0.0 } else { len });
            if self.surface.is_some() && self.opacity.running() {
                self.run_clock();
            } else {
                // 页面画图时由它自己淡过去
                self.opacity.t = self.opacity.len;
                self.show_opacity();
            }
        }
        if changed || hud {
            self.tell(hud.then_some(Hud::Opacity));
        }
    }

    /// 滚一格 10%，按累计量算，落在 5% 的整数倍上
    fn roll_opacity(&mut self, notches: f64) {
        let from = match self.rolled {
            Some((raw, at)) if at.elapsed() < ROLL_IDLE => raw,
            _ => self.opacity.to,
        };
        let raw = (from + notches * PER_NOTCH).clamp(FAINTEST, 1.0);
        self.rolled = Some((raw, Instant::now()));
        let to = (raw * 20.0).round() / 20.0;
        self.dim(to, FADE_ROLL, true);
    }

    fn collapse(&mut self, on: bool) {
        if on == self.dot.is_some() || self.closing.is_some() {
            return;
        }
        self.sync();
        self.settle();
        let px = self.px();
        if on {
            // 圆点出现在鼠标底下：双击的地方，再双击一下就回来，不用去角上找它
            let anchor = Anchor::grab(self.rect, pins::cursor());
            let d = DOT * pins::css_unit(self.scale_factor());
            let (x, y) = anchor.at();
            self.rect = Rect::new(x - d / 2.0, y - d / 2.0, d, d).snapped(px);
            self.dot = Some(anchor);
        } else if let Some(anchor) = self.dot.take() {
            self.rect = anchor
                .moved_to(self.rect.center())
                .place(self.size_at(self.zoom.now()))
                .snapped(px);
        }
        self.place();
        self.tell(None);
        self.sharpen();
    }

    /// 屏幕的缩放变了
    fn rescale(&mut self) {
        self.sync();
        self.zoom.widen_limits(self.limits());
        let expected = self
            .rect
            .outer(pins::margin(crate::pin::MARGIN, self.scale_factor()));
        // 正被用户拖着走（macOS 上窗口大小不受影响）就别去动它；被系统改了大小的（Windows）马上改回来
        let resized = pins::window_rect(&self.window)
            .is_some_and(|w| (w.w - expected.w).abs() > 0.5 || (w.h - expected.h).abs() > 0.5);
        if !self.moving && (resized || !pressed()) {
            // 按新屏重新对齐到整像素。圆点是给手点的，大小跟着屏幕的缩放走
            let size = if self.dot.is_some() {
                let d = DOT * pins::css_unit(self.scale_factor());
                (d, d)
            } else {
                self.size_at(self.zoom.now())
            };
            self.rect = Anchor::center(self.rect).place(size).snapped(self.px());
            self.place();
        }
        self.tell(None);
        self.sharpen();
    }

    /// 比原图小的时候，图层自己缩出来的字偏糊：停稳之后后台缩一张正好这么大的换上
    fn sharpen(&mut self) {
        let generation = self.stir();
        let Some(surface) = &self.surface else {
            return;
        };
        let px = self.px();
        let (w, h) = (
            (self.rect.w * px).round().max(1.0) as u32,
            (self.rect.h * px).round().max(1.0) as u32,
        );
        let (iw, ih) = self.image.dimensions();
        if self.dot.is_some() || (w >= iw && h >= ih) {
            surface.clear_fine();
            return;
        }
        let (app, label) = (
            self.window.app_handle().clone(),
            self.window.label().to_string(),
        );
        let (image, opaque, latest) = (self.image.clone(), self.opaque, self.generation.clone());
        let spawned = std::thread::Builder::new()
            .name("pin-sharpen".into())
            .spawn(move || {
                std::thread::sleep(SHARPEN_AFTER);
                let current = || latest.load(Ordering::Relaxed) == generation;
                if !current() {
                    return;
                }
                let Some(small) = pins::scaled(&image, w, h, opaque) else {
                    return;
                };
                if !current() {
                    return;
                }
                let small = Arc::new(small);
                let _ = app.run_on_main_thread(move || {
                    with(&label, |live| {
                        if live.generation.load(Ordering::Relaxed) == generation {
                            if let Some(surface) = &live.surface {
                                surface.set_fine(&small);
                            }
                        }
                    });
                });
            });
        if let Err(err) = spawned {
            tracing::warn!("缩小贴图的线程没起来：{err}");
        }
    }

    // ───────────── 告诉页面 ─────────────

    /// 图的左上角在屏幕外面时（长图、放大之后常有），读数放到露出来那部分的左上角，不然看不到。
    /// 缩放途中不挪：窗口每一帧都在走，页面跟不上，读数会一路抖；停下来再放过去
    fn hud_spot(&self) -> Option<(f64, f64)> {
        let w = pins::window_rect(&self.window)?;
        let (x, y) = (w.x + self.inset.0, w.y + self.inset.1);
        let seen = Rect::new(x, y, self.rect.w, self.rect.h).seen_on(&work_areas())?;
        let css = pins::css_unit(self.scale_factor());
        (seen.x > x + 1.0 || seen.y > y + 1.0).then(|| ((seen.x - w.x) / css, (seen.y - w.y) / css))
    }

    fn state(&self, hud: Option<Hud>) -> PinState {
        let css = pins::css_unit(self.scale_factor());
        let dot = self.dot.is_some();
        PinState {
            zoom: self.zoom.now(),
            opacity: self.opacity.to,
            through: state(self.window.app_handle())
                .pins
                .is_through(self.window.label()),
            collapsed: dot,
            zooming: self.moving,
            closing: self.closing.is_some(),
            native: self.surface.is_some() && (!dot || pins::Surface::DRAWS_DOT),
            x: self.inset.0 / css,
            y: self.inset.1 / css,
            width: self.rect.w / css,
            height: self.rect.h / css,
            hud,
            hud_at: (hud.is_some() && !self.moving)
                .then(|| self.hud_spot())
                .flatten(),
        }
    }

    /// 记进登记表，页面刚打开（或者重新加载）时用 `pin_info` 来取
    fn remember(&mut self, hud: Option<Hud>) -> PinState {
        let now = self.state(hud);
        state(self.window.app_handle()).pins.remember(
            self.window.label(),
            PinState {
                hud: None,
                hud_at: None,
                ..now.clone()
            },
        );
        now
    }

    fn tell(&mut self, hud: Option<Hud>) {
        self.told = Instant::now();
        let now = self.remember(hud);
        let label = self.window.label();
        if let Err(err) = self.window.emit_to(label, "pin-state", now) {
            tracing::debug!("告诉贴图页面失败：{err}");
        }
    }

    fn tell_sometimes(&mut self) {
        if self.told.elapsed() >= TELL_EVERY {
            self.tell(Some(Hud::Zoom));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fade_starts_and_ends_where_it_should() {
        let mut f = Fade::at(1.0);
        assert!(!f.running());
        f.go(0.5, 0.16);
        assert_eq!(f.now(), 1.0);
        let mut last = 1.0;
        for _ in 0..20 {
            f.step(1.0 / 60.0);
            assert!(f.now() <= last && f.now() >= 0.5);
            last = f.now();
        }
        assert!(!f.running());
        assert_eq!(f.now(), 0.5);
        // 变到一半又改主意：从现在的值接着走，不跳
        f.go(1.0, 0.16);
        f.step(0.03);
        let half = f.now();
        f.go(0.5, 0.16);
        assert_eq!(f.now(), half);
        // 目标就是现在的值：不算在动
        let mut same = Fade::at(0.3);
        same.go(0.3, 0.16);
        assert!(!same.running());
    }
}
