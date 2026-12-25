//! 贴图的画面：图片由原生图层画，垫在网页下面；网页只画上面的文字层、按钮和标记。
//!
//! 为什么不让网页画：网页的画面比窗口晚一两帧，缩放时窗口先变、图片后跟，鼠标底下的点每一帧都在晃。
//! 图层和窗口在同一次提交里改，图片和窗口永远是同一帧的（2026-12 实测：网页画每帧偏 4～12 像素，图层画全程 0）。
//!
//! 图层树（`stage` 管整体透明度，图和阴影一起变淡，阴影不会从变淡的图后面透出来）：
//! ```text
//! stage ─ shadow   矩形阴影            （透明的图、小圆点不要）
//!       ├ edge     图外面一圈细边      （同上）
//!       └ clip ─┬ image ─ 一块或几块图 （按图片像素排好，缩放只改 image 的变换，不用重新上传）
//!               └ fine                  停稳之后换上的、正好这么大的一张（见 `Surface::set_fine`）
//! ```
//!
//! 坐标：上层给的是"点"，原点左上、y 向下；图层在视图里 y 向上，进来时翻一下。
//! 视图和图层都归主线程，这里的函数除了 [`scaled`] 都**只能在主线程调用**。

use std::cell::Cell;
use std::sync::{Arc, OnceLock};

use image::RgbaImage;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSEvent, NSEventModifierFlags, NSView, NSWindow,
    NSWindowOrderingMode,
};
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGSize};
use objc2_core_graphics::{CGColor, CGPath};
use objc2_quartz_core::{
    kCAFilterLinear, kCAFilterNearest, kCAFilterTrilinear, CAEdgeAntialiasingMask, CALayer,
    CATransaction,
};
use tauri::WebviewWindow;

use super::frame_link::FrameLink;
use super::util::{cgimage_rows, ns_window, on_main_async, rgba_from_cgimage, CgImage};
use super::wheel::{self, NOTCH};
use super::{ffi::CGRect, geometry};
use crate::pin_zoom::Rect;
use crate::platform::pins::{Input, Shape};

/// 图片高过这么多就切成几段：一张贴图纹理有上限，超过了系统会先缩小再画，字就糊了
const WHOLE: u32 = 8192;
const TILE: u32 = 4096;
/// 宽过这个（纹理的上限）不切，交给网页画。横着这么长的图基本没有
const WIDEST: u32 = 16_384;
/// 放大到这么多倍就按方格放大（看像素用），再小是平滑放大
const PIXELATED: f64 = 2.0;

// ───────────────────────── 单位 ─────────────────────────

/// 贴图用的屏幕单位是"点"：图片按截图时那块屏的缩放换算成点
pub fn px_per_unit(scale: f64) -> f64 {
    scale
}

/// 四周给阴影留的边（`logical`：逻辑像素）
pub fn margin(logical: f64, _scale_factor: f64) -> f64 {
    logical
}

/// 一个 CSS 像素是几个单位
pub fn css_unit(_scale_factor: f64) -> f64 {
    1.0
}

/// 屏幕物理坐标 → 点（图片左上角）
pub fn to_units(at: (i32, i32), width: u32, height: u32) -> (f64, f64) {
    let r = geometry::rect_to_points(crate::platform::PhysicalRect::new(
        at.0, at.1, width, height,
    ));
    (r.origin.x, r.origin.y)
}

/// 这个位置在哪块屏上，那块屏一个点是几个像素
pub fn pixel_scale(rect: Rect) -> f64 {
    let (x, y) = rect.center();
    geometry::scale_at(CGPoint::new(x, y))
}

pub fn cursor() -> (f64, f64) {
    let p = geometry::flip_point(NSEvent::mouseLocation());
    (p.x, p.y)
}

/// 窗口外框现在在哪、多大（用户会拖着贴图走，要现问）
pub fn window_rect(window: &WebviewWindow) -> Option<Rect> {
    let ns = ns_window(window, MainThreadMarker::new()?)?;
    let f = geometry::flip(ns.frame());
    Some(Rect::new(
        f.origin.x,
        f.origin.y,
        f.size.width,
        f.size.height,
    ))
}

// ───────────────────────── 图层 ─────────────────────────

