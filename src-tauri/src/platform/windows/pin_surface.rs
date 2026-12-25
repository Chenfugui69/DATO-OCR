//! 贴图的画面：图片由合成视觉对象（Windows.UI.Composition）画，垫在网页下面；网页只画上面的文字层、按钮和标记。
//!
//! 和 `effects.rs` 的毛玻璃背板同一套办法：窗口上挂一个 `DesktopWindowTarget`（`isTopmost = false`，在网页下面），
//! 图片传进 D3D11 表面当画刷。图片的大小写成"窗口客户区减去四周的边"（`RelativeSizeAdjustment`），它自己跟着窗口变：
//! 这样缩放时每一帧只有一个动作 —— `SetWindowPos` 一次改位置和大小，图和窗口不会分两帧到。
//!
//! ```text
//! root（管整体透明度；LayerVisual：先把里面合成一张再变淡，阴影不会从变淡的图后面透出来）
//!   ├ shadow   矩形阴影          （透明的图不要）
//!   ├ edge     图外面一圈细边    （同上）
//!   ├ picture ─ 一块或几块图
//!   └ fine     停稳之后换上的、正好这么大的一张
//! ```
//!
//! 单位就是物理像素。这里的函数除了 [`scaled`] 都**只能在 UI 线程调用**（合成器归 UI 线程）。
//! 任何一步失败都返回 `None`，上层改由网页画图。

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use tauri::{Manager, WebviewWindow};
use windows::core::Interface;
use windows::Foundation::Size;
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, D3D11_BOX};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOSENDCHANGING, SWP_NOZORDER,
};
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionBitmapInterpolationMode, CompositionDrawingSurface, CompositionGraphicsDevice,
    CompositionStretch, CompositionSurfaceBrush, Compositor, ContainerVisual, LayerVisual,
    SpriteVisual, Visual,
};
use windows_numerics::{Vector2, Vector3};

use super::capture::{gpu, Gpu};
use super::effects::compositor;
use super::input;
use crate::pin_zoom::Rect;
use crate::platform::pins::Shape;

/// 一张贴图纹理的上限；图片高过它就切成几段
const LARGEST: u32 = 16_384;
const TILE: u32 = 8192;
/// 一次转换、上传这么多行：不用为整张图再开一份内存
const BAND: u32 = 256;
/// 放大到这么多倍就按方格放大（看像素用），再小是平滑放大
const PIXELATED: f64 = 2.0;

// ───────────────────────── 单位 ─────────────────────────

/// 单位就是物理像素：截的图一个像素就是一个单位
pub fn px_per_unit(_scale: f64) -> f64 {
    1.0
}

/// 四周给阴影留的边。取整：窗口的边在整数上，图离窗口边也得是整数，图才清楚
pub fn margin(logical: f64, scale_factor: f64) -> f64 {
    (logical * scale_factor).round()
}

pub fn css_unit(scale_factor: f64) -> f64 {
    scale_factor
}

pub fn to_units(at: (i32, i32), _width: u32, _height: u32) -> (f64, f64) {
    (f64::from(at.0), f64::from(at.1))
}

pub fn pixel_scale(_rect: Rect) -> f64 {
    1.0
}

pub fn cursor() -> (f64, f64) {
    let (x, y) = input::cursor_position().unwrap_or((0, 0));
    (f64::from(x), f64::from(y))
}

fn window_box(h: HWND) -> Option<RECT> {
    let mut rc = RECT::default();
    // SAFETY: 句柄来自 Tauri 的窗口；窗口没了只是返回失败。
    unsafe { GetWindowRect(h, &mut rc) }.ok()?;
    Some(rc)
}

pub fn window_rect(window: &WebviewWindow) -> Option<Rect> {
    let rc = window_box(window.hwnd().ok()?)?;
    Some(Rect::new(
        f64::from(rc.left),
        f64::from(rc.top),
        f64::from(rc.right - rc.left),
        f64::from(rc.bottom - rc.top),
    ))
}

// ───────────────────────── 画面 ─────────────────────────

pub struct Surface {
    // 目标一释放，挂在窗口上的视觉树就没了，所以得一直拿着
    target: DesktopWindowTarget,
    compositor: Compositor,
    /// 图片的纹理在这台设备上。和抓屏共用（见 `capture::gpu`），拿着它就不会被当成空闲的放掉
    gpu: Arc<Gpu>,
    graphics: CompositionGraphicsDevice,
    root: LayerVisual,
    shadow: SpriteVisual,
    edge: SpriteVisual,
    picture: ContainerVisual,
    fine: SpriteVisual,
    brushes: RefCell<Vec<CompositionSurfaceBrush>>,
    width: Cell<u32>,
    opaque: Cell<bool>,
    nearest: Cell<bool>,
    margin: Cell<f32>,
    /// 现在的大小是写死的（窗口没能变到要的那么大），不是跟着窗口走
    fixed: Cell<Option<(i32, i32)>>,
}

