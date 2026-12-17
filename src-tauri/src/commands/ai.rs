//! AI 对话命令。

use std::collections::HashMap;

use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter};

use crate::ai::{self, AiContext, ChatEvent, ChatImage, ChatRequest};
use crate::error::AppResult;
use crate::events;
use crate::storage::{
    self,
    ai::{AiChatDetail, AiChatPage, AiChatQuery, SaveChat},
};

#[tauri::command]
pub async fn ai_models(app: AppHandle, provider_id: String) -> AppResult<Vec<String>> {
    ai::list_models(&app, &provider_id).await
}

#[tauri::command]
pub async fn ai_chat(
    app: AppHandle,
    request: ChatRequest,
    on_event: Channel<ChatEvent>,
) -> AppResult<()> {
    ai::chat(app, request, on_event).await
}

/// 本机的 Antigravity CLI 装了没有、登录了没有
#[tauri::command]
pub async fn ai_antigravity_status(app: AppHandle) -> AppResult<ai::antigravity::Status> {
    Ok(ai::antigravity::status(&app).await)
}

#[tauri::command]
pub async fn ai_cancel(id: String) -> AppResult<()> {
    ai::cancel(&id);
    Ok(())
}

#[tauri::command]
pub async fn ai_keys(app: AppHandle) -> AppResult<HashMap<String, String>> {
    Ok(ai::masked_keys(&app))
}

#[tauri::command]
pub async fn ai_set_key(app: AppHandle, provider_id: String, key: Option<String>) -> AppResult<()> {
    ai::set_key(&app, &provider_id, key.as_deref())
}

#[tauri::command]
pub async fn ai_open(app: AppHandle, context: AiContext) -> AppResult<()> {
    ai::open_window(&app, context);
    Ok(())
}

/// 用户在对话里自己加的图片（点加号选的、拖进来的、粘贴的）：页面把图转成 PNG / JPEG 的 base64 送过来，
/// 放进内存图库，返回图库里的 id（之后和截图一样随提问发给模型）。只在内存里，不落盘。
#[tauri::command]
pub async fn ai_attach_image(app: AppHandle, data: String) -> AppResult<String> {
    super::blocking(move || {
        use base64::Engine;
        let raw = data.split_once(',').map_or(data.as_str(), |(_, b)| b);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw.trim())
            .map_err(|_| crate::error::AppError::msg("图片读不出来"))?;
        let image = shrink(image::load_from_memory(&bytes)?.to_rgba8());
        let id = format!("{ATTACH_PREFIX}{}", uuid::Uuid::new_v4().simple());
        let st = crate::state::state(&app);
        st.images.put(id.clone(), std::sync::Arc::new(image));
        // 兜底：页面没来得及 `ai_release_images`（窗口被杀、页面出错）时图会一直留在内存里。
        // 只留最近的几张，更早的放掉（真还要用时提问会报"图片已经释放"，重新加一次即可）
        let mut order = ATTACH_ORDER.lock();
        order.push_back(id.clone());
        while order.len() > ATTACH_KEEP {
            if let Some(old) = order.pop_front() {
                st.images.remove(&old);
            }
        }
        Ok(id)
    })
    .await
}

/// 用户自己加的图最多同时留几张在内存里
const ATTACH_KEEP: usize = 12;
/// 入库前缩到的长边。发给模型时本来就缩到 2000（`ai::MAX_IMAGE_SIDE`），再大只是白占内存
const ATTACH_MAX_SIDE: u32 = 2048;
/// 加进来的先后（最早的在前），超出 `ATTACH_KEEP` 时从前面放
static ATTACH_ORDER: parking_lot::Mutex<std::collections::VecDeque<String>> =
    parking_lot::Mutex::new(std::collections::VecDeque::new());

fn shrink(image: image::RgbaImage) -> image::RgbaImage {
    let (w, h) = image.dimensions();
    let long = w.max(h);
    if long <= ATTACH_MAX_SIDE {
        return image;
    }
    let s = f64::from(ATTACH_MAX_SIDE) / f64::from(long);
    image::imageops::resize(
        &image,
        ((f64::from(w) * s).round() as u32).max(1),
        ((f64::from(h) * s).round() as u32).max(1),
        image::imageops::FilterType::Triangle,
    )
}