pub struct Surface {
    view: Retained<NSView>,
    stage: Retained<CALayer>,
    shadow: Retained<CALayer>,
    edge: Retained<CALayer>,
    clip: Retained<CALayer>,
    image: Retained<CALayer>,
    fine: Retained<CALayer>,
    /// 图片的像素大小
    size: Cell<(f64, f64)>,
    opaque: Cell<bool>,
    nearest: Cell<bool>,
}

/// 关掉隐式动画再改图层：图层自己会把每次改动做成 0.25 秒的过渡，和逐帧驱动打架
fn quietly<R>(f: impl FnOnce() -> R) -> R {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    let r = f();
    CATransaction::commit();
    r
}

fn set_contents(layer: &CALayer, image: Option<&CgImage>) {
    // SAFETY: CGImage 是 CoreFoundation 对象，可以当 id 交给图层；图层自己会持有它。
    unsafe { layer.setContents(image.map(|i| &*i.0.cast::<AnyObject>())) };
}

impl Surface {
    /// 圆点也由图层画（裁成圆），网页只画外面那圈白边
    pub const DRAWS_DOT: bool = true;

    /// 把图层挂到窗口的网页底下。`opaque`：图里没有透明的地方。挂不上返回 `None`，由网页画图
    pub fn attach(window: &WebviewWindow, image: &Arc<RgbaImage>, opaque: bool) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let content = ns_window(window, mtm)?.contentView()?;
        let view = NSView::initWithFrame(mtm.alloc(), content.bounds());
        let root = CALayer::new();
        // 先给图层再说"要图层"：这样图层树归我们自己管，AppKit 不会来动里面的东西
        view.setLayer(Some(&root));
        view.setWantsLayer(true);
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let surface = Self {
            view,
            stage: CALayer::new(),
            shadow: CALayer::new(),
            edge: CALayer::new(),
            clip: CALayer::new(),
            image: CALayer::new(),
            fine: CALayer::new(),
            size: Cell::new((1.0, 1.0)),
            opaque: Cell::new(true),
            nearest: Cell::new(false),
        };
        let black = |alpha: f64| CGColor::new_srgb(0.0, 0.0, 0.0, alpha);
        surface.stage.setAllowsGroupOpacity(true);
        // 留边只有 12 点，阴影要整个落在里面：再大一点就会在窗口边上被齐齐切断
        surface.shadow.setShadowColor(Some(&black(1.0)));
        surface.shadow.setShadowOpacity(0.28);
        surface.shadow.setShadowRadius(4.5);
        surface.shadow.setShadowOffset(CGSize::new(0.0, -2.0));
        surface.edge.setBackgroundColor(Some(&black(0.22)));
        surface.fine.setHidden(true);
        for layer in [&surface.stage, &surface.clip, &surface.image, &surface.fine] {
            layer.setAnchorPoint(CGPoint::new(0.0, 0.0));
        }
        root.addSublayer(&surface.stage);
        surface.stage.addSublayer(&surface.shadow);
        surface.stage.addSublayer(&surface.edge);
        surface.stage.addSublayer(&surface.clip);
        surface.clip.addSublayer(&surface.image);
        surface.clip.addSublayer(&surface.fine);
        if !surface.set_image(image, opaque) {
            return None;
        }
        content.addSubview_positioned_relativeTo(&surface.view, NSWindowOrderingMode::Below, None);
        Some(surface)
    }

    /// 换图（旋转、翻转之后）。放不进图层返回 false，画面不变
    pub fn set_image(&self, image: &Arc<RgbaImage>, opaque: bool) -> bool {
        let (w, h) = image.dimensions();
        if w == 0 || h == 0 || w > WIDEST {
            return false;
        }
        let step = if h > WHOLE { TILE } else { h };
        let mut tiles = Vec::new();
        for top in (0..h).step_by(step as usize) {
            let rows = top..(top + step).min(h);
            // 几段共用同一份像素，不拷贝
            let Some(cg) = cgimage_rows(image, rows.clone(), opaque) else {
                return false;
            };
            tiles.push((rows, cg));
        }
        quietly(|| {
            // SAFETY: 换掉全部子图层；旧的只有我们自己拿着。
            unsafe { self.image.setSublayers(None) };
            self.image
                .setBounds(geometry::rect(0.0, 0.0, f64::from(w), f64::from(h)));
            for (rows, cg) in &tiles {
                let layer = CALayer::new();
                // 图层里 y 向上：第一段在最上面
                layer.setFrame(geometry::rect(
                    0.0,
                    f64::from(h - rows.end),
                    f64::from(w),
                    f64::from(rows.end - rows.start),
                ));
                // 段和段之间不做边缘抗锯齿，不然缩放时接缝处是半透明的一条线；图的外沿照做，缩放时边不会一跳一跳
                let mut edges =
                    CAEdgeAntialiasingMask::LayerLeftEdge | CAEdgeAntialiasingMask::LayerRightEdge;
                if rows.start == 0 {
                    edges |= CAEdgeAntialiasingMask::LayerTopEdge;
                }
                if rows.end == h {
                    edges |= CAEdgeAntialiasingMask::LayerBottomEdge;
                }
                layer.setEdgeAntialiasingMask(edges);
                // SAFETY: 系统导出的常量。
                layer.setMinificationFilter(unsafe { kCAFilterTrilinear });
                set_contents(&layer, Some(cg));
                self.image.addSublayer(&layer);
            }
            self.size.set((f64::from(w), f64::from(h)));
            self.opaque.set(opaque);
            self.nearest.set(false);
            self.drop_fine();
        });
        true
    }

    /// 不小于原图了，用不着那张小的
    pub fn clear_fine(&self) {
        quietly(|| self.drop_fine());
    }

    fn drop_fine(&self) {
        if !self.fine.isHidden() {
            self.fine.setHidden(true);
            self.image.setHidden(false);
            set_contents(&self.fine, None);
        }
    }

    /// 停稳之后换上一张正好这么大的图（见 [`scaled`]）：图层自己缩小的画面偏糊，小字看不清。
    /// 原来的图留着不动，再缩放时（`arrange`）马上换回去，不用重新上传
    pub fn set_fine(&self, image: &Arc<RgbaImage>) {
        let Some(cg) = cgimage_rows(image, 0..image.height(), self.opaque.get()) else {
            return;
        };
        quietly(|| {
            self.fine.setFrame(self.clip.bounds());
            set_contents(&self.fine, Some(&cg));
            self.fine.setHidden(false);
            // 半透明的图叠两层会变浓，下面那层得藏掉
            self.image.setHidden(!self.opaque.get());
        });
    }

    pub fn set_opacity(&self, opacity: f64) {
        quietly(|| self.stage.setOpacity(opacity as f32));
    }

    /// 图层不会丢（显卡切换由系统自己处理）
    pub fn lost(&self) -> bool {
        false
    }

    /// 按 `shape` 排好。`outer`：窗口外框，图层在它里面
    fn arrange(&self, shape: &Shape, outer: &Rect) {
        let r = shape.rect;
        let (left, bottom) = (r.x - outer.x, outer.h - (r.y - outer.y) - r.h);
        let (w, h) = self.size.get();
        let plain = self.opaque.get() && !shape.dot;
        self.drop_fine();
        self.shadow.setHidden(!plain);
        self.edge.setHidden(!plain);
        if plain {
            let frame = geometry::rect(left, bottom, r.w, r.h);
            // SAFETY: 不要变换，传空指针。
            let path = unsafe { CGPath::with_rect(frame, std::ptr::null()) };
            self.shadow.setShadowPath(Some(&path));
            // 一个设备像素宽
            let t = 1.0 / shape.px.max(1.0);
            self.edge.setFrame(geometry::rect(
                left - t,
                bottom - t,
                r.w + 2.0 * t,
                r.h + 2.0 * t,
            ));
        }
        self.clip.setPosition(CGPoint::new(left, bottom));
        self.clip.setBounds(geometry::rect(0.0, 0.0, r.w, r.h));
        self.clip.setMasksToBounds(shape.dot);
        self.clip
            .setCornerRadius(if shape.dot { r.w.min(r.h) / 2.0 } else { 0.0 });
        // 圆点里放图的正中间一块，铺满，不变形
        let (kx, ky) = if shape.dot {
            let k = (r.w / w).max(r.h / h);
            (k, k)
        } else {
            (r.w / w, r.h / h)
        };
        self.image
            .setPosition(CGPoint::new((r.w - w * kx) / 2.0, (r.h - h * ky) / 2.0));
        self.image.setAffineTransform(CGAffineTransform {
            a: kx,
            b: 0.0,
            c: 0.0,
            d: ky,
            tx: 0.0,
            ty: 0.0,
        });
        let nearest = kx * shape.px >= PIXELATED - 1e-6;
        if self.nearest.replace(nearest) != nearest {
            // SAFETY: 系统导出的常量；子图层都是 `set_image` 建的。
            unsafe {
                let filter = if nearest {
                    kCAFilterNearest
                } else {
                    kCAFilterLinear
                };
                for layer in self.image.sublayers().iter().flat_map(|l| l.iter()) {
                    layer.setMagnificationFilter(filter);
                }
            }
        }
    }
}

