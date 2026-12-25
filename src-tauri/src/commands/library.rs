//! 截图库与识字记录命令。

use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use super::blocking;
use super::system::shell_open;
use crate::error::{AppError, AppResult};
use crate::platform::{self, ClipboardPayload};
use crate::state::state;
use crate::storage::clipboard as clip_repo;
use crate::storage::ocr::{self as ocr_repo, OcrPage, OcrQuery};
use crate::storage::screenshots::{self as repo, ShotPage, ShotQuery};
use crate::totp::guard;
use crate::{capture, imaging, library, ocr, pin, wm};

#[tauri::command]
pub async fn library_query(app: AppHandle, query: ShotQuery) -> AppResult<ShotPage> {
    state(&app).db.with(|c| repo::query(c, &query))
}

#[tauri::command]
pub async fn library_delete(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || {
        for id in ids {
            library::delete(&app, id)?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn library_set_favorite(app: AppHandle, id: i64, value: bool) -> AppResult<()> {
    state(&app).db.with(|c| repo::set_favorite(c, id, value))
}

#[tauri::command]
pub async fn library_set_note(app: AppHandle, id: i64, note: Option<String>) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_note(c, id, note.as_deref()))
}

#[tauri::command]
pub async fn library_copy(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || {
        let st = state(&app);
        let shot = st.db.with(|c| repo::get(c, id))?;
        // GIF 按文件复制（按图片的话只剩第一帧）
        if shot.kind == library::KIND_GIF {
            let file = st.paths.abs(&shot.file_path);
            platform::clipboard_write(&ClipboardPayload::Files(vec![file]))?;
            wm::toast(&app, "success", "已复制到剪贴板");
            return Ok(());
        }
        let (image, scale) = library::load_scaled(&app, id)?;
        let png = crate::imaging::alpha_png(&image, scale)?;
        platform::clipboard_write(&ClipboardPayload::Image { image, png, scale })?;
        wm::toast(&app, "success", "已复制到剪贴板");
        Ok(())
    })
    .await
}

/// 截图库里选中的几张：一张和"复制"一样（GIF 按文件，别的按图片），好几张合成文件列表
fn shots_payload(app: &AppHandle, ids: &[i64]) -> AppResult<ClipboardPayload> {
    let st = state(app);
    let shots = st
        .db
        .with(|c| ids.iter().map(|id| repo::get(c, *id)).collect::<AppResult<Vec<_>>>())?;
    match shots.as_slice() {
        [] => Err(AppError::msg("没有选中的记录")),
        [one] if one.kind != library::KIND_GIF => {
            let (image, scale) = library::load_scaled(app, one.id)?;
            let png = crate::imaging::alpha_png(&image, scale)?;
            Ok(ClipboardPayload::Image { image, png, scale })
        }
        _ => Ok(ClipboardPayload::Files(
            shots.iter().map(|s| st.paths.abs(&s.file_path)).collect(),
        )),
    }
}

/// 识字记录里选中的几条：全文按顺序拼起来，中间空一行
fn ocr_payload(app: &AppHandle, ids: &[i64]) -> AppResult<ClipboardPayload> {
    if ids.is_empty() {
        return Err(AppError::msg("没有选中的记录"));
    }
    let texts = state(app)
        .db
        .with(|c| ids.iter().map(|id| ocr_repo::get(c, *id).map(|r| r.plain_text)).collect::<AppResult<Vec<_>>>())?;
    Ok(ClipboardPayload::Text {
        text: texts.join("\n\n"),
        html: None,
        rtf: None,
    })
}

/// 截图库多选复制
#[tauri::command]
pub async fn library_copy_many(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || platform::clipboard_write(&shots_payload(&app, &ids)?)).await
}

/// 截图库里的拖出窗口松手：粘贴到松手的位置
#[tauri::command]
pub async fn library_drop_paste(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || crate::clipboard::panel::paste_at_cursor(&app, &shots_payload(&app, &ids)?, None)).await
}

/// 识字记录多选复制
#[tauri::command]
pub async fn ocr_copy_many(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || platform::clipboard_write(&ocr_payload(&app, &ids)?)).await
}

/// 识字记录拖出窗口松手：粘贴到松手的位置
#[tauri::command]
pub async fn ocr_drop_paste(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || crate::clipboard::panel::paste_at_cursor(&app, &ocr_payload(&app, &ids)?, None)).await
}

