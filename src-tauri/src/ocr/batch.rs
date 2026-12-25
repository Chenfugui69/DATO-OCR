//! 批量识字：一次挑好几张图片 / PDF，排队一个个识别（PDF 一页一页来），每个结果照常存进识字记录，
//! 全部识别完可以导出成一份 .txt / .md。
//!
//! - **一次只跑一个**：识字引擎是单进程、识别时整段持锁，并发只会排队，还会把单张识别的超时挤爆；
//!   所以整个批量任务就一条后台线程顺序跑，同一时间也只允许一个批量任务。
//! - **内存**：PDF 只在开始时数一下页数，识别时一页渲染、识别、存盘之后马上释放，不把整本留在内存里；
//!   结果文字（导出用）留在内存里，几百页也就几 MB。
//! - 路径不经前端传：文件对话框在后端弹，拖进主窗口的文件由窗口事件在后端记下（见 `on_main_drag`）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::state::state;
use crate::storage::ocr as repo;
use crate::totp::guard;
use crate::{events, i18n, imaging, platform, wm};

/// 一次最多排多少个文件
pub const MAX_FILES: usize = 500;
/// 一个 PDF 最多识别多少页（再多的只识别前面这些页，并提示）
pub const MAX_PDF_PAGES: usize = 200;
/// PDF 页面渲染的分辨率：200 DPI 小五号字也够清楚，再高只是更慢更占内存
const PDF_DPI: f64 = 200.0;
/// 渲染出来的页面长边上限（像素）：再大识字引擎也要先缩小
const PDF_MAX_SIDE: u32 = 4096;
/// 单个图片文件的大小上限：再大多半不是正常的截图 / 照片，解码会占掉好几 GB 内存
const MAX_IMAGE_BYTES: u64 = 200 * 1024 * 1024;
/// 错误列表最多留多少条（整批都失败时也不会把进度事件撑得很大）
const MAX_ERRORS: usize = 100;
/// 识字记录页的列表最多隔多久刷新一次（每识别一页都刷新太频繁）
const HISTORY_REFRESH: Duration = Duration::from_millis(1500);

/// 能识别的图片扩展名（和 `image` 依赖开的解码格式一致）
pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "bmp"];
pub const PDF_EXT: &str = "pdf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Image,
    Pdf,
}

/// 按扩展名看这个文件能不能识别
pub fn source_kind(path: &Path) -> Option<SourceKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext == PDF_EXT {
        Some(SourceKind::Pdf)
    } else if IMAGE_EXTS.contains(&ext.as_str()) {
        Some(SourceKind::Image)
    } else {
        None
    }
}

/// 挑出能识别的文件（去掉重复的、文件夹、别的格式），保持原来的先后顺序
pub fn supported_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .iter()
        .filter(|p| source_kind(p).is_some() && p.is_file())
        .filter(|p| seen.insert((*p).clone()))
        .cloned()
        .collect()
}

// ───────────────────────── 进度（发给前端的） ─────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchError {
    pub file: String,
    /// PDF 的第几页 / 共排了几页（从 1 起）；图片、整个文件打不开时为空
    pub page: Option<usize>,
    pub pages: Option<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgress {
    pub id: String,
    /// preparing（数 PDF 页数）| running | done | cancelled
    pub status: String,
    /// 已经点了取消、正在等手上这一页识别完
    pub cancelling: bool,
    pub file_count: usize,
    /// 正在识别第几个文件（从 1 起；还没开始是 0）
    pub file_index: usize,
    pub current_file: Option<String>,
    /// 正在识别的是 PDF 的第几页 / 共几页（排进来的页数）
    pub current_page: Option<usize>,
    pub current_pages: Option<usize>,
    /// 总共要识别几项（一张图算一项，PDF 一页算一项）、已经处理了几项
    pub total: usize,
    pub done: usize,
    pub succeeded: usize,
    pub failed: usize,
    /// 识别出来一共多少字
    pub chars: usize,
    pub errors: Vec<BatchError>,
    /// 提示（只排了前 N 个文件、PDF 只识别了前 N 页之类）
    pub notices: Vec<String>,
    /// 有可以导出的结果
    pub exportable: bool,
}