impl Drop for Surface {
    /// 图层里的 CGImage 拿着整张图的像素，不摘干净的话贴图关了内存还在
    fn drop(&mut self) {
        quietly(|| {
            // SAFETY: 同 `set_image`。
            unsafe { self.image.setSublayers(None) };
            set_contents(&self.fine, None);
            self.view.removeFromSuperview();
        });
    }
}

/// 图和窗口在同一次提交里摆好。返回图片左上角离窗口左上角多远；窗口没了返回 `None`
pub fn place(
    window: &WebviewWindow,
    surface: Option<&Surface>,
    shape: &Shape,
) -> Option<(f64, f64)> {
    let ns = ns_window(window, MainThreadMarker::new()?)?;
    let outer = shape.rect.outer(shape.margin);
    quietly(|| {
        if let Some(surface) = surface {
            surface.arrange(shape, &outer);
        }
        let frame: CGRect = geometry::rect(outer.x, outer.y, outer.w, outer.h);
        ns.setFrame_display(geometry::flip(frame), true);
    });
    Some((shape.rect.x - outer.x, shape.rect.y - outer.y))
}

/// 里面换图、摆窗口都算一次提交，同一帧上屏
pub fn together<R>(f: impl FnOnce() -> R) -> R {
    quietly(f)
}

