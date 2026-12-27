//! 截图 / 长截图 / 贴图 / 编辑器命令。

use std::sync::atomic::{AtomicU64, Ordering};

use tauri::ipc::Request;
use tauri::AppHandle;

use super::{blocking, raw_request};
use crate::capture::{self, CaptureIntent, FinishMeta, SessionInfo};
use crate::editor::{self, EditorDoc, EditorFinish};
use crate::error::{AppError, AppResult};
use crate::pin::{self, PinInfo};
use crate::pin_live;
use crate::pin_zoom::Corner;
use crate::platform::pins::Input;
use crate::platform::{self, ClipboardPayload, MonitorId, PhysicalRect, WindowHandle};
use crate::state::state;
use crate::totp::CodeView;
use crate::{library, longshot, ocr, wm};

#[tauri::command]
pub async fn capture_start(app: AppHandle, intent: CaptureIntent) -> AppResult<()> {
    // 从主窗口按钮触发：主窗口别拍进去，截图结束时 `capture::end_session` 再放回来
    capture::stash_main(&app);
    capture::trigger(&app, intent);
    Ok(())
}

/// 遮罩页面加载完成时调一次：如果热键早于页面加载到达，补上会话。
#[tauri::command]
pub async fn capture_session_info(
    app: AppHandle,
    monitor_id: u64,
) -> AppResult<Option<SessionInfo>> {
    capture::session_info(&app, MonitorId(monitor_id))
}

#[tauri::command]
pub async fn capture_overlay_ready(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
) -> AppResult<()> {
    capture::overlay_ready(&app, session_id, MonitorId(monitor_id))
}

#[tauri::command]
pub async fn capture_window_children(handle: u64) -> AppResult<Vec<PhysicalRect>> {
    platform::enumerate_children(WindowHandle(handle))
}

#[tauri::command]
pub async fn capture_finish(app: AppHandle, request: Request<'_>) -> AppResult<()> {
    let (meta, body): (FinishMeta, Vec<u8>) = raw_request(&request)?;
    blocking(move || capture::finish(&app, meta, body)).await
}

/// 截图界面里把选区识别成表格 / 公式（AI 看图），返回模型的回答（表格是 HTML，公式是 LaTeX + MathML）。
/// `masks`：打过码的地方，先抹掉再认、再交给 AI（下面几个命令一样）
#[tauri::command]
pub async fn capture_structure(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
    kind: String,
    engine: Option<String>,
    masks: Option<Vec<PhysicalRect>>,
) -> AppResult<String> {
    let image = {
        let app = app.clone();
        blocking(move || masked_image(&app, session_id, monitor_id, rect, masks)).await?
    };
    // 表格默认本地识别（快、不联网），公式下载了本地模型也先本地认；要 AI 时页面传 engine = ai
    if kind == "table" && engine.as_deref() != Some("ai") {
        return blocking(move || crate::ocr::table_local(&app, &image)).await;
    }
    if kind == "formula" {
        return crate::ocr::formula_image(&app, image, engine.as_deref().unwrap_or("local")).await;
    }
    crate::ocr::structure_image(&app, &image, &kind).await
}

/// 选区里看起来是表格（有格子线）还是公式：截图工具条的「识别」按钮换成对应的图标、亮个小点，点一下直接识别。
/// 返回 "table" / "formula"，都不像返回 None
#[tauri::command]
pub async fn capture_detect_structure(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
) -> AppResult<Option<&'static str>> {
    // 拖选区、微调时每停一下就会来一次。识字引擎只有一个、排队用，过时的请求（后面已经又来了新的，
    // 页面也会丢掉它的结果）别再去识字，免得排在用户真正点的「识别」前面
    let seq = DETECT_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    blocking(move || {
        // 不缩小：一像素的表格线缩一半就淡得认不出了。逐像素比一遍，几百万像素也就几十毫秒
        let image = selection_image(&app, session_id, monitor_id, rect)?;
        detect_structure(&app, &image, &|| DETECT_SEQ.load(Ordering::SeqCst) == seq)
    })
    .await
}

/// 截图选区的结构检测发到第几次了（见 `capture_detect_structure`）
static DETECT_SEQ: AtomicU64 = AtomicU64::new(0);

/// 一张图看起来是表格（有格子线）还是公式（截图选区、贴图共用）。
/// `latest`：这次请求还是不是最新的；过时了就不去识字，直接当"都不像"返回
fn detect_structure(
    app: &AppHandle,
    image: &image::RgbaImage,
    latest: &dyn Fn() -> bool,
) -> AppResult<Option<&'static str>> {
    if crate::ocr::table::looks_like_table(image) {
        return Ok(Some("table"));
    }
    // 公式要识字才看得出来：只看不大的图（公式一般不大），大图里有分数线才看
    let pixels = image.width() * image.height();
    if pixels > 1_500_000 && crate::ocr::formula::fraction_bars(image) == 0 {
        return Ok(None);
    }
    if !latest() {
        return Ok(None);
    }
    let result = crate::ocr::recognize(app, image, None, pixels < 400_000)?;
    Ok(crate::ocr::formula::looks_like_formula(image, &result.blocks).then_some("formula"))
}

/// 截图会话里一块屏上的选区原图
fn selection_image(
    app: &AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
) -> AppResult<image::RgbaImage> {
    let session = state(app)
        .capture
        .current()
        .filter(|s| s.id == session_id)
        .ok_or_else(|| AppError::msg("截图会话已结束"))?;
    let shot = session
        .monitor(MonitorId(monitor_id))
        .ok_or_else(|| AppError::msg("显示器不存在"))?;
    crate::imaging::crop_opaque(&shot.image, rect)
}

