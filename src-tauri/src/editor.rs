//! 图片编辑窗口：拼图、长截图完成后、或从截图库里打开一张图时用（规格 03 §7）。
//!
//! 复用截图遮罩里那套标注工具，但工具条固定在窗口底部，图片可滚动查看。

use std::sync::Arc;

use image::RgbaImage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::platform::{ClipboardPayload, MonitorInfo};
use crate::state::state;
use crate::totp::guard::{confirm_send, has_secret};
use crate::{capture, events, imaging, ocr, pin, platform, wm};

mod collage;
pub use collage::Collage;

pub const WINDOW: &str = "editor";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorDoc {
    pub id: String,
    pub image_id: String,
    pub width: u32,
    pub height: u32,
    pub screenshot_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collage: Option<Collage>,
    /// 截图点「完成」过来的拼图，在结束排版（以及可选的后续标注）后再按截图设置复制、保存、入库。
    #[serde(skip)]
    capture: Option<CollageSource>,
    /// 截图时屏幕的缩放，复制、保存时写进图里（不知道就是 1）
    #[serde(skip)]
    pub scale: f64,
}

#[derive(Clone, Debug)]
struct CollageSource {
    app: Option<String>,
    annotated: bool,
}

static CURRENT: Mutex<Option<EditorDoc>> = Mutex::new(None);

pub fn current() -> Option<EditorDoc> {
    CURRENT.lock().clone()
}

/// 网页的浏览器进程崩了、要自动重启（见 `webview_env`）：编辑窗口里的标注只在页面里，已经没了；
/// 底图要是还没入库（贴图、拖进来的图打开编辑），按"截图存进截图库"的设置先存一份，重启后还找得到。
pub fn rescue(app: &AppHandle) {
    let Some(doc) = current() else { return };
    if doc.screenshot_id.is_some() {
        return;
    }
    let st = state(app);
    if !st.settings.read().capture.save_to_library {
        return;
    }
    let image = match &doc.collage {
        Some(parts) => parts.render(&parts.original()).ok().map(Arc::new),
        None => st.images.get(&doc.image_id),
    };
    let Some(image) = image else {
        return;
    };
    match crate::library::add(app, &image, "normal", None, false, doc.scale) {
        Ok(id) => {
            attach_screenshot(&doc.id, id);
            tracing::info!(id, "界面要重启：编辑中的底图先存进了截图库");
        }
        Err(err) => tracing::warn!("界面要重启：编辑中的底图存不进截图库：{err}"),
    }
}

/// 图片入库晚于打开窗口时（长截图：先让用户看到图，再慢慢编码入库），补上库记录 id。
pub fn attach_screenshot(doc_id: &str, screenshot_id: i64) {
    if let Some(doc) = CURRENT.lock().as_mut().filter(|d| d.id == doc_id) {
        doc.screenshot_id = Some(screenshot_id);
    }
}

/// 打开编辑窗口，返回文档 id。
pub fn open(
    app: &AppHandle,
    image: RgbaImage,
    screenshot_id: Option<i64>,
    scale: f64,
) -> AppResult<String> {
    open_shared(app, Arc::new(image), screenshot_id, scale)
}

/// 同 `open`，图已经是共享的（长截图的长图还要入库、贴图的图还在贴着）：不用再整张复制一份
pub fn open_shared(
    app: &AppHandle,
    image: Arc<RgbaImage>,
    screenshot_id: Option<i64>,
    scale: f64,
) -> AppResult<String> {
    let (w, h) = image.dimensions();
    let doc = document(w, h, scale, screenshot_id);
    show(app, doc, Some(image), None)
}

pub fn open_collage(
    app: &AppHandle,
    collage: Collage,
    monitor: MonitorInfo,
    source_app: Option<String>,
    annotated: bool,
) -> AppResult<()> {
    let (w, h) = collage.size()?;
    let mut doc = document(w, h, monitor.scale_factor, None);
    doc.collage = Some(collage);
    doc.capture = Some(CollageSource {
        app: source_app,
        annotated,
    });
    show(app, doc, None, Some(monitor)).map(drop)
}