/// 不要了的图（从输入框里删掉了、对话关了）从内存图库里放掉。只放用户自己加的那些。
#[tauri::command]
pub async fn ai_release_images(app: AppHandle, ids: Vec<String>) -> AppResult<()> {
    let st = crate::state::state(&app);
    let mut order = ATTACH_ORDER.lock();
    for id in ids.iter().filter(|id| id.starts_with(ATTACH_PREFIX)) {
        st.images.remove(id);
        order.retain(|o| o != id);
    }
    Ok(())
}

const ATTACH_PREFIX: &str = "ai-attach-";

#[tauri::command]
pub async fn ai_context() -> AppResult<Option<AiContext>> {
    Ok(ai::current_context())
}

// ───────────────────────── 对话历史 ─────────────────────────

/// 历史对话里的图存在数据目录的这个子目录下（资源协议作用域、孤儿清理都要认它）
pub const HISTORY_DIR: &str = "ai";

/// 是不是已经存在历史目录里的图（相对路径 `ai/…`）
fn is_history_file(path: &str) -> bool {
    let p = path.replace('\\', "/");
    !std::path::Path::new(path).is_absolute() && p.starts_with(&format!("{HISTORY_DIR}/"))
}

/// 历史图片的文件名：按图的来历（内存图库的 id / 原文件的路径 + 大小 + 修改时间）算一个摘要。
/// 同一张图不管存几轮、被几段对话用到，都落到同一个文件上：每轮整段重存时不用知道"这张存过没有"，
/// 看文件在不在就行
fn history_name(key: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(key.as_bytes());
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("{HISTORY_DIR}/{hex}.png")
}

/// 缩到入库的长边上限（和用户加图时一样），小图原样
fn write_history_image(abs: &std::path::Path, image: &image::RgbaImage) -> AppResult<()> {
    let (w, h) = image.dimensions();
    let png = if w.max(h) > ATTACH_MAX_SIDE {
        crate::imaging::encode_png(&shrink(image.clone()))?
    } else {
        crate::imaging::encode_png(image)?
    };
    if let Some(dir) = abs.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // 先写临时文件再改名：写到一半崩了不会留下一个"已经存在"的坏文件，下次照样重写
    let tmp = abs.with_extension("png.part");
    std::fs::write(&tmp, png)?;
    std::fs::rename(&tmp, abs)?;
    Ok(())
}

/// 把对话里的一张图存进历史目录，返回存好之后的引用（`ChatImage::File`，相对路径）。
/// - 内存图库里的（截图带进来的、用户加的）：图库里还在就存一份；已经放掉了、文件也没存过的，
///   这张图存不下来，返回 None（历史里不带它，免得载入后发出去报"图片已经释放"）
/// - 磁盘上的（识字记录、截图库、剪贴板）：复制一份进来，原记录被删了历史里照样看得到；
///   原文件读不了就原样留着引用
fn persist_image(app: &AppHandle, image: &ChatImage) -> Option<ChatImage> {
    let st = crate::state::state(app);
    match image {
        ChatImage::File { path } if is_history_file(path) => Some(image.clone()),
        ChatImage::Store { id } => {
            let rel = history_name(&format!("s:{id}"));
            let abs = st.paths.abs(&rel);
            if !abs.exists() {
                let img = st.images.get(id)?;
                if let Err(err) = write_history_image(&abs, &img) {
                    tracing::warn!("保存对话图片失败：{err}");
                    return None;
                }
            }
            Some(ChatImage::File { path: rel })
        }
        ChatImage::File { path } => {
            let p = std::path::Path::new(path);
            let abs = if p.is_absolute() { p.to_path_buf() } else { st.paths.abs(path) };
            let Some(key) = std::fs::metadata(&abs).ok().map(|meta| {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                format!("f:{}:{}:{modified}", abs.display(), meta.len())
            }) else {
                return Some(image.clone());
            };
            let rel = history_name(&key);
            let target = st.paths.abs(&rel);
            if !target.exists() {
                let written = image::open(&abs)
                    .map_err(crate::error::AppError::from)
                    .and_then(|img| write_history_image(&target, &img.to_rgba8()));
                if let Err(err) = written {
                    tracing::warn!("保存对话图片失败：{err}");
                    return Some(image.clone());
                }
            }
            Some(ChatImage::File { path: rel })
        }
    }
}

