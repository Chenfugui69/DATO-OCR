//! 贴图：把截图钉在屏幕最上层（规格 02 §6，参照 Snipaste）。
//!
//! 每张贴图一个窗口 `pin-{id}`。窗口四周留一圈透明边距画阴影，所以窗口尺寸 =
//! 图片尺寸 + 2 × 边距。图片由原生图层画在网页下面（见 `pin_live`、`platform::pins`），挂不上时网页经
//! `shot:` 协议自己画。这里管登记、关掉、恢复、改图；屏幕上的位置、缩放、动画都在 `pin_live`。
//! 贴图窗口**默认不排除抓屏**：用户可能就是想把贴图截进下一张图里。

use std::collections::HashMap;
use std::sync::Arc;

use image::RgbaImage;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::error::{AppError, AppResult};
use crate::pin_live::{self, PinState, Start};
use crate::platform::{self, FloatingKind};
use crate::state::state;
use crate::{tray, wm};

/// 阴影边距（逻辑像素）
pub const MARGIN: f64 = 12.0;
pub const LABEL_PREFIX: &str = "pin-";

pub struct PinEntry {
    pub image: Arc<RgbaImage>,
    pub scale: f64,
    /// 图自己是按几倍截的，说不清是 None。`scale` 是贴上去时那块屏的，两块屏倍率不同时会不一样
    own_scale: Option<f64>,
    /// 图里没有透明的地方（自由选区、拼图会有）
    opaque: bool,
    /// 最近一次告诉页面的样子
    state: PinState,
}

/// 贴图窗口画好第一帧时要做的事（截图遮罩等到这时才收）
pub type OnReady = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub struct PinRegistry {
    pins: Mutex<HashMap<String, PinEntry>>,
    /// 贴图里识别出来的文字（第一次要的时候才识别，见 `text`）
    texts: Mutex<HashMap<String, Arc<Vec<PinText>>>>,
    /// 最近关掉的几张贴图（新的在后面），"恢复刚关闭的贴图"用
    closed: Mutex<Vec<ClosedPin>>,
    /// 还没显示出来的贴图：页面把图画好之后才显示窗口（见 `ready`）；带着开始建的时间，记耗时用
    waiting: Mutex<HashMap<String, (std::time::Instant, Option<OnReady>)>>,
    /// 正在鼠标穿透的贴图 → 穿透之前的不透明度（穿透时会调淡，关掉要还回去）
    through: Mutex<HashMap<String, f64>>,
    /// 旋转、翻转一次做一个：两下点得很快时都从同一张图开始转，就会丢掉一下
    turning: Mutex<()>,
}

impl PinRegistry {
    pub fn image(&self, label: &str) -> Option<Arc<RgbaImage>> {
        self.pins.lock().get(label).map(|p| p.image.clone())
    }

    /// 贴图的图和它的缩放（贴上去时所在屏幕的）
    pub fn image_scaled(&self, label: &str) -> Option<(Arc<RgbaImage>, f64)> {
        self.pins.lock().get(label).map(|p| (p.image.clone(), p.scale))
    }

    pub fn labels(&self) -> Vec<String> {
        self.pins.lock().keys().cloned().collect()
    }

    pub fn contains(&self, label: &str) -> bool {
        self.pins.lock().contains_key(label)
    }

    /// 记下这张贴图现在的样子，页面打开时来取
    pub fn remember(&self, label: &str, state: PinState) {
        if let Some(entry) = self.pins.lock().get_mut(label) {
            entry.state = state;
        }
    }

    pub fn is_through(&self, label: &str) -> bool {
        self.through.lock().contains_key(label)
    }

    /// 几张贴图在鼠标穿透（托盘图标、菜单要用）
    pub fn through_count(&self) -> usize {
        self.through.lock().len()
    }
}

/// 关掉的贴图：图，和它关掉时的位置、大小、不透明度
struct ClosedPin {
    image: Arc<RgbaImage>,
    scale: f64,
    own_scale: Option<f64>,
    start: Start,
}

/// 关掉的贴图留几张（只在内存里，退出就没了）
const CLOSED_KEEP: usize = 5;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinInfo {
    pub image_id: String,
    /// 图片物理像素尺寸
    pub width: u32,
    pub height: u32,
    /// 图里没有透明的地方。有的话页面不在外面画方框
    pub opaque: bool,
    pub margin: f64,
    /// 现在的样子，之后的变化走 `pin-state` 事件
    pub state: PinState,
}