impl BatchProgress {
    pub fn finished(&self) -> bool {
        matches!(self.status.as_str(), "done" | "cancelled")
    }
}

// ───────────────────────── 排队计划（纯数据） ─────────────────────────

/// 开始前对每个文件看了一眼的结果
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Prepared {
    Image,
    /// PDF 和它的总页数
    Pdf(usize),
    /// 打不开（PDF 加密、损坏……），排一项专门报这个错
    Failed(String),
}

/// 一项要识别的：第几个文件，PDF 的第几页（从 0 起）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Unit {
    pub file: usize,
    pub page: Option<usize>,
}

/// 把文件展开成一项项：图片一项，PDF 每页一项（最多 `max_pages` 页），打不开的文件一项（用来报错）。
/// 没有页的 PDF 也排一项报错，免得它在结果里悄悄消失
pub(crate) fn plan(files: &[Prepared], max_pages: usize) -> Vec<Unit> {
    let mut units = Vec::new();
    for (file, p) in files.iter().enumerate() {
        match p {
            Prepared::Pdf(pages) if *pages > 0 => {
                units.extend((0..(*pages).min(max_pages)).map(|page| Unit { file, page: Some(page) }));
            }
            _ => units.push(Unit { file, page: None }),
        }
    }
    units
}

/// 这一项排在本文件里第几页 / 本文件排了几页（给进度显示；图片返回 None）
pub(crate) fn page_position(files: &[Prepared], unit: Unit, max_pages: usize) -> Option<(usize, usize)> {
    match (files.get(unit.file), unit.page) {
        (Some(Prepared::Pdf(pages)), Some(page)) => Some((page + 1, (*pages).min(max_pages))),
        _ => None,
    }
}

/// PDF 页面（点）按 `dpi` 渲染成多少像素，长边不超过 `max_side`。页面大小不正常时返回 None
pub(crate) fn page_pixels(pt_w: f64, pt_h: f64, dpi: f64, max_side: u32) -> Option<(u32, u32)> {
    if !(pt_w.is_finite() && pt_h.is_finite()) || pt_w < 1.0 || pt_h < 1.0 {
        return None;
    }
    let max = f64::from(max_side.max(1));
    let mut scale = dpi / 72.0;
    let long = pt_w.max(pt_h) * scale;
    if long > max {
        scale *= max / long;
    }
    let side = |pt: f64| (pt * scale).round().clamp(1.0, max) as u32;
    Some((side(pt_w), side(pt_h)))
}

// ───────────────────────── 导出（纯函数） ─────────────────────────

/// 导出的一段：哪个文件、第几页 / 共几页（从 1 起），识别出的文字或出错原因
pub(crate) struct ExportItem<'a> {
    pub file: &'a str,
    pub page: Option<(usize, usize)>,
    pub text: Result<&'a str, &'a str>,
}

/// 标题和占位用的文案（由调用方按界面语言给，测试里给固定的）
pub(crate) struct ExportLabels<'a> {
    pub page: &'a dyn Fn(usize, usize) -> String,
    pub empty: &'a str,
    pub failed: &'a dyn Fn(&str) -> String,
}