fn persist_images(app: &AppHandle, images: &[ChatImage]) -> Vec<ChatImage> {
    images.iter().filter_map(|i| persist_image(app, i)).collect()
}

/// 存一段对话（每答完一轮页面整段送来一次）。设置里关了"保存对话历史"就不存，返回 false。
#[tauri::command]
pub async fn ai_history_save(app: AppHandle, chat: SaveChat) -> AppResult<bool> {
    if !crate::state::state(&app).settings.read().ai.save_history {
        return Ok(false);
    }
    super::blocking(move || {
        let mut chat = chat;
        if chat.messages.is_empty() {
            return Ok(false);
        }
        // 图片编码、写文件放在进数据库锁之前
        for m in &mut chat.messages {
            m.images = persist_images(&app, &m.images);
        }
        if let Some(ctx) = chat.context.as_mut().and_then(|c| c.as_object_mut()) {
            if let Some(list) = ctx.get("images").cloned() {
                let images: Vec<ChatImage> = serde_json::from_value(list).unwrap_or_default();
                ctx.insert(
                    "images".into(),
                    serde_json::to_value(persist_images(&app, &images))?,
                );
            }
        }
        let st = crate::state::state(&app);
        st.db.with(|c| storage::ai::save(c, &chat, storage::now_ms()))?;
        let _ = app.emit(events::AI_HISTORY_CHANGED, ());
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn ai_history_list(app: AppHandle, query: AiChatQuery) -> AppResult<AiChatPage> {
    super::blocking(move || crate::state::state(&app).db.with(|c| storage::ai::list(c, &query))).await
}

#[tauri::command]
pub async fn ai_history_get(app: AppHandle, id: String) -> AppResult<AiChatDetail> {
    super::blocking(move || crate::state::state(&app).db.with(|c| storage::ai::get(c, &id))).await
}

#[tauri::command]
pub async fn ai_history_rename(app: AppHandle, id: String, title: String) -> AppResult<()> {
    crate::state::state(&app)
        .db
        .with(|c| storage::ai::rename(c, &id, &title))?;
    let _ = app.emit(events::AI_HISTORY_CHANGED, ());
    Ok(())
}

#[tauri::command]
pub async fn ai_history_delete(app: AppHandle, ids: Vec<String>) -> AppResult<()> {
    super::blocking(move || delete_history(&app, &ids).map(|_| ())).await
}

#[tauri::command]
pub async fn ai_history_clear(app: AppHandle) -> AppResult<()> {
    super::blocking(move || {
        let ids = crate::state::state(&app).db.with(|c| storage::ai::all_ids(c))?;
        delete_history(&app, &ids).map(|_| ())
    })
    .await
}

/// 删几段对话和只有它们在用的图片文件，返回删了几段。存储清理、按天数清理也走这里
pub fn delete_history(app: &AppHandle, ids: &[String]) -> AppResult<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let st = crate::state::state(app);
    let files = st.db.with(|c| storage::ai::delete(c, ids))?;
    for f in files {
        let _ = std::fs::remove_file(st.paths.abs(&f));
    }
    let _ = app.emit(events::AI_HISTORY_CHANGED, ());
    Ok(ids.len())
}

/// 删掉最后聊的时间早于 `cutoff`（毫秒）的对话
pub fn clean_history(app: &AppHandle, cutoff: i64) -> AppResult<usize> {
    let ids = crate::state::state(app)
        .db
        .with(|c| storage::ai::older_than(c, cutoff))?;
    delete_history(app, &ids)
}

/// 定时清理：按设置里的保留天数删旧对话（0 = 一直留着）
pub fn clean_history_by_setting(app: &AppHandle) {
    let days = crate::state::state(app).settings.read().ai.history_days;
    if days == 0 {
        return;
    }
    let cutoff = storage::now_ms().saturating_sub(i64::from(days) * 86_400_000);
    match clean_history(app, cutoff) {
        Ok(0) => {}
        Ok(n) => tracing::info!(removed = n, days, "按保留天数清理了 AI 对话历史"),
        Err(err) => tracing::warn!("清理 AI 对话历史失败：{err}"),
    }
}