/// 选区原图，打过码的地方已经抹掉。识出来的东西会摆回屏幕上、能复制，用 AI 认时图还会发出去：
/// 不抹掉的话，刚盖住的号码又从这儿出去了
fn masked_image(
    app: &AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
    masks: Option<Vec<PhysicalRect>>,
) -> AppResult<image::RgbaImage> {
    let mut image = selection_image(app, session_id, monitor_id, rect)?;
    capture::region_translate::blank_masks(&mut image, rect, &masks.unwrap_or_default());
    Ok(image)
}

/// 一块在选区图里的范围（像素）
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct RegionRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RegionRect {
    fn of(b: &ocr::table::Box2) -> Self {
        let (x, y, width, height) = ocr::regions::pixel_rect(b);
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// 从图里切出这一块（超出的部分不要）
    fn crop(&self, image: &image::RgbaImage) -> AppResult<image::RgbaImage> {
        let (w, h) = image.dimensions();
        if self.x >= w || self.y >= h || self.width == 0 || self.height == 0 {
            return Err(AppError::msg("识别范围不在图里"));
        }
        let (cw, ch) = (self.width.min(w - self.x), self.height.min(h - self.y));
        Ok(image::imageops::crop_imm(image, self.x, self.y, cw, ch).to_image())
    }
}

/// 原位识别出来的一张表：在选区图里的范围，每格的位置和样式（坐标是这块里的），字抹掉的底图（图片仓库里的编号）
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTable {
    pub table: ocr::table::LaidTable,
    pub background: String,
    pub rect: RegionRect,
}

/// 选区里认出来的几张表，加上选区原图的编号（摆在旁边给用户对照）
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTables {
    pub tables: Vec<CaptureTable>,
    pub source: String,
}

/// 截图界面里「识别表格」：本地认出选区里的每张表，原位盖在原来的表格上（像截图翻译那样）。
/// 图片编号以 `cap-<会话>-` 开头，截图结束时跟着冻结的画面一起清掉
#[tauri::command]
pub async fn capture_table(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
    masks: Option<Vec<PhysicalRect>>,
) -> AppResult<CaptureTables> {
    blocking(move || {
        let image = masked_image(&app, session_id, monitor_id, rect, masks)?;
        laid_tables(&app, image, &format!("cap-{session_id}-"))
    })
    .await
}

/// 认出每张表、量好每格，底图和原图放进图片仓库（编号以 `prefix` 开头，跟着截图会话 / 贴图一起清掉）
fn laid_tables(app: &AppHandle, image: image::RgbaImage, prefix: &str) -> AppResult<CaptureTables> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let placed = ocr::tables_layout(app, &image)?;
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let st = state(app);
    let tables = placed
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let id = format!("{prefix}table{n}-{i}-bg");
            st.images.put(id.clone(), std::sync::Arc::new(t.background));
            CaptureTable {
                table: t.laid,
                background: id,
                rect: RegionRect::of(&t.rect),
            }
        })
        .collect();
    let source = put_source(app, prefix, "table", n, image);
    Ok(CaptureTables { tables, source })
}

/// 识别表格 / 公式时把选区原图放进图片仓库（左边给用户对照），返回编号。
/// 每点一次识别就放一整张：同一前缀（同一次截图 / 同一张贴图）下同一种（`kind`）的原图只留最新一份，
/// 旧的删掉。按种类分开留：重新认失败时页面会留着上一次的结果（可能是另一种），它的原图还得在
fn put_source(
    app: &AppHandle,
    prefix: &str,
    kind: &'static str,
    n: u64,
    image: image::RgbaImage,
) -> String {
    /// (前缀 + 种类, 现在那份原图的编号)；最多记这么多条（截图会话、贴图收掉时原图已经跟着清了，
    /// 记录忘掉也只是少删一次）
    static LAST: parking_lot::Mutex<Vec<(String, String)>> = parking_lot::Mutex::new(Vec::new());
    const MAX_LAST: usize = 64;
    let source = format!("{prefix}{kind}{n}-src");
    let key = format!("{prefix}{kind}");
    let st = state(app);
    st.images.put(source.clone(), std::sync::Arc::new(image));
    let old = {
        let mut last = LAST.lock();
        let old = last
            .iter()
            .position(|(k, _)| *k == key)
            .map(|i| last.remove(i).1);
        last.push((key, source.clone()));
        if last.len() > MAX_LAST {
            last.remove(0);
        }
        old
    };
    if let Some(old) = old.filter(|o| *o != source) {
        st.images.remove(&old);
    }
    source
}

/// 「识别公式」要交给 AI 的一块：范围和它的底色、字色（原位显示时铺底、上字）
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormulaRegion {
    pub rect: RegionRect,
    pub background: String,
    pub color: String,
}

/// 选区里像公式的几块（表格不算），加上选区原图的编号
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormulaRegions {
    pub regions: Vec<FormulaRegion>,
    pub source: String,
}

#[tauri::command]
pub async fn capture_formula_regions(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
    masks: Option<Vec<PhysicalRect>>,
) -> AppResult<FormulaRegions> {
    blocking(move || {
        let image = masked_image(&app, session_id, monitor_id, rect, masks)?;
        formula_regions(&app, image, &format!("cap-{session_id}-"))
    })
    .await
}