/// 刚排好的画面马上交给系统，不等这一轮事件循环结束
pub fn flush() {
    CATransaction::flush();
}

/// 缩成正好 `width`×`height`（系统的高质量插值）。大图要几十毫秒，放后台线程做
pub fn scaled(image: &Arc<RgbaImage>, width: u32, height: u32, opaque: bool) -> Option<RgbaImage> {
    let cg = cgimage_rows(image, 0..image.height(), opaque)?;
    rgba_from_cgimage(cg.0, width, height, opaque)
}

/// 下一轮事件循环再做。tao 把建窗时给的位置排在那时才应用，之后还得再摆一次
pub fn next_turn(f: impl FnOnce() + Send + 'static) {
    on_main_async(move |_| f());
}

// ───────────────────────── 帧时钟 ─────────────────────────

pub struct FrameClock(FrameLink);

impl FrameClock {
    /// 窗口所在的屏每刷新一次，在主线程上调一次 `tick(标签, 离上一帧多少秒)`；丢掉就停，可以在回调里丢。
    /// `timer`：上一个停摆了（窗口不在任何一块屏上时系统不回调），换定时器走
    pub fn start(window: &WebviewWindow, tick: fn(&str, f64), timer: bool) -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let ns = ns_window(window, mtm)?;
        let label = window.label().to_string();
        let run = move |dt| tick(&label, dt);
        Some(Self(if timer {
            FrameLink::start_timer(&ns, mtm, run)
        } else {
            FrameLink::start(&ns, mtm, run)
        }))
    }

    /// 该来的帧一直没来
    pub fn stalled(&self) -> bool {
        self.0.stalled()
    }
}

// ───────────────────────── 滚轮、捏合 ─────────────────────────

static HANDLER: OnceLock<fn(&str, Input) -> bool> = OnceLock::new();

/// 贴图上的滚轮和触控板捏合在原生层截下来（`wheel`），不经过网页：只有原生事件分得清是鼠标的一格、
/// 触控板，还是平滑滚动软件拆出来的小增量
pub fn on_input(handler: fn(&str, Input) -> bool) {
    if HANDLER.set(handler).is_ok() {
        wheel::set_pin_handler(convert);
    }
}

fn convert(
    label: &str,
    _window: &NSWindow,
    input: wheel::PinInput,
    modifiers: NSEventModifierFlags,
) -> bool {
    let Some(handler) = HANDLER.get() else {
        return false;
    };
    let dim = modifiers.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
    let input = match input {
        wheel::PinInput::Scroll { dy, .. } if dim => Input::Opacity {
            notches: dy / NOTCH,
        },
        wheel::PinInput::Scroll { dy, direct } => Input::Zoom {
            notches: dy / NOTCH,
            direct,
        },
        wheel::PinInput::Pinch { by } => Input::Pinch { by },
    };
    handler(label, input)
}