/// 让一个视觉对象铺满窗口、四周留出 `inset`，窗口变大小时自己跟着变
fn fill(visual: &Visual, inset: f32) -> windows::core::Result<()> {
    visual.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
    visual.SetSize(Vector2 {
        X: -2.0 * inset,
        Y: -2.0 * inset,
    })?;
    visual.SetOffset(Vector3 {
        X: inset,
        Y: inset,
        Z: 0.0,
    })
}

/// 大小写死，不跟着窗口走
fn pin_down(visual: &Visual, inset: f32, width: i32, height: i32) -> windows::core::Result<()> {
    visual.SetRelativeSizeAdjustment(Vector2 { X: 0.0, Y: 0.0 })?;
    visual.SetSize(Vector2 {
        X: width as f32,
        Y: height as f32,
    })?;
    visual.SetOffset(Vector3 {
        X: inset,
        Y: inset,
        Z: 0.0,
    })
}

/// 图里的几行 → 预乘的 BGRA（合成器只认预乘的）
fn to_bgra(src: &[u8], dst: &mut [u8], opaque: bool) {
    if opaque {
        return crate::imaging::swap_rb_opaque(src, dst);
    }
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = u16::from(s[3]);
        let mul = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
        d.copy_from_slice(&[mul(s[2]), mul(s[1]), mul(s[0]), s[3]]);
    }
}

fn upload(
    gpu: &Gpu,
    graphics: &CompositionGraphicsDevice,
    image: &RgbaImage,
    rows: Range<u32>,
    opaque: bool,
) -> windows::core::Result<CompositionDrawingSurface> {
    let (w, h) = (image.width(), rows.end - rows.start);
    let surface = graphics.CreateDrawingSurface(
        Size {
            Width: w as f32,
            Height: h as f32,
        },
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        DirectXAlphaMode::Premultiplied,
    )?;
    let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
    let mut at = POINT::default();
    // SAFETY: 出参是栈上的 POINT；给的纹理只在 EndDraw 之前用。
    let texture: ID3D11Texture2D = unsafe { interop.BeginDraw(None, &mut at)? };
    let stride = w as usize * 4;
    let mut buf = vec![0u8; stride * BAND.min(h) as usize];
    let (left, top) = (at.x as u32, at.y as u32);
    for from in (0..h).step_by(BAND as usize) {
        let count = BAND.min(h - from);
        let start = (rows.start + from) as usize * stride;
        let bytes = count as usize * stride;
        to_bgra(
            &image.as_raw()[start..start + bytes],
            &mut buf[..bytes],
            opaque,
        );
        // 系统可能把好几个表面放在同一张大纹理里，只能写分给我们的那一块（从 `at` 开始）
        let part = D3D11_BOX {
            left,
            top: top + from,
            front: 0,
            right: left + w,
            bottom: top + from + count,
            back: 1,
        };
        // SAFETY: 源缓冲有 count 行、每行 stride 字节；目标范围在系统给的区域里。
        unsafe {
            gpu.context.UpdateSubresource(
                &texture,
                0,
                Some(&part),
                buf.as_ptr().cast(),
                stride as u32,
                0,
            );
        }
    }
    // SAFETY: 和上面的 BeginDraw 成对。
    unsafe { interop.EndDraw()? };
    Ok(surface)
}

impl Surface {
    /// 小圆点由网页画（裁圆、白边、阴影都在那边），图层这时藏起来
    pub const DRAWS_DOT: bool = false;

    pub fn attach(window: &WebviewWindow, image: &Arc<RgbaImage>, opaque: bool) -> Option<Self> {
        match Self::create(window, image, opaque) {
            Ok(surface) => Some(surface),
            Err(err) => {
                tracing::warn!("贴图的合成图层建不出来：{err}");
                None
            }
        }
    }