/// 贴图里的一段文字：识别出来的四边形取外接框，图片物理像素坐标。
/// 页面按这些框在图上铺一层透明文字，鼠标就能直接选中、复制。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PinText {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 页面最多等这么久；到点还没画好也把窗口显示出来
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);
/// 贴图显示之后等两三帧再做 `on_ready`：等它真的画上了屏幕再收截图遮罩，中间才不会闪
const ON_SCREEN: std::time::Duration = std::time::Duration::from_millis(40);

/// `at`：图片左上角的屏幕物理坐标（即原选区位置），贴图出现在原地。
///
/// 图由原生图层画，窗口一建好图就在里面，马上显示，不用等网页（新建一个网页窗口要两三百毫秒）。
/// 图层挂不上时窗口先藏着，等页面把图画出来（`ready`）才显示：先显示的话是一个空窗口，图过一会儿才冒出来。
/// `on_ready` 在窗口显示之后调用 —— 从截图工具条点"贴图"时，遮罩就是等到这时才收的，冻结的画面直接换成贴图，
/// 中间不闪。
///
/// `scale`：要贴的那块屏的缩放；`own_scale`：图自己是按几倍截的（说不清就是 None）。
pub fn create(
    app: &AppHandle,
    image: Arc<RgbaImage>,
    at: (i32, i32),
    scale: f64,
    own_scale: Option<f64>,
    on_ready: Option<OnReady>,
) -> AppResult<String> {
    let start = Start {
        origin: platform::pins::to_units(at, image.width(), image.height()),
        zoom: 1.0,
        opacity: 1.0,
    };
    create_at(app, image, scale, own_scale, start, on_ready)
}

/// 没有原来位置的图（截图库、编辑窗口里的）：贴在鼠标那块屏的正中
pub fn create_centered(
    app: &AppHandle,
    image: Arc<RgbaImage>,
    own_scale: Option<f64>,
) -> AppResult<String> {
    let monitor = wm::monitor_under_cursor().ok_or_else(|| AppError::msg("没有显示器"))?;
    let wa = monitor.work_area;
    let x = wa.x + (wa.width as i32 - image.width() as i32).max(0) / 2;
    let y = wa.y + (wa.height as i32 - image.height() as i32).max(0) / 2;
    create(app, image, (x, y), monitor.scale_factor, own_scale, None)
}

fn create_at(
    app: &AppHandle,
    image: Arc<RgbaImage>,
    scale: f64,
    own_scale: Option<f64>,
    start: Start,
    on_ready: Option<OnReady>,
) -> AppResult<String> {
    let st = state(app);
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let label = format!("{LABEL_PREFIX}{id}");
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let opaque = !crate::imaging::has_alpha(&image);
    st.images.put(label.clone(), image.clone());
    st.pins.pins.lock().insert(
        label.clone(),
        PinEntry {
            image: image.clone(),
            scale,
            own_scale,
            opaque,
            state: PinState::default(),
        },
    );

    let started = std::time::Instant::now();
    st.pins
        .waiting
        .lock()
        .insert(label.clone(), (started, on_ready));
    let timer_app = app.clone();
    let timer_label = label.clone();
    std::thread::spawn(move || {
        std::thread::sleep(READY_TIMEOUT);
        show_when_ready(&timer_app, &timer_label, true);
    });

    let frame = pin_live::first_frame(&image, scale, &start);
    let ui_app = app.clone();
    let ui_label = label.clone();
    app.run_on_main_thread(move || {
        let pinned = wm::builder(&ui_app, &ui_label)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .shadow(false)
            .focused(true)
            .position(frame.x, frame.y)
            .inner_size(frame.w, frame.h);
        match platform::build_floating(pinned, FloatingKind::Panel) {
            Ok(window) => {
                tracing::debug!(build_ms = started.elapsed().as_millis() as u64, "贴图窗口建好");
                if pin_live::open(&window, image, opaque, scale, start) {
                    ready(&ui_app, &ui_label);
                }
            }
            Err(err) => {
                tracing::error!("创建贴图窗口失败：{err}");
                ready(&ui_app, &ui_label);
                remove(&ui_app, &ui_label);
            }
        }
    })?;
    Ok(label)
}

pub fn info(app: &AppHandle, label: &str) -> AppResult<PinInfo> {
    let st = state(app);
    let pins = st.pins.pins.lock();
    let entry = pins
        .get(label)
        .ok_or_else(|| AppError::NotFound("贴图".into()))?;
    Ok(PinInfo {
        image_id: label.to_string(),
        width: entry.image.width(),
        height: entry.image.height(),
        opaque: entry.opaque,
        margin: MARGIN,
        state: entry.state.clone(),
    })
}