#[tauri::command]
pub async fn library_pin(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || {
        let image = library::load_image(&app, id)?;
        let monitor = wm::monitor_under_cursor().ok_or_else(|| AppError::msg("没有显示器"))?;
        let wa = monitor.work_area;
        let x = wa.x + (wa.width as i32 - image.width() as i32).max(0) / 2;
        let y = wa.y + (wa.height as i32 - image.height() as i32).max(0) / 2;
        pin::create(
            &app,
            std::sync::Arc::new(image),
            (x, y),
            monitor.scale_factor,
            None,
        )?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn library_save_as(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || {
        let (image, scale) = library::load_scaled(&app, id)?;
        let settings = capture::settings_for(&state(&app).settings.read().capture, &image);
        if let Some(path) = capture::ask_save_path(&app, &settings)? {
            capture::write_image_file(&image, &path, &settings, scale)?;
            wm::toast(&app, "success", "已保存");
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn library_reveal(app: AppHandle, id: i64) -> AppResult<()> {
    let st = state(&app);
    let shot = st.db.with(|c| repo::get(c, id))?;
    let path = st.paths.abs(&shot.file_path);
    shell_open(app, move |app| app.opener().reveal_item_in_dir(path)).await
}

#[tauri::command]
pub async fn library_ocr(app: AppHandle, id: i64, translate: bool) -> AppResult<()> {
    blocking(move || {
        let image = library::load_image(&app, id)?;
        ocr::open_job(&app, image, Some(id), translate)
    })
    .await
}

// ───────────────────────── 识字 ─────────────────────────

#[tauri::command]
pub async fn ocr_current_job(app: AppHandle) -> AppResult<Option<ocr::OcrJob>> {
    Ok(ocr::current_job(&app))
}

#[tauri::command]
pub async fn ocr_rerun(
    app: AppHandle,
    job_id: String,
    engine: Option<String>,
    upscale: bool,
) -> AppResult<()> {
    blocking(move || ocr::rerun(&app, &job_id, engine, upscale)).await
}

/// 识别出来的表格导出成 Excel：先问存在哪，返回存好的路径（取消了返回 None）
#[tauri::command]
pub async fn ocr_export_xlsx(
    app: AppHandle,
    rows: Vec<Vec<ocr::xlsx::TableCell>>,
) -> AppResult<Option<String>> {
    blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let settings = crate::state::state(&app).settings.read().capture.clone();
        let dir = crate::capture::save_directory(&settings);
        let tr = crate::i18n::localize;
        let picked = app
            .dialog()
            .file()
            .set_title(tr("导出表格"))
            .set_directory(&dir)
            .set_file_name(tr("表格.xlsx"))
            .add_filter(tr("Excel 表格"), &["xlsx"])
            .blocking_save_file();
        let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("xlsx")) {
            path
        } else {
            path.with_extension("xlsx")
        };
        ocr::xlsx::write(&rows, &path)?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

/// 用 AI 把识字的图识别成表格 / 公式、或者再认一遍字（kind：table | formula | text）
#[tauri::command]
pub async fn ocr_structure(
    app: AppHandle,
    job_id: String,
    kind: String,
    engine: Option<String>,
) -> AppResult<String> {
    ocr::structure(&app, &job_id, &kind, engine.as_deref().unwrap_or("local")).await
}

#[tauri::command]
pub async fn ocr_save_text(app: AppHandle, record_id: i64, text: String) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| ocr_repo::update_text(c, record_id, &text))
}

#[tauri::command]
pub async fn ocr_status(app: AppHandle) -> AppResult<ocr::EngineStatus> {
    blocking(move || Ok(ocr::status(&app))).await
}

/// 下载安装 PaddleOCR 引擎（进度走 `ocr-engine-download` 事件）。
#[tauri::command]
pub async fn ocr_paddle_install(app: AppHandle) -> AppResult<()> {
    ocr::paddle::install(&app).await
}

/// 删掉 PaddleOCR 引擎；正在用它的话改回 RapidOCR。
#[tauri::command]
pub async fn ocr_paddle_remove(app: AppHandle) -> AppResult<()> {
    tokio::task::spawn_blocking({
        let app = app.clone();
        move || ocr::paddle::remove(&app)
    })
    .await
    .map_err(|e| crate::error::AppError::msg(e.to_string()))??;
    if state(&app).settings.read().ocr.engine == "paddle" {
        crate::commands::system::update_settings_with(&app, |s| s.ocr.engine = "rapid".into())?;
    }
    Ok(())
}

/// 下载安装本地公式识别模型（进度走 `ocr-latex-download` 事件）
#[tauri::command]
pub async fn ocr_latex_install(app: AppHandle) -> AppResult<()> {
    ocr::latex::install(&app).await
}

/// 删掉本地公式识别模型
#[tauri::command]
pub async fn ocr_latex_remove(app: AppHandle) -> AppResult<()> {
    tokio::task::spawn_blocking(move || ocr::latex::remove(&app))
        .await
        .map_err(|e| crate::error::AppError::msg(e.to_string()))?
}

#[tauri::command]
pub async fn ocr_history(app: AppHandle, query: OcrQuery) -> AppResult<OcrPage> {
    state(&app).db.with(|c| ocr_repo::query(c, &query))
}

#[tauri::command]
pub async fn ocr_open_record(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || ocr::open_record(&app, id)).await
}

#[tauri::command]
pub async fn ocr_delete_record(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || ocr::delete_record(&app, id)).await
}

/// 剪贴板里的图片 → 识字。
#[tauri::command]
pub async fn ocr_from_clip(app: AppHandle, id: i64, translate: bool) -> AppResult<()> {
    blocking(move || {
        let st = state(&app);
        let item = st.db.with(|c| clip_repo::get_item(c, id))?;
        let rel = item
            .file_path
            .ok_or_else(|| AppError::msg("这条记录不是图片"))?;
        let image = imaging::load(&st.paths.abs(&rel))?;
        ocr::open_job(&app, image, None, translate)
    })
    .await
}

/// 截图库里的一张传到图床，链接写进剪贴板。传的是库里存的原文件（GIF 还是动的），返回链接
#[tauri::command]
pub async fn library_upload(app: AppHandle, id: i64) -> AppResult<String> {
    let (data, name, mime) = {
        let app = app.clone();
        blocking(move || {
            let st = state(&app);
            let shot = st.db.with(|c| repo::get(c, id))?;
            let path = st.paths.abs(&shot.file_path);
            let size = std::fs::metadata(&path)?.len();
            if size > crate::upload::MAX_FILE as u64 {
                return Err(AppError::msg(format!(
                    "文件太大，超过 {} MB",
                    crate::upload::MAX_FILE / 1024 / 1024
                )));
            }
            // 新截的带两步验证二维码的图不进截图库，这里防的是以前就存下的：发出去之前一样要问
            let secret = imaging::load(&path).is_ok_and(|image| guard::has_secret(&image));
            if secret && !guard::confirm_send(&app) {
                return Err(AppError::msg("已取消"));
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "image.png".into());
            Ok((std::fs::read(&path)?, name, crate::upload::mime_of(&path)))
        })
        .await?
    };
    crate::upload::upload_and_copy(&app, data, &name, mime).await
}

// ───────────────────────── 批量识字 ─────────────────────────

/// 批量识字：弹原生文件对话框多选图片 / PDF，选好就开始（后台排队一个个识别，进度走 `ocr-batch` 事件）。
/// 取消了对话框返回 None。路径不经前端传
#[tauri::command]
pub async fn ocr_batch_pick(app: AppHandle) -> AppResult<Option<ocr::batch::BatchProgress>> {
    blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let tr = crate::i18n::localize;
        let mut exts: Vec<&str> = ocr::batch::IMAGE_EXTS.to_vec();
        exts.push(ocr::batch::PDF_EXT);
        let picked = app
            .dialog()
            .file()
            .set_title(tr("批量识字"))
            .add_filter(tr("图片和 PDF"), &exts)
            .blocking_pick_files();
        let Some(files) = picked else {
            return Ok(None);
        };
        let paths: Vec<_> = files.into_iter().filter_map(|p| p.into_path().ok()).collect();
        ocr::batch::start(&app, paths).map(Some)
    })
    .await
}