fn formula_regions(
    app: &AppHandle,
    image: image::RgbaImage,
    prefix: &str,
) -> AppResult<FormulaRegions> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let found = ocr::formula_regions(app, &image)?;
    if found.is_empty() {
        return Err(AppError::msg("图里没有认出公式"));
    }
    let regions = found
        .iter()
        .map(|b| {
            let rect = RegionRect::of(b);
            let (background, color) = rect
                .crop(&image)
                .map(|c| ocr::table::region_colors(&c))
                .unwrap_or_else(|_| ocr::table::region_colors(&image));
            FormulaRegion {
                rect,
                background,
                color,
            }
        })
        .collect();
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let source = put_source(app, prefix, "formula", n, image);
    Ok(FormulaRegions { regions, source })
}

/// 选区的底色和字色（原位显示公式用），再把选区原图放进图片仓库（左边给用户对照）
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionStyle {
    pub background: String,
    pub color: String,
    pub source: String,
}

/// 「记录现场」（截图时画面被挡住这类偶发问题）：屏幕此刻真实的样子（连同遮罩）、截图开始时冻结的画面、
/// 页面报上来的遮罩状态和窗口列表，存进日志文件夹，返回文件名开头。只留在本机，最多留 3 份。
/// 比一比两张图就知道：两张里都有 = 那块东西本来就在屏幕上；只有第一张有 = 是遮罩画出来的
#[tauri::command]
pub async fn capture_record_glitch(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    page: String,
) -> AppResult<String> {
    const KEEP: usize = 3;
    blocking(move || {
        use std::fmt::Write as _;
        // 先拍下来再干别的，晚了那块东西可能就没了
        let now = platform::capture_monitor(MonitorId(monitor_id))?;
        let (frozen, others) = {
            let session = state(&app)
                .capture
                .current()
                .filter(|s| s.id == session_id)
                .ok_or_else(|| AppError::msg("截图会话已结束"))?;
            let shot = session
                .monitor(MonitorId(monitor_id))
                .ok_or_else(|| AppError::msg("显示器不存在"))?;
            (shot.image.clone(), platform::enumerate_windows().unwrap_or_default())
        };
        let dir = state(&app).paths.logs();
        std::fs::create_dir_all(&dir)?;
        let mut old: Vec<_> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("glitch-") && n.ends_with(".txt"))
            .collect();
        old.sort();
        for stem in old.iter().rev().skip(KEEP - 1).filter_map(|n| n.strip_suffix(".txt")) {
            for tail in [".txt", "-now.png", "-frozen.png"] {
                let _ = std::fs::remove_file(dir.join(format!("{stem}{tail}")));
            }
        }
        let name = chrono::Local::now().format("glitch-%Y%m%d-%H%M%S").to_string();
        let mut text = format!("{} {}\n{page}\n\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS);
        // 窗口标题可能有隐私，不记
        for w in others.iter().take(60) {
            let b = w.bounds;
            let _ = writeln!(text, "{} {} [{},{},{},{}]", w.z_order, w.app_name, b.x, b.y, b.width, b.height);
        }
        std::fs::write(dir.join(format!("{name}-now.png")), crate::imaging::encode_png(&now)?)?;
        std::fs::write(dir.join(format!("{name}-frozen.png")), crate::imaging::encode_png(&frozen)?)?;
        std::fs::write(dir.join(format!("{name}.txt")), text)?;
        tracing::warn!("用户记录了一次截图画面异常：{name}");
        Ok(name)
    })
    .await
}

#[tauri::command]
pub async fn capture_region_style(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
    masks: Option<Vec<PhysicalRect>>,
) -> AppResult<RegionStyle> {
    blocking(move || {
        let image = masked_image(&app, session_id, monitor_id, rect, masks)?;
        Ok(region_style(&app, image, &format!("cap-{session_id}-")))
    })
    .await
}

/// 一块图的底色、字色，原图放进图片仓库（编号以 `prefix` 开头）
fn region_style(app: &AppHandle, image: image::RgbaImage, prefix: &str) -> RegionStyle {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (background, color) = ocr::table::region_colors(&image);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let source = put_source(app, prefix, "region", n, image);
    RegionStyle {
        background,
        color,
        source,
    }
}

/// 截图时把鼠标下的颜色贴到屏幕上（颜色贴图）。`x`、`y` 是这块屏的局部物理坐标。
#[tauri::command]
pub async fn capture_pin_color(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    x: i32,
    y: i32,
    rgb: [u8; 3],
) -> AppResult<()> {
    let session = state(&app)
        .capture
        .current()
        .filter(|s| s.id == session_id)
        .ok_or_else(|| AppError::msg("截图会话已结束"))?;
    let shot = session
        .monitor(MonitorId(monitor_id))
        .ok_or_else(|| AppError::msg("显示器不存在"))?;
    let at = (shot.info.bounds.x + x, shot.info.bounds.y + y);
    pin::create_color(&app, rgb, at, shot.info.scale_factor)?;
    capture::end_session(&app, session_id, true);
    Ok(())
}

/// 遮罩收到了点击 / 按键，页面上却没有截图会话：没在截图（也没在长截图、录制）的话把它收起来。
/// 正常不会发生；万一遮罩被留在了屏幕上，点一下就能自己消失，不用再按一次截图热键。
#[tauri::command]
pub async fn capture_overlay_stray(app: AppHandle, window: tauri::WebviewWindow) -> AppResult<()> {
    let st = state(&app);
    if st.capture.current().is_some() || st.longshot.is_active() || crate::gif_record::is_active() {
        return Ok(());
    }
    tracing::warn!(label = window.label(), "没有截图会话的遮罩还在屏幕上，收起");
    app.run_on_main_thread(move || {
        let _ = window.set_ignore_cursor_events(false);
        platform::set_overlay_capturable(&window, false);
        platform::park_overlay(&window);
        platform::backdrop::release_all();
    })?;
    Ok(())
}