/// 图画好了（原生图层挂上了，或者页面画完了，或者等超时了）：显示窗口，做 `on_ready`。每张贴图只生效一次。
pub fn ready(app: &AppHandle, label: &str) {
    show_when_ready(app, label, false);
}

fn show_when_ready(app: &AppHandle, label: &str, timed_out: bool) {
    let Some((started, on_ready)) = state(app).pins.waiting.lock().remove(label) else {
        return;
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if timed_out {
        tracing::warn!(elapsed_ms, "贴图页面迟迟没画好，先把窗口显示出来");
    } else {
        tracing::info!(elapsed_ms, "贴图可见");
    }
    let ui_app = app.clone();
    let label = label.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = ui_app.get_webview_window(&label) {
            let _ = window.show();
            let _ = platform::take_focus(&window);
            platform::pins::flush();
        }
        let Some(f) = on_ready else { return };
        let app = ui_app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(ON_SCREEN);
            let _ = app.run_on_main_thread(f);
        });
    });
}

/// 贴图里的文字。第一次要时识别（鼠标移到贴图上时页面来要），之后用缓存。
pub fn text(app: &AppHandle, label: &str) -> AppResult<Arc<Vec<PinText>>> {
    let st = state(app);
    if let Some(cached) = st.pins.texts.lock().get(label) {
        return Ok(cached.clone());
    }
    let image = st
        .pins
        .image(label)
        .ok_or_else(|| AppError::NotFound("贴图".into()))?;
    let result = crate::ocr::recognize(app, &image, None, false)?;
    let texts: Vec<PinText> = result
        .blocks
        .into_iter()
        .filter(|b| !b.text.trim().is_empty())
        .map(|b| {
            let xs = b.quad.map(|p| p[0]);
            let ys = b.quad.map(|p| p[1]);
            let x = xs.iter().copied().fold(f64::INFINITY, f64::min);
            let y = ys.iter().copied().fold(f64::INFINITY, f64::min);
            PinText {
                text: b.text,
                x,
                y,
                width: xs.iter().copied().fold(f64::NEG_INFINITY, f64::max) - x,
                height: ys.iter().copied().fold(f64::NEG_INFINITY, f64::max) - y,
            }
        })
        .collect();
    let texts = Arc::new(texts);
    // 识别的这段时间里贴图可能已经关了、转过方向了：不是现在这张图的就不留，不然之后选字的位置全是错的。
    // 拿着图的锁存：`transform` 先换图再清这里，两边不会交错
    let pins = st.pins.pins.lock();
    if pins.get(label).is_some_and(|p| Arc::ptr_eq(&p.image, &image)) {
        st.pins.texts.lock().insert(label.to_string(), texts.clone());
    }
    drop(pins);
    Ok(texts)
}

fn remove(app: &AppHandle, label: &str) {
    let st = state(app);
    st.pins.pins.lock().remove(label);
    // 关掉的是穿透中的贴图：托盘图标要跟着变回去，不然一直亮着、点了又没得关
    let was_through = st.pins.through.lock().remove(label).is_some();
    if was_through {
        tray::refresh_state(app);
    }
    st.pins.texts.lock().remove(label);
    st.images.remove(label);
    // 识别表格 / 公式时放进去的底图、原图
    st.images.remove_prefix(&format!("{label}-"));
}

/// 马上关掉。只能在主线程上调
pub fn close(app: &AppHandle, label: &str) {
    // 先停时钟、摘图层，再销毁窗口
    let last = pin_live::leave(label);
    remember_closed(app, label, last);
    remove(app, label);
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.destroy();
    }
}

/// 淡出之后关掉（用户关一张贴图）。只能在主线程上调
pub fn dismiss(app: &AppHandle, label: &str) {
    if !pin_live::fade_away(label) {
        return close(app, label);
    }
    // 淡出靠屏幕刷新一帧帧走，窗口要是在屏幕外面就不走了：到点一定关掉。已经关了的再关一次没有影响
    let (app, label) = (app.clone(), label.to_string());
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || close(&ui, &label));
    });
}