fn document(width: u32, height: u32, scale: f64, screenshot_id: Option<i64>) -> EditorDoc {
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let image_id = format!("editor-{id}");
    EditorDoc {
        id,
        image_id,
        width,
        height,
        screenshot_id,
        scale,
        collage: None,
        capture: None,
    }
}

fn show(
    app: &AppHandle,
    doc: EditorDoc,
    image: Option<Arc<RgbaImage>>,
    captured_on: Option<MonitorInfo>,
) -> AppResult<String> {
    let st = state(app);
    {
        let mut current = CURRENT.lock();
        st.images.remove_prefix("editor-");
        if let Some(image) = image {
            st.images.put(doc.image_id.clone(), image);
        }
        if let Some(collage) = &doc.collage {
            for piece in &collage.pieces {
                st.images.put(piece.image_id.clone(), piece.image.clone());
            }
        }
        *current = Some(doc.clone());
    }
    let (w, h) = (doc.width, doc.height);
    let doc_id = doc.id.clone();

    let ui_app = app.clone();
    app.run_on_main_thread(move || {
        let window = match ui_app.get_webview_window(WINDOW) {
            Some(w) => w,
            None => match crate::webview_env::check(
                wm::framed_builder(&ui_app, WINDOW)
                    .title(crate::i18n::localize("编辑图片 - DATO OCR"))
                    .resizable(true)
                    .transparent(true)
                    .shadow(true)
                    .min_inner_size(640.0, 420.0)
                    .inner_size(960.0, 720.0)
                    .build(),
            ) {
                Ok(w) => {
                    wm::apply_window_effects(&ui_app, &w);
                    w
                }
                Err(err) => {
                    tracing::error!("创建编辑窗口失败：{err}");
                    return;
                }
            },
        };
        // 拼图优先用刚才框选时那块屏，避免按 Enter 后鼠标已经挪到别处。
        if let Some(monitor) = captured_on.or_else(wm::monitor_under_cursor) {
            let s = monitor.scale_factor.max(0.5);
            let max_w = f64::from(monitor.work_area.width) / s * 0.8;
            let max_h = f64::from(monitor.work_area.height) / s * 0.88;
            let ww = (f64::from(w) / s + 64.0).clamp(640.0, max_w.max(640.0));
            // 186 = 标题栏 44 + 图上边的留白 24 + 图下边让给工具条和二级菜单的 118（EditorView.tsx 的 bottomRoom）：
            // 屏幕够高时一打开整张图都看得见
            let wh = (f64::from(h) / s + 186.0).clamp(420.0, max_h.max(420.0));
            let _ = wm::place_on_monitor(&window, &monitor, ww, wh, wm::Anchor::Center);
        }
        let _ = ui_app.emit_to(WINDOW, events::EDITOR_OPEN, &doc);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    })?;
    Ok(doc_id)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EditorAction {
    Copy,
    Save,
    Pin,
    Ocr,
    Translate,
    Ai,
    /// 在同一个编辑窗口里把拼图作为标注的底图。
    Annotate,
    /// 传到图床，链接写进剪贴板
    Upload,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorFinish {
    pub doc_id: String,
    pub action: EditorAction,
    /// 标注层 PNG 左上角（图片像素坐标）
    pub annotation_at: Option<(i32, i32)>,
    #[serde(default)]
    pub placements: Option<Vec<collage::Placement>>,
}

pub fn finish(app: &AppHandle, meta: EditorFinish, annotation_png: Vec<u8>) -> AppResult<()> {
    let doc = current()
        .filter(|d| d.id == meta.doc_id)
        .ok_or_else(|| AppError::msg("图片已关闭"))?;
    let st = state(app);
    let mut image = if let Some(parts) = &doc.collage {
        let order = meta
            .placements
            .as_deref()
            .ok_or_else(|| AppError::msg("选区为空"))?;
        parts.render(order)?
    } else {
        let base = st
            .images
            .get(&doc.image_id)
            .ok_or_else(|| AppError::msg("图片已释放"))?;
        (*base).clone()
    };
    if let Some((x, y)) = meta.annotation_at.filter(|_| !annotation_png.is_empty()) {
        imaging::composite_png(&mut image, &annotation_png, i64::from(x), i64::from(y))?;
    }
    // 尚未确认排版时不产生任何历史。合并后继续标注也沿用原先的截图完成策略，
    // 包括「复制并保存」、二维码保护、截图库开关，避免把带空隙的初稿存进图库。
    if let Some(source) = &doc.capture {
        let action = match meta.action {
            EditorAction::Copy => Some(capture::FinishAction::Copy),
            EditorAction::Save => Some(capture::FinishAction::Save),
            _ => None,
        };
        if let Some(action) = action {
            let secret = has_secret(&image);
            let rect = platform::PhysicalRect::new(0, 0, image.width(), image.height());
            return capture::perform(
                app,
                action,
                Arc::new(image),
                rect,
                doc.scale,
                source.app.clone(),
                source.annotated || meta.annotation_at.is_some(),
                Some(secret),
            );
        }
    }
    let settings = capture::settings_for(&st.settings.read().capture, &image);
    match meta.action {
        EditorAction::Annotate => {
            let next = {
                let mut current = CURRENT.lock();
                let current = current
                    .as_mut()
                    .filter(|d| d.id == meta.doc_id && d.collage.is_some())
                    .ok_or_else(|| AppError::msg("图片已关闭"))?;
                current.collage = None;
                (current.width, current.height) = image.dimensions();
                st.images.put(current.image_id.clone(), Arc::new(image));
                st.images.remove_prefix("editor-part-");
                current.clone()
            };
            app.emit_to(WINDOW, events::EDITOR_OPEN, &next)?;
        }
        EditorAction::Copy => {
            if image.height() > 8000 {
                // 超大图很多程序粘贴不了，提示一下但照样复制
                wm::toast(app, "info", "图片很长，部分程序可能无法粘贴，建议保存");
            }
            let png = imaging::alpha_png(&image, doc.scale)?;
            platform::clipboard_write(&ClipboardPayload::Image {
                image,
                png,
                scale: doc.scale,
            })?;
            wm::toast(app, "success", "已复制到剪贴板");
        }
        EditorAction::Save => {
            if let Some(path) = capture::ask_save_path(app, &settings)? {
                capture::write_image_file(&image, &path, &settings, doc.scale)?;
                wm::toast(app, "success", "已保存");
            }
        }
        EditorAction::Pin => {
            let monitor = wm::monitor_under_cursor().ok_or_else(|| AppError::msg("没有显示器"))?;
            let wa = monitor.work_area;
            let x = wa.x + (wa.width as i32 - image.width() as i32).max(0) / 2;
            let y = wa.y + (wa.height as i32 - image.height() as i32).max(0) / 2;
            pin::create(app, Arc::new(image), (x, y), monitor.scale_factor, None)?;
        }
        // 图里有两步验证的二维码，问过用户、不发了
        EditorAction::Ai | EditorAction::Upload if has_secret(&image) && !confirm_send(app) => {}
        EditorAction::Ai => {
            let attached = crate::ai::store_image(app, Arc::new(image));
            crate::ai::open_window(
                app,
                crate::ai::AiContext {
                    images: vec![attached],
                    source: "capture".into(),
                    ..Default::default()
                },
            );
        }
        EditorAction::Upload => {
            // 上传要等网络：放到自己的线程里等（这里是 spawn_blocking 的线程，别在这儿 block_on），
            // 窗口不用干等着；成功、失败都由提示条告诉用户
            let app = app.clone();
            std::thread::spawn(move || {
                if let Err(err) = crate::upload::upload_image_blocking(&app, &image) {
                    tracing::warn!("上传失败：{err}");
                    wm::toast(&app, "error", err.to_string());
                }
            });
        }
        EditorAction::Ocr | EditorAction::Translate => {
            ocr::open_job(
                app,
                image,
                doc.screenshot_id,
                meta.action == EditorAction::Translate,
            )?;
        }
    }
    Ok(())
}

pub fn close(app: &AppHandle) {
    {
        let mut current = CURRENT.lock();
        if current.take().is_some() {
            state(app).images.remove_prefix("editor-");
        }
    }
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.hide();
    }
}
