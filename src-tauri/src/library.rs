//! 截图库：每次截图完成都存一份（文件 + 数据库），主窗口「截图库」页查看（规格 02 §3.8.5）。

use std::path::Path;
use std::sync::Arc;

use image::RgbaImage;
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::paths::thumb_rel;
use crate::state::state;
use crate::storage::screenshots::{self, NewShot};
use crate::{events, imaging};

/// 截图库里 GIF 的 kind（另外两种是 normal、longshot）
pub const KIND_GIF: &str = "gif";

/// 存一张。存之前先看图里有没有两步验证的二维码，有就不存（密钥就在那张图里）。
/// 这一眼要几十到几百毫秒，所以只在后台线程上、用户要的事情做完之后调
pub fn add(
    app: &AppHandle,
    image: &RgbaImage,
    kind: &str,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
) -> AppResult<i64> {
    if crate::totp::guard::has_secret(image) {
        crate::totp::guard::tell_kept_out(app);
        return Err(AppError::msg("图里有两步验证的二维码，没有存进截图库"));
    }
    store(app, image, kind, source_app, annotated, scale)
}

/// 先存、再在旁边看有没有两步验证的二维码，有就删掉。截图转识字用：识字窗口等着要编号，等不了那一眼
pub fn add_then_check(
    app: &AppHandle,
    image: &Arc<RgbaImage>,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
) -> AppResult<i64> {
    let id = store(app, image, "normal", source_app, annotated, scale)?;
    let (app, image) = (app.clone(), image.clone());
    std::thread::spawn(move || {
        if crate::totp::guard::has_secret(&image) {
            crate::totp::guard::tell_kept_out(&app);
            if let Err(err) = delete(&app, &[id]) {
                tracing::error!(id, "带两步验证二维码的截图没删掉：{err}");
            }
        }
    });
    Ok(id)
}

fn store(
    app: &AppHandle,
    image: &RgbaImage,
    kind: &str,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
) -> AppResult<i64> {
    let st = state(app);
    let rel = st.paths.new_rel_file("screenshots", "png")?;
    let bytes = imaging::encode_png_scaled(image, scale)?;
    let size = bytes.len() as u64;
    std::fs::write(st.paths.abs(&rel), &bytes)?;
    let thumb = thumb_rel(&rel);
    let thumb = match imaging::write_card_thumbnail(image, &st.paths.abs(&thumb)) {
        Ok(()) => Some(thumb),
        Err(err) => {
            tracing::warn!("生成截图缩略图失败：{err}");
            None
        }
    };
    let shot = NewShot {
        file_path: rel,
        thumb_path: thumb,
        width: image.width(),
        height: image.height(),
        size_bytes: size,
        kind: kind.to_string(),
        source_app,
        has_annotations: annotated,
    };
    let id = st.db.with(|c| screenshots::insert(c, &shot))?;
    let _ = app.emit(events::LIBRARY_CHANGED, ());
    Ok(id)
}

/// 录好的 GIF 也进截图库：在数据目录里留一份（保存目录里那份用户可能挪走、删掉），缩略图用第一帧。
pub fn add_gif(app: &AppHandle, path: &Path) -> AppResult<i64> {
    let st = state(app);
    let first = gif_first_frame(path)?;
    let rel = st.paths.new_rel_file("screenshots", "gif")?;
    let size = std::fs::copy(path, st.paths.abs(&rel))?;
    let thumb = thumb_rel(&rel);
    let thumb = match imaging::write_card_thumbnail(&first, &st.paths.abs(&thumb)) {
        Ok(()) => Some(thumb),
        Err(err) => {
            tracing::warn!("生成 GIF 缩略图失败：{err}");
            None
        }
    };
    let shot = NewShot {
        file_path: rel,
        thumb_path: thumb,
        width: first.width(),
        height: first.height(),
        size_bytes: size,
        kind: KIND_GIF.to_string(),
        source_app: None,
        has_annotations: false,
    };
    let id = st.db.with(|c| screenshots::insert(c, &shot))?;
    let _ = app.emit(events::LIBRARY_CHANGED, ());
    Ok(id)
}

/// GIF 的第一帧（我们自己录的 GIF 第一帧总是整幅画面）。
fn gif_first_frame(path: &Path) -> AppResult<RgbaImage> {
    let bad = |e: &dyn std::fmt::Display| AppError::msg(format!("GIF 读不出来：{e}"));
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options
        .read_info(std::io::BufReader::new(std::fs::File::open(path)?))
        .map_err(|e| bad(&e))?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    let frame = decoder
        .read_next_frame()
        .map_err(|e| bad(&e))?
        .ok_or_else(|| bad(&"没有画面"))?;
    // 第一帧不是整幅的（别处来的 GIF）：贴到一张透明底上
    let mut canvas = RgbaImage::new(w, h);
    if let Some(part) = RgbaImage::from_raw(
        u32::from(frame.width),
        u32::from(frame.height),
        frame.buffer.to_vec(),
    ) {
        image::imageops::replace(
            &mut canvas,
            &part,
            i64::from(frame.left),
            i64::from(frame.top),
        );
    }
    Ok(canvas)
}

/// 手动删除和后台清理都走这里。事务提交后才删文件，整个批次只通知一次。
pub fn delete(app: &AppHandle, ids: &[i64]) -> AppResult<usize> {
    let st = state(app);
    let (removed, files) = st.db.with(|c| screenshots::delete(c, ids))?;
    for file in files {
        if let Err(err) = std::fs::remove_file(st.paths.abs(&file)) {
            if err.kind() != std::io::ErrorKind::NotFound {
                // 记录已经删掉。占用中的文件留给下次启动的孤儿清理。
                tracing::warn!("清理截图文件失败：{err}");
            }
        }
    }
    if removed > 0 {
        let _ = app.emit(events::LIBRARY_CHANGED, ());
    }
    Ok(removed)
}

pub fn load_image(app: &AppHandle, id: i64) -> AppResult<RgbaImage> {
    load_scaled(app, id).map(|(image, _)| image)
}

/// 同 `load_image`，带上截图时屏幕的缩放（存在 PNG 里；老截图没有，按 1 算）
pub fn load_scaled(app: &AppHandle, id: i64) -> AppResult<(RgbaImage, f64)> {
    let st = state(app);
    let shot = st.db.with(|c| screenshots::get(c, id))?;
    let path = st.paths.abs(&shot.file_path);
    // GIF 当图片用（贴图、识字）时取第一帧
    if shot.kind == KIND_GIF {
        return Ok((gif_first_frame(&path)?, 1.0));
    }
    let bytes = std::fs::read(&path)?;
    let scale = imaging::png_density(&bytes).unwrap_or(1.0);
    Ok((imaging::decode(&bytes)?, scale))
}