/// 关之前记下图和它最后的样子，"恢复刚关闭的贴图"时原样放回去
fn remember_closed(app: &AppHandle, label: &str, last: Option<Start>) {
    let st = state(app);
    let entry = st
        .pins
        .pins
        .lock()
        .get(label)
        .map(|p| (p.image.clone(), p.scale, p.own_scale));
    let (Some((image, scale, own_scale)), Some(mut start)) = (entry, last) else {
        return;
    };
    // 穿透时调淡了：记的是穿透之前的，恢复出来也不穿透
    if let Some(before) = st.pins.through.lock().get(label) {
        start.opacity = *before;
    }
    let mut closed = st.pins.closed.lock();
    closed.push(ClosedPin {
        image,
        scale,
        own_scale,
        start,
    });
    let extra = closed.len().saturating_sub(CLOSED_KEEP);
    closed.drain(..extra);
}

/// 恢复最近关掉的一张贴图。没有可恢复的返回 false。
pub fn restore_last(app: &AppHandle) -> AppResult<bool> {
    let Some(last) = state(app).pins.closed.lock().pop() else {
        return Ok(false);
    };
    let start = pin_live::on_screen(&last.image, last.scale, last.start);
    create_at(app, last.image, last.scale, last.own_scale, start, None)?;
    Ok(true)
}

/// 把剪贴板里的图（剪贴板历史里最新的一条）贴到鼠标所在的位置。
pub fn pin_clipboard(app: &AppHandle) -> AppResult<()> {
    let st = state(app);
    let latest = st.db.with(|c| crate::storage::clipboard::latest_kind(c))?;
    let Some((id, kind)) = latest else {
        return Err(AppError::msg("剪贴板里没有图片"));
    };
    if kind != "image" {
        return Err(AppError::msg("剪贴板里没有图片"));
    }
    pin_clip_item(app, id)
}

/// 把剪贴板历史里的一张图贴到鼠标所在的位置。
pub fn pin_clip_item(app: &AppHandle, id: i64) -> AppResult<()> {
    let crate::platform::ClipboardPayload::Image { image, scale: own_scale, .. } =
        crate::clipboard::payload_of(app, id, false)?
    else {
        return Err(AppError::msg("剪贴板里没有图片"));
    };
    let monitor = wm::monitor_under_cursor();
    let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor);
    let (cx, cy) = platform::cursor_position().unwrap_or((0, 0));
    let (w, h) = (image.width() as i32, image.height() as i32);
    // 以鼠标为中心摆，尽量别出屏幕
    let mut at = (cx - w / 2, cy - h / 2);
    if let Some(m) = monitor {
        let b = m.work_area;
        at.0 = at.0.min(b.x + b.width as i32 - w).max(b.x);
        at.1 = at.1.min(b.y + b.height as i32 - h).max(b.y);
    }
    let own_scale = crate::library::own_scale(own_scale);
    create(app, Arc::new(image), at, scale, own_scale, None)?;
    Ok(())
}

/// 旋转 / 翻转贴图。直接改存着的那张图：复制、保存、识字、选字拿到的都是转过的。
/// 在工作线程上调：转大图要一会儿，而且要等主线程把画面换好。
pub fn transform(app: &AppHandle, label: &str, op: &str) -> AppResult<PinInfo> {
    use image::imageops;
    let st = state(app);
    let _one_at_a_time = st.pins.turning.lock();
    let gone = || AppError::NotFound("贴图".into());
    // 转图时不拿着登记表的锁：主线程每一帧都要看它
    let image = st.pins.image(label).ok_or_else(gone)?;
    let next = Arc::new(match op {
        "rotateCw" => imageops::rotate90(&*image),
        "rotateCcw" => imageops::rotate270(&*image),
        "flipH" => imageops::flip_horizontal(&*image),
        "flipV" => imageops::flip_vertical(&*image),
        _ => return Err(AppError::msg("不认识的变换")),
    });
    let opaque = {
        let mut pins = st.pins.pins.lock();
        let entry = pins.get_mut(label).ok_or_else(gone)?;
        entry.image = next.clone();
        entry.opaque
    };
    st.images.put(label.to_string(), next.clone());
    // 识别出来的字位置不对了，下次重新识别
    st.pins.texts.lock().remove(label);
    let (tx, rx) = std::sync::mpsc::channel();
    let ui_label = label.to_string();
    app.run_on_main_thread(move || {
        pin_live::replace(&ui_label, next, opaque);
        let _ = tx.send(());
    })?;
    // 等换好了再把新的大小告诉页面。主线程忙的话不一直等，之后的 `pin-state` 会补上
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
    info(app, label)
}