    fn create(
        window: &WebviewWindow,
        image: &Arc<RgbaImage>,
        opaque: bool,
    ) -> windows::core::Result<Self> {
        let h = window.hwnd().map_err(|_| windows::core::Error::empty())?;
        let gpu = gpu()?;
        let compositor = compositor()?;
        let interop: ICompositorInterop = compositor.cast()?;
        // SAFETY: 设备是有效的 D3D11 设备，带 BGRA 支持。
        let graphics = unsafe { interop.CreateGraphicsDevice(&gpu.device)? };
        let interop: ICompositorDesktopInterop = compositor.cast()?;
        // SAFETY: h 是本线程创建的存活窗口。isTopmost = false：挂在网页内容下面。
        let target = unsafe { interop.CreateDesktopWindowTarget(h, false)? };

        let root = compositor.CreateLayerVisual()?;
        let shadow = compositor.CreateSpriteVisual()?;
        let edge = compositor.CreateSpriteVisual()?;
        let picture = compositor.CreateContainerVisual()?;
        let fine = compositor.CreateSpriteVisual()?;
        edge.SetBrush(&compositor.CreateColorBrushWithColor(Color {
            A: 56,
            R: 0,
            G: 0,
            B: 0,
        })?)?;
        fine.SetIsVisible(false)?;
        fill(&root.cast()?, 0.0)?;
        let children = root.Children()?;
        children.InsertAtTop(&shadow)?;
        children.InsertAtTop(&edge)?;
        children.InsertAtTop(&picture)?;
        children.InsertAtTop(&fine)?;
        target.SetRoot(&root)?;

        let surface = Self {
            target,
            compositor,
            gpu,
            graphics,
            root,
            shadow,
            edge,
            picture,
            fine,
            brushes: RefCell::new(Vec::new()),
            width: Cell::new(1),
            opaque: Cell::new(true),
            nearest: Cell::new(false),
            margin: Cell::new(-1.0),
            fixed: Cell::new(None),
        };
        surface.load(image, opaque)?;
        Ok(surface)
    }

    fn brush(
        &self,
        surface: &CompositionDrawingSurface,
        mode: CompositionBitmapInterpolationMode,
    ) -> windows::core::Result<CompositionSurfaceBrush> {
        let brush = self.compositor.CreateSurfaceBrushWithSurface(surface)?;
        brush.SetStretch(CompositionStretch::Fill)?;
        brush.SetBitmapInterpolationMode(mode)?;
        Ok(brush)
    }

    fn load(&self, image: &Arc<RgbaImage>, opaque: bool) -> windows::core::Result<()> {
        let (w, h) = image.dimensions();
        if w == 0 || h == 0 || w > LARGEST {
            return Err(windows::core::Error::empty());
        }
        let step = if h > LARGEST { TILE } else { h };
        let mut tiles = Vec::new();
        for top in (0..h).step_by(step as usize) {
            let rows = top..(top + step).min(h);
            let surface = upload(&self.gpu, &self.graphics, image, rows.clone(), opaque)?;
            tiles.push((rows, surface));
        }
        // 全部传好了才换，传到一半失败的话原来的画面还在
        let children = self.picture.Children()?;
        children.RemoveAll()?;
        let mut brushes = Vec::new();
        for (rows, surface) in &tiles {
            let brush = self.brush(surface, CompositionBitmapInterpolationMode::Linear)?;
            let tile = self.compositor.CreateSpriteVisual()?;
            tile.SetBrush(&brush)?;
            tile.SetRelativeOffsetAdjustment(Vector3 {
                X: 0.0,
                Y: rows.start as f32 / h as f32,
                Z: 0.0,
            })?;
            tile.SetRelativeSizeAdjustment(Vector2 {
                X: 1.0,
                Y: (rows.end - rows.start) as f32 / h as f32,
            })?;
            children.InsertAtTop(&tile)?;
            brushes.push(brush);
        }
        self.shadow.SetIsVisible(opaque)?;
        self.edge.SetIsVisible(opaque)?;
        self.brushes.replace(brushes);
        self.width.set(w);
        self.opaque.set(opaque);
        self.nearest.set(false);
        self.clear_fine();
        Ok(())
    }