/// 截图框选界面元素：鼠标（屏幕物理坐标）下面的元素，由里到外
#[tauri::command]
pub async fn capture_elements_at(
    handle: u64,
    x: i32,
    y: i32,
) -> AppResult<Vec<platform::UiElement>> {
    blocking(move || platform::elements_at(WindowHandle(handle), x, y)).await
}

/// 鼠标附近的界面元素（同一行的其他格、其他行……），遮罩先存着
#[tauri::command]
pub async fn capture_elements_near(
    handle: u64,
    x: i32,
    y: i32,
) -> AppResult<Vec<platform::UiElement>> {
    blocking(move || platform::elements_near(WindowHandle(handle), x, y)).await
}

/// 识别选区里的二维码 / 条码。位置换成这块屏的局部坐标（和选区一样）。
/// 两步验证的二维码里就是密钥，原文不给页面，换成名字和编号（见 `totp::shield`）
#[tauri::command]
pub async fn capture_scan_codes(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
) -> AppResult<Vec<CodeView>> {
    blocking(move || {
        let session = state(&app)
            .capture
            .current()
            .filter(|s| s.id == session_id)
            .ok_or_else(|| AppError::msg("截图会话已结束"))?;
        let shot = session
            .monitor(MonitorId(monitor_id))
            .ok_or_else(|| AppError::msg("显示器不存在"))?;
        let image = crate::imaging::crop_opaque(&shot.image, rect)?;
        let mut codes = platform::scan_codes(&image)?;
        for c in &mut codes {
            c.x += f64::from(rect.x);
            c.y += f64::from(rect.y);
        }
        session.secrets.note(shot.info.id, shot.image.dimensions(), rect, &codes);
        Ok(crate::totp::shield(codes))
    })
    .await
}

/// 截图原位翻译：识别选区里的文字并整批翻译，返回每段的位置和译文。
#[tauri::command]
pub async fn capture_translate(
    app: AppHandle,
    request: capture::region_translate::RegionRequest,
    on_lines: tauri::ipc::Channel<Vec<[f64; 4]>>,
) -> AppResult<capture::region_translate::RegionTranslation> {
    capture::region_translate::translate_region(&app, request, Some(on_lines)).await
}

#[tauri::command]
pub async fn capture_cancel(app: AppHandle, session_id: u64) -> AppResult<()> {
    capture::close_from_page(&app, session_id);
    Ok(())
}

/// 读剪贴板里的文字（识别出的表格里粘贴：从 Excel 复制来的是制表符分隔的几行）。没有文字时给空
#[tauri::command]
pub async fn clipboard_read_text() -> AppResult<String> {
    Ok(platform::clipboard_read_text().unwrap_or_default())
}

/// 取色器复制颜色值、识字结果复制等：写一段纯文本到剪贴板（会进历史）。
#[tauri::command]
pub async fn clipboard_write_text(text: String) -> AppResult<()> {
    platform::clipboard_write(&ClipboardPayload::Text {
        text,
        html: None,
        rtf: None,
    })
}

/// 同时写纯文本和 HTML（表格：粘贴到 Excel / Word 时合并单元格、表头都还在）
#[tauri::command]
pub async fn clipboard_write_rich(text: String, html: String) -> AppResult<()> {
    platform::clipboard_write(&ClipboardPayload::Text {
        text,
        html: Some(html),
        rtf: None,
    })
}

// ───────────────────────── 长截图 ─────────────────────────

#[tauri::command]
pub async fn longshot_set_regions(app: AppHandle, regions: Vec<PhysicalRect>) -> AppResult<()> {
    longshot::set_regions(&app, regions);
    Ok(())
}

/// 录制准备、录制中能点的区域。每次报都是一条并发跑的命令，先后可能颠倒：带着会话号和递增的序号，
/// 旧的丢掉（见 `capture/regions.rs`）
#[tauri::command]
pub async fn gif_set_regions(session_id: u64, seq: u64, regions: Vec<PhysicalRect>) -> AppResult<()> {
    crate::capture::record_prep::set_regions(session_id, seq, regions.clone());
    crate::gif_record::set_regions(session_id, seq, regions);
    Ok(())
}

/// 页面收到了录制准备中转过去的 Esc（见 `record_prep::esc_ack`）
#[tauri::command]
pub async fn record_prep_esc_ack(seq: u64) -> AppResult<()> {
    crate::capture::record_prep::esc_ack(seq);
    Ok(())
}

/// 页面收到了转过去的「开始录制」（见 `record_prep::request_start`）
#[tauri::command]
pub async fn record_prep_start_ack(seq: u64) -> AppResult<()> {
    crate::capture::record_prep::start_ack(seq);
    Ok(())
}

/// 页面要退出录制准备了（按了 Esc、点了关闭）。录制框一秒后还在的话由后端直接收掉（见 `record_prep::closing`）
#[tauri::command]
pub async fn record_prep_closing() -> AppResult<()> {
    crate::capture::record_prep::closing();
    Ok(())
}

/// 进 / 出录制准备：截图框变成录制框时不压暗、露出真实桌面，遮罩除了控制条这些以外鼠标穿透
/// （见 capture/record_prep.rs）。`on = false`：退回截图编辑
#[tauri::command]
pub async fn capture_record_prep(app: AppHandle, session_id: u64, monitor_id: u64, on: bool) -> AppResult<()> {
    // 装键盘监听要等钩子线程就绪（最多几秒），别占着异步线程
    blocking(move || {
        if on {
            crate::capture::record_prep::enter(&app, session_id, platform::MonitorId(monitor_id))
        } else {
            crate::capture::record_prep::leave(&app, true);
            Ok(())
        }
    })
    .await
}