/// 把贴图送进编辑器画标注（编辑完可以再贴、复制或保存）。
pub fn edit(app: &AppHandle, label: &str) -> AppResult<()> {
    let (image, source) = state(app)
        .pins
        .pins
        .lock()
        .get(label)
        .map(|p| {
            let source = crate::editor::Source {
                own_scale: p.own_scale,
                ..crate::editor::Source::shot(None, p.scale)
            };
            (p.image.clone(), source)
        })
        .ok_or_else(|| AppError::NotFound("贴图".into()))?;
    // 贴图和编辑器都只读这张图，共用一份，不用整张复制
    crate::editor::open_shared(app, image, source)?;
    Ok(())
}

/// 鼠标穿透时最多这么不透明：不透明的贴图穿透了也看不到后面，等于白穿透
const THROUGH_OPACITY: f64 = 0.5;

/// 开 / 关一张贴图的鼠标穿透：点到贴图上等于点到它下面的窗口。开的时候顺手调淡，关掉时回到原来的不透明度。
/// 哪个线程都能调
pub fn set_through(app: &AppHandle, label: &str, on: bool) {
    let (ui, label) = (app.clone(), label.to_string());
    let _ = app.run_on_main_thread(move || {
        let Some(now) = pin_live::opacity(&label) else {
            return;
        };
        let pins = &state(&ui).pins;
        let opacity = if on {
            let mut through = pins.through.lock();
            // 已经在穿透了：再记一次就会把调淡之后的当成原来的
            if through.contains_key(&label) {
                return;
            }
            through.insert(label.clone(), now);
            now.min(THROUGH_OPACITY)
        } else {
            let before = pins.through.lock().remove(&label);
            match before {
                Some(before) => before,
                None => return,
            }
        };
        pin_live::set_opacity(&label, opacity, false);
        pin_live::set_through(&label, on);
        tray::refresh_state(&ui);
    });
}

/// 所有贴图都恢复接收鼠标（从托盘菜单关掉"鼠标穿透"）。
pub fn release_click_through(app: &AppHandle) {
    let labels: Vec<String> = state(app).pins.through.lock().keys().cloned().collect();
    for label in labels {
        set_through(app, &label, false);
    }
}

pub fn close_all(app: &AppHandle) {
    for label in state(app).pins.labels() {
        close(app, &label);
    }
    // 颜色贴图不在登记表里（没有图），直接关窗口
    for (label, window) in app.webview_windows() {
        if label.starts_with(COLOR_PREFIX) {
            let _ = window.close();
        }
    }
}

/// 颜色贴图的窗口标签前缀；后面跟 6 位十六进制颜色和一个随机后缀，页面从标签里读颜色
pub const COLOR_PREFIX: &str = "pin-color-";
/// 颜色贴图收起时的大小（逻辑像素，含阴影的留边）
const COLOR_SIZE: (f64, f64) = (200.0, 60.0);

/// 颜色贴图（截图时取色，按 P）：屏幕上一张小卡片，色块 + HEX，点开看 RGB / HSL、复制。
/// `at`：卡片左上角的屏幕物理坐标（鼠标位置）。
pub fn create_color(app: &AppHandle, rgb: [u8; 3], at: (i32, i32), scale: f64) -> AppResult<String> {
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let label = format!(
        "{COLOR_PREFIX}{:02x}{:02x}{:02x}-{id}",
        rgb[0], rgb[1], rgb[2]
    );
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let ui_app = app.clone();
    let ui_label = label.clone();
    app.run_on_main_thread(move || {
        let builder = wm::builder(&ui_app, &ui_label)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .shadow(false)
            .focused(false)
            .position(f64::from(at.0) / scale, f64::from(at.1) / scale)
            .inner_size(COLOR_SIZE.0, COLOR_SIZE.1);
        match platform::build_floating(builder, FloatingKind::Panel) {
            Ok(window) => {
                let _ = platform::place_window(
                    &window,
                    at.0,
                    at.1,
                    (COLOR_SIZE.0 * scale).round() as u32,
                    (COLOR_SIZE.1 * scale).round() as u32,
                );
                // 卡片背景是透明的，页面还没画出来时显示也只是一块透明，不用等
                if let Err(err) = platform::show_without_activate(&window) {
                    tracing::warn!("显示颜色贴图失败：{err}");
                }
            }
            Err(err) => tracing::error!("创建颜色贴图失败：{err}"),
        }
    })?;
    Ok(label)
}