    pub fn set_image(&self, image: &Arc<RgbaImage>, opaque: bool) -> bool {
        match self.load(image, opaque) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!("贴图换图失败：{err}");
                false
            }
        }
    }

    pub fn clear_fine(&self) {
        let _ = self.fine.SetIsVisible(false);
        let _ = self.fine.SetBrush(None);
        let _ = self.picture.SetIsVisible(true);
    }

    /// 停稳之后换上一张正好这么大的图（见 [`scaled`]）：系统现缩的画面偏糊、有锯齿，小字看不清。
    /// 原来的图留着，再缩放时（`arrange`）马上换回去，不用重新上传
    pub fn set_fine(&self, image: &Arc<RgbaImage>) {
        if image.height() > LARGEST || image.width() > LARGEST {
            return;
        }
        let result = (|| -> windows::core::Result<()> {
            let opaque = self.opaque.get();
            let surface = upload(&self.gpu, &self.graphics, image, 0..image.height(), opaque)?;
            // 正好一比一，不需要插值
            let brush = self.brush(
                &surface,
                CompositionBitmapInterpolationMode::NearestNeighbor,
            )?;
            self.fine.SetBrush(&brush)?;
            self.fine.SetIsVisible(true)?;
            // 半透明的图叠两层会变浓，下面那层得藏掉
            self.picture.SetIsVisible(opaque)
        })();
        if let Err(err) = result {
            tracing::debug!("贴图换清楚的那张失败，照旧用原图：{err}");
            self.clear_fine();
        }
    }

    pub fn set_opacity(&self, opacity: f64) {
        let _ = self.root.SetOpacity(opacity as f32);
    }

    /// 显卡设备丢了（驱动更新、睡眠唤醒、切换显卡）：纹理全没了，要重新建
    pub fn lost(&self) -> bool {
        // SAFETY: 只查询设备状态。
        unsafe { self.gpu.device.GetDeviceRemovedReason() }.is_err()
    }

    /// 大小跟着窗口走；`fixed` 是窗口没能变到要的那么大时写死的大小
    fn lay_out(&self, margin: f32, fixed: Option<(i32, i32)>) -> windows::core::Result<()> {
        if self.margin.get() == margin && self.fixed.get() == fixed {
            return Ok(());
        }
        for (visual, grow) in [
            (self.shadow.cast::<Visual>()?, 0),
            (self.edge.cast()?, 1),
            (self.picture.cast()?, 0),
            (self.fine.cast()?, 0),
        ] {
            let inset = margin - grow as f32;
            match fixed {
                Some((w, h)) => pin_down(&visual, inset, w + 2 * grow, h + 2 * grow)?,
                None => fill(&visual, inset)?,
            }
        }
        if self.margin.get() != margin {
            // 留边是 12 个逻辑像素：阴影跟着缩放走，整个落在里面，不会在窗口边上被切断
            let k = margin / crate::pin::MARGIN as f32;
            let shadow = self.compositor.CreateDropShadow()?;
            shadow.SetBlurRadius(9.0 * k)?;
            shadow.SetOffset(Vector3 {
                X: 0.0,
                Y: 2.0 * k,
                Z: 0.0,
            })?;
            shadow.SetColor(Color {
                A: 72,
                R: 0,
                G: 0,
                B: 0,
            })?;
            self.shadow.SetShadow(&shadow)?;
        }
        self.margin.set(margin);
        self.fixed.set(fixed);
        Ok(())
    }

    fn arrange(&self, shape: &Shape) -> windows::core::Result<()> {
        self.clear_fine();
        self.root.SetIsVisible(!shape.dot)?;
        self.lay_out(shape.margin as f32, None)?;
        let nearest = shape.rect.w >= f64::from(self.width.get()) * PIXELATED - 0.5;
        if self.nearest.replace(nearest) != nearest {
            let mode = if nearest {
                CompositionBitmapInterpolationMode::NearestNeighbor
            } else {
                CompositionBitmapInterpolationMode::Linear
            };
            for brush in self.brushes.borrow().iter() {
                brush.SetBitmapInterpolationMode(mode)?;
            }
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // 纹理很大，明着关掉，不等引用计数慢慢归零
        let _ = self.target.SetRoot(None);
        let _ = self.target.Close();
        let _ = self.graphics.Close();
    }
}

pub fn place(
    window: &WebviewWindow,
    surface: Option<&Surface>,
    shape: &Shape,
) -> Option<(f64, f64)> {
    let h = window.hwnd().ok()?;
    let r = shape.rect;
    let m = shape.margin.round() as i32;
    // 两条边各自取整，宽高由边相减得来：分开取整的话对边会一帧进一帧出地抖
    let (x0, y0) = (r.x.round() as i32, r.y.round() as i32);
    let w = ((r.x + r.w).round() as i32 - x0).max(1);
    let hh = ((r.y + r.h).round() as i32 - y0).max(1);
    if let Some(surface) = surface {
        if let Err(err) = surface.arrange(shape) {
            tracing::debug!("贴图图层没排好：{err}");
        }
    }
    let (want_w, want_h) = (w + 2 * m, hh + 2 * m);
    // NOSENDCHANGING：不加的话系统会把窗口限制在屏幕大小以内，长图、放大之后的图就被压扁了。
    // NOCOPYBITS：不要把旧画面拷到新位置，那一帧会错位
    // SAFETY: h 是存活的 Tauri 窗口。
    let moved = unsafe {
        SetWindowPos(
            h,
            None,
            x0 - m,
            y0 - m,
            want_w,
            want_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOSENDCHANGING,
        )
    };
    if let Err(err) = moved {
        tracing::debug!("贴图窗口没摆好：{err}");
        return None;
    }
    // 万一还是被限制了：图照原来的大小画，露不出来的切掉，不跟着窗口压扁
    if let (Some(surface), Some(rc)) = (surface, window_box(h)) {
        if rc.right - rc.left < want_w || rc.bottom - rc.top < want_h {
            let _ = surface.lay_out(m as f32, Some((w, hh)));
        }
    }
    Some((f64::from(m), f64::from(m)))
}