/// 录制中遮罩能不能被录进去（选区里画了演示用的标注时要能）
#[tauri::command]
pub async fn gif_set_capturable(app: AppHandle, on: bool) -> AppResult<()> {
    crate::gif_record::set_capturable(&app, on);
    Ok(())
}

/// 录制中拖了选区右下角的把手：录制区域挪到 `rect`（本屏局部物理坐标）
#[tauri::command]
pub async fn gif_move_to(rect: PhysicalRect) -> AppResult<()> {
    crate::gif_record::move_to(rect);
    Ok(())
}

/// 页面画好的一排字形（`0123456789:/` 这些，PNG 的 base64）：动图底下画播放时间时用。
/// `chars` 里每个字在图里的横向位置 `xs`、宽度 `widths`
#[tauri::command]
pub async fn record_glyphs(
    png: String,
    chars: String,
    xs: Vec<u32>,
    widths: Vec<u32>,
) -> AppResult<()> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png.trim_start_matches("data:image/png;base64,"))
        .map_err(|e| AppError::msg(format!("字形图不对：{e}")))?;
    let atlas = crate::imaging::decode(&bytes)?;
    let chars = chars
        .chars()
        .zip(xs)
        .zip(widths)
        .map(|((c, x), w)| (c, x, w))
        // 超出图集的字形丢掉：画的时候按它取像素，越界会直接崩（release 是 abort）
        .filter(|&(_, x, w)| x.checked_add(w).is_some_and(|end| end <= atlas.width()))
        .collect();
    crate::record_fx::set_glyphs(crate::record_fx::Glyphs { atlas, chars });
    Ok(())
}

#[tauri::command]
pub async fn gif_finish() -> AppResult<()> {
    crate::gif_record::finish();
    Ok(())
}

#[tauri::command]
pub async fn gif_cancel() -> AppResult<()> {
    crate::gif_record::cancel();
    Ok(())
}