/// 拼成一整份文本：每个文件 / 每页一段，带文件名和页码作标题。`markdown` 为 true 时标题用 `##`
pub(crate) fn export_text(items: &[ExportItem<'_>], markdown: bool, labels: &ExportLabels<'_>) -> String {
    let mut out = String::new();
    for item in items {
        let mut title = item.file.to_string();
        if let Some((page, pages)) = item.page {
            title.push_str(" · ");
            title.push_str(&(labels.page)(page, pages));
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        if markdown {
            out.push_str("## ");
            out.push_str(&escape_md(&title));
        } else {
            out.push_str("==== ");
            out.push_str(&title);
            out.push_str(" ====");
        }
        out.push_str("\n\n");
        match item.text {
            Ok(text) if !text.trim().is_empty() => out.push_str(text.trim_end()),
            Ok(_) => out.push_str(&placeholder(labels.empty, markdown)),
            Err(err) => out.push_str(&placeholder(&(labels.failed)(err), markdown)),
        }
    }
    out.push('\n');
    out
}

/// 没有文字 / 识别失败的说明：Markdown 里用斜体，和正文区分开
fn placeholder(text: &str, markdown: bool) -> String {
    if markdown {
        format!("*{}*", escape_md(text))
    } else {
        text.to_string()
    }
}

/// 标题里的文件名可能带 `*`、`_`、`#` 之类，在 Markdown 里会被当成格式
fn escape_md(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '<' | '>' | '|') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

// ───────────────────────── 任务 ─────────────────────────

/// 一项的结果（导出用）
struct Entry {
    unit: Unit,
    text: Result<String, String>,
}

struct Inner {
    progress: BatchProgress,
    names: Vec<String>,
    prepared: Vec<Prepared>,
    entries: Vec<Entry>,
}

struct Batch {
    cancel: AtomicBool,
    inner: Mutex<Inner>,
}

/// 现在（或上一次）的批量任务。完成后还留着，给导出用，直到用户关掉或开始下一批
static CURRENT: Mutex<Option<Arc<Batch>>> = Mutex::new(None);
/// 刚拖进主窗口的文件：等识字记录页确认后再开始（页面不在识字记录页就没人取，过一会儿作废）
static DROPPED: Mutex<Option<(Instant, Vec<PathBuf>)>> = Mutex::new(None);
const DROP_TTL: Duration = Duration::from_secs(30);

fn display_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn emit(app: &AppHandle, progress: &BatchProgress) {
    let _ = app.emit_to(wm::MAIN, events::OCR_BATCH, progress);
}

/// 有一批正在识别（没完成、没取消完）。界面出问题要自动重启时先等它，见 `webview_env`
pub fn is_running() -> bool {
    let batch = CURRENT.lock().clone();
    batch.is_some_and(|b| !b.inner.lock().progress.finished())
}

/// 现在的批量任务进度（识字记录页打开时拉一次，接上正在跑的任务）
pub fn status() -> Option<BatchProgress> {
    let batch = CURRENT.lock().clone()?;
    let progress = batch.inner.lock().progress.clone();
    Some(progress)
}

/// 开始一批。已经有一批在跑时报错；返回刚开始时的进度
pub fn start(app: &AppHandle, paths: Vec<PathBuf>) -> AppResult<BatchProgress> {
    let mut files = supported_files(&paths);
    if files.is_empty() {
        return Err(AppError::msg("没有可以识别的文件（支持 PNG、JPG、BMP 图片和 PDF）"));
    }
    let mut notices = Vec::new();
    if files.len() > MAX_FILES {
        notices.push(i18n::text(format!(
            "一次最多识别 {MAX_FILES} 个文件，只排了前 {MAX_FILES} 个"
        )));
        files.truncate(MAX_FILES);
    }
    let mut current = CURRENT.lock();
    if current
        .as_ref()
        .is_some_and(|b| !b.inner.lock().progress.finished())
    {
        return Err(AppError::msg("已经有一批文件在识别，等它完成或先取消"));
    }
    let names: Vec<String> = files.iter().map(|p| display_name(p)).collect();
    let progress = BatchProgress {
        id: uuid::Uuid::new_v4().simple().to_string(),
        status: "preparing".into(),
        file_count: files.len(),
        notices,
        ..BatchProgress::default()
    };
    let batch = Arc::new(Batch {
        cancel: AtomicBool::new(false),
        inner: Mutex::new(Inner {
            progress: progress.clone(),
            names,
            prepared: Vec::new(),
            entries: Vec::new(),
        }),
    });
    *current = Some(batch.clone());
    drop(current);
    tracing::info!(files = files.len(), "批量识字开始");
    let app = app.clone();
    std::thread::Builder::new()
        .name("ocr-batch".into())
        .spawn(move || run(&app, &batch, &files))
        .map_err(|e| AppError::msg(format!("后台任务失败：{e}")))?;
    Ok(progress)
}

/// 用刚拖进主窗口的那些文件开始一批（拖放松手后识字记录页调）
pub fn start_dropped(app: &AppHandle) -> AppResult<BatchProgress> {
    let dropped = DROPPED.lock().take();
    match dropped {
        Some((at, paths)) if at.elapsed() < DROP_TTL => start(app, paths),
        _ => Err(AppError::msg("没有可以识别的文件（支持 PNG、JPG、BMP 图片和 PDF）")),
    }
}

/// 取消：手上这一页识别完就停（引擎正在识别的那张图停不下来）
pub fn cancel(app: &AppHandle) {
    let Some(batch) = CURRENT.lock().clone() else { return };
    batch.cancel.store(true, Ordering::SeqCst);
    let progress = {
        let mut inner = batch.inner.lock();
        if inner.progress.finished() {
            return;
        }
        inner.progress.cancelling = true;
        inner.progress.clone()
    };
    emit(app, &progress);
}

/// 关掉已经结束的那一批（结果不再留着导出）。还在跑的不关
pub fn dismiss() {
    let mut current = CURRENT.lock();
    if current
        .as_ref()
        .is_some_and(|b| b.inner.lock().progress.finished())
    {
        *current = None;
    }
}

/// 后台线程：先数 PDF 页数排好队，再一项项识别
fn run(app: &AppHandle, batch: &Batch, files: &[PathBuf]) {
    let cancelled = || batch.cancel.load(Ordering::SeqCst);
    // 第一步：PDF 打开数页数（顺便发现加密 / 损坏的）
    let mut prepared = Vec::with_capacity(files.len());
    let mut notices = Vec::new();
    for (i, path) in files.iter().enumerate() {
        if cancelled() {
            break;
        }
        let p = match source_kind(path) {
            Some(SourceKind::Pdf) => match platform::open_pdf(path) {
                Ok(doc) => {
                    let pages = platform::pdf_page_count(&doc);
                    if pages > MAX_PDF_PAGES {
                        notices.push(i18n::text(format!(
                            "{} 有 {pages} 页，只识别前 {MAX_PDF_PAGES} 页",
                            display_name(path)
                        )));
                    }
                    if pages == 0 {
                        Prepared::Failed(i18n::text("这个 PDF 里没有页面"))
                    } else {
                        Prepared::Pdf(pages)
                    }
                }
                Err(err) => Prepared::Failed(i18n::text(&err)),
            },
            _ => Prepared::Image,
        };
        prepared.push(p);
        let progress = {
            let mut inner = batch.inner.lock();
            inner.progress.file_index = i + 1;
            inner.progress.current_file = Some(display_name(path));
            inner.progress.clone()
        };
        emit(app, &progress);
    }
    let units = plan(&prepared, MAX_PDF_PAGES);
    let progress = {
        let mut inner = batch.inner.lock();
        inner.prepared = prepared.clone();
        inner.progress.status = "running".into();
        inner.progress.total = units.len();
        inner.progress.file_index = 0;
        inner.progress.current_file = None;
        inner.progress.notices.extend(notices);
        inner.progress.clone()
    };
    emit(app, &progress);

    // 第二步：一项项识别。手上只开着当前这个 PDF
    let mut open: Option<(usize, Result<platform::PdfDocument, String>)> = None;
    let mut last_refresh = Instant::now();
    for unit in units {
        if cancelled() {
            break;
        }
        let path = &files[unit.file];
        let name = display_name(path);
        let position = page_position(&prepared, unit, MAX_PDF_PAGES);
        let progress = {
            let mut inner = batch.inner.lock();
            inner.progress.file_index = unit.file + 1;
            inner.progress.current_file = Some(name.clone());
            inner.progress.current_page = position.map(|p| p.0);
            inner.progress.current_pages = position.map(|p| p.1);
            inner.progress.clone()
        };
        emit(app, &progress);

        let outcome = match (&prepared[unit.file], unit.page) {
            (Prepared::Failed(err), _) => Err(err.clone()),
            (Prepared::Pdf(_), Some(page)) => {
                if open.as_ref().is_none_or(|(f, _)| *f != unit.file) {
                    // 换到下一个 PDF：先关掉上一个
                    drop(open.take());
                    open = Some((unit.file, platform::open_pdf(path).map_err(|e| i18n::text(&e))));
                }
                match open.as_ref().map(|(_, d)| d) {
                    Some(Ok(doc)) => render_page(doc, page)
                        .and_then(|image| recognize_and_save(app, &image, true))
                        .map_err(|e| i18n::text(&e)),
                    Some(Err(err)) => Err(err.clone()),
                    None => Err(i18n::text("打不开这个 PDF")),
                }
            }
            _ => load_image(path)
                .and_then(|image| recognize_and_save(app, &image, false))
                .map_err(|e| i18n::text(&e)),
        };
        if let Err(err) = &outcome {
            tracing::warn!(file = %name, page = ?unit.page, "批量识字这一项失败：{err}");
        }
        let progress = {
            let mut inner = batch.inner.lock();
            let p = &mut inner.progress;
            p.done += 1;
            match &outcome {
                Ok(text) => {
                    p.succeeded += 1;
                    p.chars += text.chars().filter(|c| !c.is_whitespace()).count();
                    p.exportable = true;
                }
                Err(err) => {
                    p.failed += 1;
                    if p.errors.len() < MAX_ERRORS {
                        p.errors.push(BatchError {
                            file: name.clone(),
                            page: position.map(|p| p.0),
                            pages: position.map(|p| p.1),
                            message: err.clone(),
                        });
                    }
                }
            }
            let progress = p.clone();
            inner.entries.push(Entry { unit, text: outcome });
            progress
        };
        emit(app, &progress);
        if last_refresh.elapsed() >= HISTORY_REFRESH {
            last_refresh = Instant::now();
            let _ = app.emit(events::OCR_HISTORY_CHANGED, ());
        }
    }
    drop(open);

    let progress = {
        let mut inner = batch.inner.lock();
        let p = &mut inner.progress;
        p.status = if cancelled() && p.done < p.total.max(1) {
            "cancelled".into()
        } else {
            "done".into()
        };
        p.cancelling = false;
        p.current_file = None;
        p.current_page = None;
        p.current_pages = None;
        p.clone()
    };
    tracing::info!(
        total = progress.total,
        succeeded = progress.succeeded,
        failed = progress.failed,
        status = %progress.status,
        "批量识字结束"
    );
    emit(app, &progress);
    let _ = app.emit(events::OCR_HISTORY_CHANGED, ());
}

/// 读一张图片（按 EXIF 方向摆正：手机竖着拍的照片像素是横着的）
fn load_image(path: &Path) -> AppResult<RgbaImage> {
    let size = std::fs::metadata(path)?.len();
    if size > MAX_IMAGE_BYTES {
        return Err(AppError::msg("图片文件太大"));
    }
    let bytes = std::fs::read(path)?;
    Ok(imaging::decode_upright(&bytes)?.0)
}

fn render_page(doc: &platform::PdfDocument, page: usize) -> AppResult<RgbaImage> {
    let (w, h) = platform::pdf_page_size(doc, page)?;
    let (pw, ph) =
        page_pixels(w, h, PDF_DPI, PDF_MAX_SIDE).ok_or_else(|| AppError::msg("这一页是空的"))?;
    platform::render_pdf_page(doc, page, pw, ph)
}

/// 识别一张图、把图和结果存进识字记录，返回识别出的文字。没认出字的不存记录（PDF 的空白页）
fn recognize_and_save(app: &AppHandle, image: &RgbaImage, pdf_page: bool) -> AppResult<String> {
    let result = super::recognize(app, image, None, false)?;
    // 诊断开关：自动化测试时不写识字历史（和识字窗口一样）
    let testing = std::env::var("CHENOCR_TEST_NO_HISTORY").is_ok_and(|v| v == "1");
    if testing || result.plain_text.trim().is_empty() {
        return Ok(result.plain_text);
    }
    // 图会跟着记录一直留着：里面有两步验证的二维码就先抹掉
    let mut clean = std::borrow::Cow::Borrowed(image);
    if guard::has_secret(image) {
        guard::redact(clean.to_mut());
    }
    let image = clean.as_ref();
    let st = state(app);
    // PDF 页面存 JPEG：渲染出来的页面很大，PNG 一页要好几百 KB 到几 MB，几百页太占地方
    let (rel, bytes) = if pdf_page {
        (st.paths.new_rel_file("ocr", "jpg")?, imaging::encode_jpeg(image, 90)?)
    } else {
        (st.paths.new_rel_file("ocr", "png")?, imaging::encode_png(image)?)
    };
    std::fs::write(st.paths.abs(&rel), bytes)?;
    let record = repo::NewOcrRecord {
        screenshot_id: None,
        image_path: Some(rel.clone()),
        width: image.width(),
        height: image.height(),
        engine: result.engine.clone(),
        raw_blocks: serde_json::to_string(&result.blocks).unwrap_or_else(|_| "[]".into()),
        plain_text: result.plain_text.clone(),
        lang: None,
        elapsed_ms: result.elapsed_ms,
    };
    if let Err(err) = st.db.with(|c| repo::insert(c, &record)) {
        // 记录没存上，图也别留着占地方；文字还在，导出照样有
        let _ = std::fs::remove_file(st.paths.abs(&rel));
        tracing::warn!("保存识字记录失败：{err}");
    }
    Ok(result.plain_text)
}

/// 导出要用的全部内容：(文件名, 第几页 / 共几页, 文字或出错原因)，按识别的先后
pub fn export_content(markdown: bool) -> AppResult<String> {
    let batch = CURRENT
        .lock()
        .clone()
        .ok_or_else(|| AppError::msg("没有可以导出的识别结果"))?;
    let inner = batch.inner.lock();
    if !inner.entries.iter().any(|e| e.text.is_ok()) {
        return Err(AppError::msg("没有可以导出的识别结果"));
    }
    let items: Vec<ExportItem<'_>> = inner
        .entries
        .iter()
        .map(|e| ExportItem {
            file: inner.names.get(e.unit.file).map_or("", String::as_str),
            page: page_position(&inner.prepared, e.unit, MAX_PDF_PAGES),
            text: e.text.as_deref().map_err(String::as_str),
        })
        .collect();
    let page = |page: usize, pages: usize| i18n::text(format!("第 {page} / {pages} 页"));
    let failed = |err: &str| i18n::text(format!("（识别失败：{err}）"));
    let empty = i18n::text("（没有识别出文字）");
    Ok(export_text(
        &items,
        markdown,
        &ExportLabels { page: &page, empty: &empty, failed: &failed },
    ))
}

// ───────────────────────── 拖进主窗口 ─────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DragState {
    /// enter | leave | drop
    pub kind: &'static str,
    /// 其中能识别的文件有几个
    pub count: usize,
}

/// 主窗口的拖放事件（`lib.rs` 的窗口事件里转过来）。只告诉页面"有几个能识别的文件"，路径留在后端：
/// 识字记录页收到松手后调 `start_dropped` 开始；别的页面不理，过一会儿作废
pub fn on_main_drag(app: &AppHandle, event: &tauri::DragDropEvent) {
    let state = match event {
        tauri::DragDropEvent::Enter { paths, .. } => DragState {
            kind: "enter",
            count: supported_files(paths).len(),
        },
        tauri::DragDropEvent::Drop { paths, .. } => {
            let files = supported_files(paths);
            let count = files.len();
            *DROPPED.lock() = (count > 0).then(|| (Instant::now(), files));
            DragState { kind: "drop", count }
        }
        tauri::DragDropEvent::Leave => DragState { kind: "leave", count: 0 },
        _ => return,
    };
    let _ = app.emit_to(wm::MAIN, events::OCR_BATCH_DRAG, &state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_expands_pdf_pages_and_caps_them() {
        let files = [
            Prepared::Image,
            Prepared::Pdf(3),
            Prepared::Failed("坏了".into()),
            Prepared::Pdf(250),
            Prepared::Pdf(0),
        ];
        let units = plan(&files, 200);
        assert_eq!(units.len(), 1 + 3 + 1 + 200 + 1);
        assert_eq!(units[0], Unit { file: 0, page: None });
        assert_eq!(units[1], Unit { file: 1, page: Some(0) });
        assert_eq!(units[3], Unit { file: 1, page: Some(2) });
        assert_eq!(units[4], Unit { file: 2, page: None });
        assert_eq!(units[204], Unit { file: 3, page: Some(199) });
        assert_eq!(units[205], Unit { file: 4, page: None });
        assert_eq!(page_position(&files, units[2], 200), Some((2, 3)));
        assert_eq!(page_position(&files, units[204], 200), Some((200, 200)));
        assert_eq!(page_position(&files, units[0], 200), None);
    }

    #[test]
    fn page_pixels_uses_dpi_and_caps_long_side() {
        // A4（595×842 点）在 200 DPI 下约 1653×2339
        assert_eq!(page_pixels(595.0, 842.0, 200.0, 4096), Some((1653, 2339)));
        // 很大的页面（A0）长边压到 4096，宽高比不变
        let (w, h) = page_pixels(2384.0, 3370.0, 200.0, 4096).unwrap_or((0, 0));
        assert_eq!(h, 4096);
        assert!((f64::from(w) / f64::from(h) - 2384.0 / 3370.0).abs() < 0.001);
        assert_eq!(page_pixels(0.0, 842.0, 200.0, 4096), None);
        assert_eq!(page_pixels(f64::NAN, 842.0, 200.0, 4096), None);
    }

    #[test]
    fn source_kinds_by_extension() {
        assert_eq!(source_kind(Path::new("a/b.PDF")), Some(SourceKind::Pdf));
        assert_eq!(source_kind(Path::new("x.Jpeg")), Some(SourceKind::Image));
        assert_eq!(source_kind(Path::new("x.gif")), None);
        assert_eq!(source_kind(Path::new("noext")), None);
    }

    fn labels_test(markdown: bool, items: &[ExportItem<'_>]) -> String {
        let page = |p: usize, n: usize| format!("p{p}/{n}");
        let failed = |e: &str| format!("failed: {e}");
        export_text(items, markdown, &ExportLabels { page: &page, empty: "(empty)", failed: &failed })
    }

    #[test]
    fn export_txt_has_titles_and_sections() {
        let items = [
            ExportItem { file: "a.png", page: None, text: Ok("hello\n\nworld\n") },
            ExportItem { file: "b.pdf", page: Some((1, 2)), text: Ok("  ") },
            ExportItem { file: "b.pdf", page: Some((2, 2)), text: Err("bad") },
        ];
        assert_eq!(
            labels_test(false, &items),
            "==== a.png ====\n\nhello\n\nworld\n\n==== b.pdf · p1/2 ====\n\n(empty)\n\n==== b.pdf · p2/2 ====\n\nfailed: bad\n"
        );
    }

    #[test]
    fn export_md_escapes_titles() {
        let items = [ExportItem { file: "my_file*1.pdf", page: Some((3, 9)), text: Ok("text") }];
        assert_eq!(labels_test(true, &items), "## my\\_file\\*1.pdf · p3/9\n\ntext\n");
        let failed = [ExportItem { file: "x.png", page: None, text: Err("oops") }];
        assert_eq!(labels_test(true, &failed), "## x.png\n\n*failed: oops*\n");
    }
}