/// 合成器自己按批提交，不用催
pub fn flush() {}

/// 同一轮消息里改的东西合成器本来就一起提交
pub fn together<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// 缩成正好 `width`×`height`。放后台线程做
pub fn scaled(image: &Arc<RgbaImage>, width: u32, height: u32, opaque: bool) -> Option<RgbaImage> {
    if width == 0 || height == 0 {
        return None;
    }
    Some(if opaque {
        image::imageops::resize(
            &**image,
            width,
            height,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        crate::imaging::resize_sharp(image, width, height)
    })
}

/// Windows 上建窗时给的位置当场就生效了，不用等
pub fn next_turn(f: impl FnOnce() + Send + 'static) {
    f();
}

// ───────────────────────── 帧时钟 ─────────────────────────

/// 一个线程跟着系统合成的节奏，每合成一次往 UI 线程投一帧。上一帧还没处理完就跳过，不堆积。
///
/// 两块屏刷新率不同时 `DwmFlush` 可能只按其中一块走，动画按真实的时间算，快慢不会错，只是帧数少些。
pub struct FrameClock {
    stop: Arc<AtomicBool>,
    beat: Arc<parking_lot::Mutex<Instant>>,
}

/// 这么久没来一帧就算停摆
const STALL: Duration = Duration::from_millis(250);

impl FrameClock {
    /// `timer`：不等系统合成，按固定的间隔走
    pub fn start(window: &WebviewWindow, tick: fn(&str, f64), timer: bool) -> Option<Self> {
        let app = window.app_handle().clone();
        let label = window.label().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let beat = Arc::new(parking_lot::Mutex::new(Instant::now()));
        let (stopped, beats) = (stop.clone(), beat.clone());
        let spawned = std::thread::Builder::new()
            .name("pin-clock".into())
            .spawn(move || {
                let busy = Arc::new(AtomicBool::new(false));
                while !stopped.load(Ordering::Relaxed) {
                    let began = Instant::now();
                    // SAFETY: 没有参数，只是等系统合成完这一帧。
                    let synced = !timer && unsafe { DwmFlush() }.is_ok();
                    // 没等就回来了（远程桌面、合成器没在画）：别空转
                    if !synced || began.elapsed() < Duration::from_millis(2) {
                        std::thread::sleep(Duration::from_millis(7));
                    }
                    if busy.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    let (done, stopped, beats) = (busy.clone(), stopped.clone(), beats.clone());
                    let label = label.clone();
                    let posted = app.run_on_main_thread(move || {
                        // 排队的工夫里已经停了
                        if !stopped.load(Ordering::Relaxed) {
                            let dt = {
                                let now = Instant::now();
                                let last = std::mem::replace(&mut *beats.lock(), now);
                                now.duration_since(last).as_secs_f64()
                            };
                            tick(&label, dt);
                        }
                        done.store(false, Ordering::Release);
                    });
                    if posted.is_err() {
                        break;
                    }
                }
            });
        match spawned {
            Ok(_) => Some(Self { stop, beat }),
            Err(err) => {
                tracing::warn!("贴图动画的线程没起来：{err}");
                None
            }
        }
    }

    pub fn stalled(&self) -> bool {
        self.beat.lock().elapsed() > STALL
    }
}

impl Drop for FrameClock {
    /// 不等线程：可能就是在它投过来的那一帧里丢的
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    /// 换成预乘的 BGRA：全透明的地方颜色也得是 0，不然合成出来一圈亮边
    #[test]
    fn pixels_are_premultiplied_bgra() {
        let src = [200, 100, 50, 255, 200, 100, 50, 128, 200, 100, 50, 0];
        let mut dst = [9u8; 12];
        super::to_bgra(&src, &mut dst, false);
        assert_eq!(dst, [50, 100, 200, 255, 25, 50, 100, 128, 0, 0, 0, 0]);
    }
}