#[tauri::command]
pub async fn longshot_finish(app: AppHandle) -> AppResult<()> {
    blocking(move || {
        longshot::finish(&app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn longshot_abort(app: AppHandle) -> AppResult<()> {
    longshot::abort(&app);
    Ok(())
}

#[tauri::command]
pub async fn longshot_undo(app: AppHandle) -> AppResult<()> {
    longshot::undo(&app);
    Ok(())
}

/// 长截图提示条上的"自动滚动"按钮：开始 / 暂停。真正的滚动在采集线程里做
#[tauri::command]
pub async fn longshot_auto_scroll(app: AppHandle, on: bool) -> AppResult<()> {
    longshot::set_auto(&app, on);
    Ok(())
}

// ───────────────────────── 贴图 ─────────────────────────

#[tauri::command]
pub async fn pin_info(app: AppHandle, label: String) -> AppResult<PinInfo> {
    pin::info(&app, &label)
}

/// 贴图页面把图画好了，可以显示窗口了。
#[tauri::command]
pub async fn pin_ready(app: AppHandle, label: String) {
    pin::ready(&app, &label);
}

/// 关掉一张贴图（淡出）
#[tauri::command]
pub async fn pin_close(app: AppHandle, label: String) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || pin::dismiss(&ui, &label))?;
    Ok(())
}

/// 贴图上滚了 `notches` 格（往上为正），以鼠标为准缩放。`direct`：连续的小增量，直接跟手。
/// 只有 Windows 的页面用：macOS 在原生层就截下来了（见 `platform::pins::on_input`）
#[tauri::command]
pub async fn pin_zoom_by(app: AppHandle, label: String, notches: f64, direct: bool) -> AppResult<()> {
    pin_input(&app, label, Input::Zoom { notches, direct }, notches)
}

/// 按着 Ctrl 滚了 `notches` 格：调不透明度。同上，只有 Windows 的页面用
#[tauri::command]
pub async fn pin_opacity_by(app: AppHandle, label: String, notches: f64) -> AppResult<()> {
    pin_input(&app, label, Input::Opacity { notches }, notches)
}

fn pin_input(app: &AppHandle, label: String, input: Input, notches: f64) -> AppResult<()> {
    if notches.is_finite() {
        app.run_on_main_thread(move || {
            pin_live::input(&label, input);
        })?;
    }
    Ok(())
}

/// 缩放到 `zoom` 倍（1 = 原始大小），图片中心不动
#[tauri::command]
pub async fn pin_zoom_to(app: AppHandle, label: String, zoom: f64) -> AppResult<()> {
    app.run_on_main_thread(move || pin_live::zoom_to(&label, zoom))?;
    Ok(())
}

/// 在贴图的一个角上按下了左键：跟着鼠标改大小，对角不动，松开为止
#[tauri::command]
pub async fn pin_resize_start(app: AppHandle, label: String, corner: Corner) -> AppResult<()> {
    app.run_on_main_thread(move || pin_live::start_resize(&label, corner))?;
    Ok(())
}

#[tauri::command]
pub async fn pin_set_opacity(app: AppHandle, label: String, opacity: f64) -> AppResult<()> {
    app.run_on_main_thread(move || pin_live::set_opacity(&label, opacity, true))?;
    Ok(())
}

/// 收成小圆点 / 展开
#[tauri::command]
pub async fn pin_set_collapsed(app: AppHandle, label: String, on: bool) -> AppResult<()> {
    app.run_on_main_thread(move || pin_live::set_collapsed(&label, on))?;
    Ok(())
}

/// 鼠标穿透。关掉一般是从托盘菜单（贴图自己收不到鼠标了）
#[tauri::command]
pub async fn pin_set_through(app: AppHandle, label: String, on: bool) -> AppResult<()> {
    pin::set_through(&app, &label, on);
    Ok(())
}

#[tauri::command]
pub async fn pin_close_all(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || pin::close_all(&ui))?;
    Ok(())
}

fn pin_image(app: &AppHandle, label: &str) -> AppResult<image::RgbaImage> {
    pin_image_scaled(app, label).map(|(image, _)| image)
}

/// 贴图的图和它的缩放
fn pin_image_scaled(app: &AppHandle, label: &str) -> AppResult<(image::RgbaImage, f64)> {
    state(app)
        .pins
        .image_scaled(label)
        .map(|(img, scale)| ((*img).clone(), scale))
        .ok_or_else(|| AppError::NotFound("贴图".into()))
}

#[tauri::command]
pub async fn pin_copy(app: AppHandle, label: String) -> AppResult<()> {
    blocking(move || {
        let (image, scale) = pin_image_scaled(&app, &label)?;
        let png = crate::imaging::clipboard_png(&image, scale)?;
        platform::clipboard_write(&ClipboardPayload::Image { image, png, scale })?;
        wm::toast(&app, "success", "已复制到剪贴板");
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn pin_save(app: AppHandle, label: String) -> AppResult<()> {
    blocking(move || {
        let (image, scale) = pin_image_scaled(&app, &label)?;
        let settings = capture::settings_for(&state(&app).settings.read().capture, &image);
        if let Some(path) = capture::ask_save_path(&app, &settings)? {
            capture::write_image_file(&image, &path, &settings, scale)?;
            wm::toast(&app, "success", "已保存");
        }
        Ok(())
    })
    .await
}

/// 旋转 / 翻转贴图（op：rotateCw、rotateCcw、flipH、flipV），返回新的尺寸
#[tauri::command]
pub async fn pin_transform(app: AppHandle, label: String, op: String) -> AppResult<PinInfo> {
    blocking(move || pin::transform(&app, &label, &op)).await
}

/// 恢复最近关掉的一张贴图，没有可恢复的返回 false
#[tauri::command]
pub async fn pin_restore_last(app: AppHandle) -> AppResult<bool> {
    blocking(move || pin::restore_last(&app)).await
}

/// 把贴图送进编辑器画标注
#[tauri::command]
pub async fn pin_edit(app: AppHandle, label: String) -> AppResult<()> {
    blocking(move || pin::edit(&app, &label)).await
}

/// 贴图里的二维码 / 条码
#[tauri::command]
pub async fn pin_scan_codes(app: AppHandle, label: String) -> AppResult<Vec<CodeView>> {
    blocking(move || {
        let codes = platform::scan_codes(&pin_image(&app, &label)?)?;
        Ok(crate::totp::shield(codes))
    })
    .await
}

/// 贴图看起来是表格还是公式（贴图右下角的小提示）
#[tauri::command]
pub async fn pin_detect_structure(app: AppHandle, label: String) -> AppResult<Option<&'static str>> {
    blocking(move || detect_structure(&app, &pin_image(&app, &label)?, &|| true)).await
}

/// 贴图里的表格：认出每张表、量好每格，像截图里一样原位盖在图上能改（图片编号跟着贴图一起清）
#[tauri::command]
pub async fn pin_table(app: AppHandle, label: String) -> AppResult<CaptureTables> {
    blocking(move || {
        let image = pin_image(&app, &label)?;
        laid_tables(&app, image, &format!("{label}-"))
    })
    .await
}

/// 贴图里像公式的几块（表格不算）
#[tauri::command]
pub async fn pin_formula_regions(app: AppHandle, label: String) -> AppResult<FormulaRegions> {
    blocking(move || {
        let image = pin_image(&app, &label)?;
        formula_regions(&app, image, &format!("{label}-"))
    })
    .await
}

/// 贴图用 AI 认表格 / 公式（表格是 HTML，公式是 LaTeX）。给了 `rect` 就只认图里那一块。
/// 公式下载了本地模型先本地认，`engine = ai` 时直接 AI
#[tauri::command]
pub async fn pin_structure(
    app: AppHandle,
    label: String,
    kind: String,
    rect: Option<RegionRect>,
    engine: Option<String>,
) -> AppResult<String> {
    let image = {
        let app = app.clone();
        let label = label.clone();
        blocking(move || {
            let image = pin_image(&app, &label)?;
            match rect {
                Some(r) => r.crop(&image),
                None => Ok(image),
            }
        })
        .await?
    };
    if kind == "formula" {
        return crate::ocr::formula_image(&app, image, engine.as_deref().unwrap_or("local")).await;
    }
    crate::ocr::structure_image(&app, &image, &kind).await
}

/// 贴图的底色、字色（公式原位显示时铺底、上字）
#[tauri::command]
pub async fn pin_region_style(app: AppHandle, label: String) -> AppResult<RegionStyle> {
    blocking(move || {
        let image = pin_image(&app, &label)?;
        Ok(region_style(&app, image, &format!("{label}-")))
    })
    .await
}

/// 贴图里的文字和位置（鼠标直接选字用）
#[tauri::command]
pub async fn pin_text(app: AppHandle, label: String) -> AppResult<Vec<pin::PinText>> {
    blocking(move || pin::text(&app, &label).map(|t| (*t).clone())).await
}

#[tauri::command]
pub async fn pin_ocr(app: AppHandle, label: String, translate: bool) -> AppResult<()> {
    blocking(move || {
        let image = pin_image(&app, &label)?;
        ocr::open_job(&app, image, None, translate)
    })
    .await
}

// ───────────────────────── 编辑器 ─────────────────────────

#[tauri::command]
pub async fn editor_current() -> AppResult<Option<EditorDoc>> {
    Ok(editor::current())
}

#[tauri::command]
pub async fn editor_finish(app: AppHandle, request: Request<'_>) -> AppResult<()> {
    let (meta, body): (EditorFinish, Vec<u8>) = raw_request(&request)?;
    blocking(move || editor::finish(&app, meta, body)).await
}

/// 点了「完成」、图已经复制好：关窗，焦点还给截图前的程序。平常关窗（红灯、⌘W）走窗口自己的关闭
#[tauri::command]
pub async fn editor_done(app: AppHandle, doc_id: String) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || editor::done(&ui, &doc_id))?;
    Ok(())
}

/// 拼图窗口里换了摆法：没输出就关窗时照它存。不写成 async：异步命令是并发跑的，
/// 连着挪几下时先后会颠倒，记下的就不是最后的样子。这里只记一下，不占主线程
#[tauri::command]
pub fn editor_arranged(doc_id: String, placements: Vec<editor::Placement>) {
    editor::arranged(&doc_id, placements);
}

/// 图上画了第一笔，或者撤销到一笔不剩。和 `editor_arranged` 一样不写成 async：先后不能颠倒
#[tauri::command]
pub fn editor_drawn(doc_id: String, drawn: bool) {
    editor::drawn(&doc_id, drawn);
}

/// 后端要替用户存没输出过的拼图，来问合并以后画的标注（`EDITOR_HAND_OVER`），页面答在这里
#[tauri::command]
pub async fn editor_hand_over(request: Request<'_>) -> AppResult<()> {
    let (meta, png): (editor::Handed, Vec<u8>) = raw_request(&request)?;
    editor::handed_over(meta, png);
    Ok(())
}

#[tauri::command]
pub async fn editor_open_shot(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || {
        let (image, scale) = library::load_scaled(&app, id)?;
        let source = editor::Source {
            own_scale: library::own_scale(scale),
            ..editor::Source::shot(Some(id), scale)
        };
        editor::open(&app, image, source).map(drop)
    })
    .await
}