/// 用刚拖进主窗口的文件开始批量识字（文件路径是窗口事件在后端记下的）
#[tauri::command]
pub async fn ocr_batch_start_dropped(app: AppHandle) -> AppResult<ocr::batch::BatchProgress> {
    blocking(move || ocr::batch::start_dropped(&app)).await
}

/// 现在（或刚结束）的批量识字进度；没有返回 None
#[tauri::command]
pub async fn ocr_batch_status() -> AppResult<Option<ocr::batch::BatchProgress>> {
    Ok(ocr::batch::status())
}

/// 取消批量识字：手上这一页识别完就停
#[tauri::command]
pub async fn ocr_batch_cancel(app: AppHandle) -> AppResult<()> {
    ocr::batch::cancel(&app);
    Ok(())
}

/// 关掉已经结束的那一批（不再留着结果导出）
#[tauri::command]
pub async fn ocr_batch_dismiss() -> AppResult<()> {
    ocr::batch::dismiss();
    Ok(())
}

/// 把这一批的结果导出成一份 .txt / .md（`format`：txt | md）：先问存在哪，返回存好的路径（取消了返回 None）
#[tauri::command]
pub async fn ocr_batch_export(app: AppHandle, format: String) -> AppResult<Option<String>> {
    blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let markdown = format == "md";
        let ext = if markdown { "md" } else { "txt" };
        // 先拼好再弹对话框：没有可导出的就不用让用户白选一次位置
        let content = ocr::batch::export_content(markdown)?;
        let settings = state(&app).settings.read().capture.clone();
        let dir = crate::capture::save_directory(&settings);
        let tr = crate::i18n::localize;
        let picked = app
            .dialog()
            .file()
            .set_title(tr("导出识别结果"))
            .set_directory(&dir)
            .set_file_name(format!("{}.{ext}", tr("批量识字")))
            .add_filter(if markdown { tr("Markdown 文档") } else { tr("文本文件") }, &[ext])
            .blocking_save_file();
        let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            path
        } else {
            path.with_extension(ext)
        };
        std::fs::write(&path, content)?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}