// ───────────────────────── 录完剪辑 ─────────────────────────

/// 剪辑窗口要的信息：待剪辑的那段录制（时长、尺寸、缩略图、临时文件）
#[tauri::command]
pub async fn record_edit_info() -> AppResult<crate::record_edit::EditInfo> {
    crate::record_edit::info()
}

/// 按剪辑保存：`start_ms`..`end_ms` 一段、`speed` 倍速（导出要一会儿，放后台线程）
#[tauri::command]
pub async fn record_edit_save(
    app: AppHandle,
    id: u64,
    start_ms: u64,
    end_ms: u64,
    speed: f64,
) -> AppResult<()> {
    blocking(move || {
        crate::record_edit::save(
            &app,
            id,
            Some(platform::VideoEdit {
                start_ms,
                end_ms,
                speed,
            }),
        )
    })
    .await
}

#[tauri::command]
pub async fn record_edit_discard(app: AppHandle, id: u64) -> AppResult<()> {
    crate::record_edit::discard(&app, id);
    Ok(())
}

/// 麦克风 / 摄像头的授权状态
#[tauri::command]
pub async fn media_access(kind: platform::MediaKind) -> AppResult<platform::MediaAccess> {
    Ok(platform::media_access(kind))
}

/// 还没问过就弹系统的授权框，等用户点完
#[tauri::command]
pub async fn media_request(kind: platform::MediaKind) -> AppResult<platform::MediaAccess> {
    blocking(move || Ok(platform::request_media_access(kind))).await
}

/// 打开摄像头看看有没有画面，看完关掉（几百毫秒到几秒）。只看不问：没授权过不弹系统的授权框
#[tauri::command]
pub async fn camera_probe() -> AppResult<crate::record_camera::CameraProbe> {
    blocking(|| Ok(crate::record_camera::probe())).await
}

// ───────────────────────── 自己画的右键菜单（贴图用） ─────────────────────────

/// 弹出菜单：`owner` 是要菜单的窗口，选了哪项发 `popmenu-select` 给它
#[tauri::command]
pub async fn popmenu_open(app: AppHandle, owner: String, items: serde_json::Value) -> AppResult<()> {
    crate::popmenu::open(&app, owner, items)
}

/// 菜单页面来取要显示的菜单项
#[tauri::command]
pub async fn popmenu_items() -> AppResult<Option<crate::popmenu::Pending>> {
    Ok(crate::popmenu::items())
}

/// 菜单页面量好了自己多大（CSS 像素）：摆到鼠标那里显示
#[tauri::command]
pub async fn popmenu_place(
    app: AppHandle,
    width: f64,
    height: f64,
    margin: Option<f64>,
) -> AppResult<()> {
    crate::popmenu::place(&app, width, height, margin.unwrap_or(0.0))
}

/// 选了一项
#[tauri::command]
pub async fn popmenu_pick(app: AppHandle, id: String) -> AppResult<()> {
    crate::popmenu::pick(&app, id);
    Ok(())
}

/// 不选了（点别处、Esc）。`seq`：页面上画着的是第几个菜单（见 `popmenu::close`）
#[tauri::command]
pub async fn popmenu_close(app: AppHandle, seq: u64) -> AppResult<()> {
    crate::popmenu::close(&app, seq);
    Ok(())
}

// ───────────────────────── 自动打码 ─────────────────────────

/// 识字出来的一块字和它的外接框（自动打码在前端按这些找手机号、邮箱……再算要盖的位置）。
/// 引擎只给整行的框时没有 `chars`，前端按字宽比例估
#[derive(serde::Serialize)]
pub struct TextBlock {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// 和 `text` 的 UTF-16 码元一一对应：字母、数字给所在那一段的框，别的字是空
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chars: Option<Vec<Option<CharBox>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct CharBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 一段段的框摊到每个字上。越界的（引擎数错了）不要
fn char_boxes(text: &str, words: &[crate::platform::WordBox], dx: f64, dy: f64) -> Option<Vec<Option<CharBox>>> {
    if words.is_empty() {
        return None;
    }
    let mut out = vec![None; text.encode_utf16().count()];
    for w in words {
        let cell = CharBox { x: w.x + dx, y: w.y + dy, width: w.width, height: w.height };
        if let Some(part) = out.get_mut(w.start..w.start + w.len) {
            part.fill(Some(cell));
        }
    }
    Some(out)
}

/// 识一张图，框挪到 (dx, dy) 起的坐标里
fn text_blocks(app: &AppHandle, image: &image::RgbaImage, dx: f64, dy: f64) -> AppResult<Vec<TextBlock>> {
    // 小图放大两倍再认：截图里的小字（表单里的手机号）认得更准，漏认一位就打不上码了
    let small = image.width() * image.height() < 400_000;
    let result = ocr::recognize(app, image, None, small)?;
    Ok(result
        .blocks
        .into_iter()
        .filter(|b| !b.text.trim().is_empty())
        .map(|b| {
            let xs = b.quad.iter().map(|p| p[0]);
            let ys = b.quad.iter().map(|p| p[1]);
            let (x0, x1) = xs.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
            let (y0, y1) = ys.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
            TextBlock {
                chars: char_boxes(&b.text, &b.words, dx, dy),
                text: b.text,
                x: x0 + dx,
                y: y0 + dy,
                width: (x1 - x0).max(0.0),
                height: (y1 - y0).max(0.0),
            }
        })
        .collect())
}

/// 截图选区里的文字和位置（本屏局部物理坐标，和选区、标注一样）
#[tauri::command]
pub async fn capture_text_blocks(
    app: AppHandle,
    session_id: u64,
    monitor_id: u64,
    rect: PhysicalRect,
) -> AppResult<Vec<TextBlock>> {
    blocking(move || {
        let image = selection_image(&app, session_id, monitor_id, rect)?;
        text_blocks(&app, &image, f64::from(rect.x), f64::from(rect.y))
    })
    .await
}

/// 编辑窗口里那张图的文字和位置（图片像素坐标）。认的是原图，不含已经画上去的标注
#[tauri::command]
pub async fn editor_text_blocks(app: AppHandle, doc_id: String) -> AppResult<Vec<TextBlock>> {
    blocking(move || {
        let doc = editor::current()
            .filter(|d| d.id == doc_id)
            .ok_or_else(|| AppError::msg("图片已关闭"))?;
        let image = state(&app)
            .images
            .get(&doc.image_id)
            .ok_or_else(|| AppError::msg("图片已释放"))?;
        text_blocks(&app, &image, 0.0, 0.0)
    })
    .await
}

// ───────────────────────── 上传 ─────────────────────────

/// 上传令牌存了没有（打码显示，不把明文交给页面）
#[tauri::command]
pub async fn upload_token_status(app: AppHandle) -> AppResult<Option<String>> {
    Ok(crate::upload::token_masked(&app))
}

/// 存 / 清掉上传令牌（进密钥表，不进 settings.json）
#[tauri::command]
pub async fn upload_token_set(app: AppHandle, value: Option<String>) -> AppResult<()> {
    crate::upload::set_token(&app, value.as_deref())
}

/// 设置页的「测试上传」：按已保存的设置传一张 16×16 的小图，成功返回链接（也会复制到剪贴板）
#[tauri::command]
pub async fn upload_test(app: AppHandle) -> AppResult<String> {
    let png = crate::upload::test_png()?;
    crate::upload::upload_and_copy(&app, png, "dato-ocr-test.png", "image/png").await
}

#[cfg(test)]
mod tests {
    use super::char_boxes;
    use crate::platform::WordBox;

    #[test]
    fn word_boxes_line_up_with_the_text_in_the_page() {
        let word = |start, len, x| WordBox { start, len, x, y: 4.0, width: 30.0, height: 12.0 };
        // 前端按 UTF-16 下标取：表情占两格，「码」后面才是号码
        let chars = char_boxes("🍊码138", &[word(3, 3, 50.0)], 100.0, 200.0).unwrap();
        assert_eq!(chars.len(), 6);
        assert!(chars[..3].iter().all(Option::is_none));
        assert!(chars[3..].iter().all(|c| c.is_some_and(|c| c.x == 150.0 && c.y == 204.0)));
        // 引擎没给就整个不传，前端按字宽估；越界的不要，不能崩
        assert!(char_boxes("138", &[], 0.0, 0.0).is_none());
        assert!(char_boxes("138", &[word(2, 5, 0.0)], 0.0, 0.0).unwrap().iter().all(Option::is_none));
    }
}
