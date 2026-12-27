//! 剪贴板历史命令。

use tauri::{AppHandle, Emitter};
use tauri_plugin_opener::OpenerExt;

use super::blocking;
use super::system::shell_open;
use crate::clipboard::{self, panel};
use crate::error::{AppError, AppResult};
use crate::state::state;
use crate::storage::clipboard::{
    self as repo, ClipDetail, ClipGroup, ClipPage, ClipQuery, ClipStats,
};

#[tauri::command]
pub async fn clipboard_query(app: AppHandle, query: ClipQuery) -> AppResult<ClipPage> {
    // 数据库读写放到阻塞线程池：数据库只有一把锁，碰上后台 VACUUM / 批量清理时会等好一阵，
    // 在异步运行时的工作线程上干等会把其他命令（窗口、菜单…）一起拖住
    blocking(move || state(&app).db.with(|c| repo::query(c, &query))).await
}

/// `max_chars`：只要前这么多个字（面板里的预览、悬浮预览用）。一条文字可能有几 MB，整段过 IPC
/// 再整段渲染很慢；截断了末尾带"…"，HTML / RTF 这时也不给（预览用不到）。不给就是完整内容
#[tauri::command]
pub async fn clipboard_get(
    app: AppHandle,
    id: i64,
    max_chars: Option<usize>,
) -> AppResult<ClipDetail> {
    let mut detail = blocking(move || state(&app).db.with(|c| repo::get_detail(c, id))).await?;
    if let Some(max) = max_chars {
        detail.content_html = None;
        detail.content_rtf = None;
        if let Some(text) = detail.content_text.as_mut() {
            if let Some((cut, _)) = text.char_indices().nth(max) {
                text.truncate(cut);
                text.push('…');
            }
        }
    }
    Ok(detail)
}

/// 沿用旧的命令名，给单张图片文件和 GIF 补预览。只收历史 ID，不接受前端指定的路径。
#[tauri::command]
pub async fn clipboard_gif_preview(app: AppHandle, id: i64) -> AppResult<Option<String>> {
    tokio::task::spawn_blocking(move || crate::clipboard::ensure_file_preview(&app, id))
        .await
        .map_err(|e| crate::error::AppError::msg(e.to_string()))?
}

/// 图片文件看大图用的一份（JPEG / PNG 的字节）。空的 = 没有更清楚的，接着用卡片上那张。只收历史 ID，不接受路径
#[tauri::command]
pub async fn clipboard_large_preview(app: AppHandle, id: i64) -> AppResult<tauri::ipc::Response> {
    let bytes = blocking(move || clipboard::large_preview(&app, id)).await?;
    Ok(tauri::ipc::Response::new(bytes.unwrap_or_default()))
}

/// 来源应用图标的主色：{图标路径: "#rrggbb"}。
#[tauri::command]
pub async fn clipboard_icon_colors(
    app: AppHandle,
    icons: Vec<String>,
) -> AppResult<std::collections::HashMap<String, String>> {
    blocking(move || Ok(clipboard::icon_colors(&app, &icons))).await
}

/// 智能推荐：根据打开面板前在用的窗口，挑出接下来最可能要粘贴的几条。
#[tauri::command]
pub async fn clipboard_smart_suggest(
    app: AppHandle,
    ai: bool,
) -> AppResult<clipboard::smart::Suggestion> {
    clipboard::smart::suggest(app, ai).await
}

/// 邮箱验证码的状态：连没连上、存没存密码（密码本身不给页面）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailCodesStatus {
    #[serde(flatten)]
    pub status: crate::otp::mail::Status,
    pub has_password: bool,
}

#[tauri::command]
pub async fn mail_codes_status(app: AppHandle) -> AppResult<MailCodesStatus> {
    blocking(move || {
        Ok(MailCodesStatus {
            status: crate::otp::mail::status(),
            has_password: crate::otp::mail::has_password(&app),
        })
    })
    .await
}

/// 存邮箱密码（授权码 / 应用专用密码）；None 或空 = 清掉。存完按新的重连。
#[tauri::command]
pub async fn mail_codes_set_password(app: AppHandle, password: Option<String>) -> AppResult<()> {
    blocking(move || crate::otp::mail::set_password(&app, password.as_deref())).await
}

/// 测试连接：用页面上填的（还没保存也行）连一次。`password` 没给就用存着的。
#[tauri::command]
pub async fn mail_codes_test(
    app: AppHandle,
    settings: crate::settings::MailCodeSettings,
    password: Option<String>,
) -> AppResult<()> {
    blocking(move || crate::otp::mail::test(&app, &settings, password.as_deref())).await
}

/// 在大预览窗口里看一条（图片）：铺满当前屏，能缩放拖动。主线程上建 / 摆窗口。
#[tauri::command]
pub async fn clipboard_preview_open(app: AppHandle, id: i64) -> AppResult<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(clipboard::preview::open(&ui, id));
    })?;
    rx.await.map_err(|e| AppError::msg(e.to_string()))?
}

/// 大预览窗口页面加载完来取当前要看的那条。
#[tauri::command]
pub async fn clipboard_preview_current() -> AppResult<Option<i64>> {
    Ok(clipboard::preview::current())
}

/// 按住 Shift 的悬浮预览：在面板里那张卡片正上方显示（`card` 是卡片在面板页面里的位置，CSS 像素）
#[tauri::command]
pub async fn clipboard_peek_show(app: AppHandle, id: i64, card: clipboard::peek::CardRect) -> AppResult<()> {
    // 先在阻塞线程池里查好再交给主线程摆窗口：主线程上等数据库锁，赶上入库、后台 VACUUM 时界面会卡
    let item = {
        let app = app.clone();
        blocking(move || state(&app).db.with(|c| repo::get_item(c, id))).await?
    };
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(clipboard::peek::show(&ui, &item, card));
    })?;
    rx.await.map_err(|e| AppError::msg(e.to_string()))?
}

/// 拖卡片：影子开始跟着鼠标走。`items` 是拖着的那几条（原样转给影子页面），`grab_x/y` 是鼠标按在卡片上的位置
#[tauri::command]
pub async fn clipboard_ghost_start(
    app: AppHandle,
    window: tauri::WebviewWindow,
    items: serde_json::Value,
    grab_x: f64,
    grab_y: f64,
) -> AppResult<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ui = app.clone();
    let origin = window.label().to_string();
    app.run_on_main_thread(move || {
        let _ = tx.send(clipboard::ghost::start(&ui, items, (grab_x, grab_y), origin));
    })?;
    rx.await.map_err(|e| AppError::msg(e.to_string()))?
}

/// 系统原生拖拽卡片（macOS）。`cards` 是每条的卡片在页面里的位置 [x, y, w, h]（没画出来的是 null），
/// `grabbed` 是手上那张在 `ids` 里的下标，`grab` 是鼠标按在它上面的点
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn clipboard_native_drag(
    app: AppHandle,
    window: tauri::WebviewWindow,
    ids: Vec<i64>,
    cards: Vec<Option<[f64; 4]>>,
    grabbed: usize,
    grab: [f64; 2],
) -> AppResult<()> {
    blocking(move || panel::native_drag(&app, &window, ids, cards, grabbed, (grab[0], grab[1]))).await
}

/// 别的系统没有原生拖拽：页面不会调
#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub async fn clipboard_native_drag() -> AppResult<()> {
    Err(AppError::msg("只有 macOS 支持"))
}

#[tauri::command]
pub async fn clipboard_ghost_end(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || clipboard::ghost::end(&ui))?;
    Ok(())
}

/// 面板打开时先把影子窗口建好
#[tauri::command]
pub async fn clipboard_ghost_prepare(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || clipboard::ghost::prepare(&ui))?;
    Ok(())
}

#[tauri::command]
pub async fn clipboard_peek_hide(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || clipboard::peek::hide(&ui))?;
    Ok(())
}

/// 悬浮预览的页面加载完来取当前看哪一条
#[tauri::command]
pub async fn clipboard_peek_current() -> AppResult<Option<i64>> {
    Ok(clipboard::peek::current())
}

#[tauri::command]
pub async fn clipboard_preview_close(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || clipboard::preview::close(&ui))?;
    Ok(())
}

/// "文件"卡片的大图标（数据目录里的相对路径），取不到返回 None。
#[tauri::command]
pub async fn clipboard_file_icon(app: AppHandle, path: String) -> AppResult<Option<String>> {
    blocking(move || Ok(clipboard::file_icon(&app, &path))).await
}

#[tauri::command]
pub async fn clipboard_stats(app: AppHandle) -> AppResult<ClipStats> {
    blocking(move || state(&app).db.with(|c| repo::stats(c))).await
}

#[tauri::command]
pub async fn clipboard_paste(app: AppHandle, id: i64, plain: bool) -> AppResult<()> {
    blocking(move || panel::paste(&app, id, plain)).await
}

/// 勾了几张按回车：全部粘贴
#[tauri::command]
pub async fn clipboard_paste_many(app: AppHandle, ids: Vec<i64>, plain: bool) -> AppResult<()> {
    blocking(move || panel::paste_many(&app, &ids, plain)).await
}

#[tauri::command]
pub async fn clipboard_copy(app: AppHandle, id: i64, plain: bool) -> AppResult<()> {
    blocking(move || panel::copy(&app, id, plain)).await
}

/// 多选复制
#[tauri::command]
pub async fn clipboard_copy_many(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || panel::copy_many(&app, &ids)).await
}

/// 卡片拖出面板松手：粘贴到松手的位置
#[tauri::command]
pub async fn clipboard_drop_paste(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || panel::drop_paste(&app, &ids)).await
}

#[tauri::command]
pub async fn clipboard_delete(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || clipboard::delete(&app, &ids)).await
}

/// 把一条图片记录贴到屏幕上
#[tauri::command]
pub async fn clipboard_pin_image(app: AppHandle, id: i64) -> AppResult<()> {
    blocking(move || crate::pin::pin_clip_item(&app, id)).await
}

#[tauri::command]
pub async fn clipboard_set_pinned(app: AppHandle, id: i64, value: bool) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_flag(c, id, "pinned", value))
}

#[tauri::command]
pub async fn clipboard_set_favorite(app: AppHandle, id: i64, value: bool) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_flag(c, id, "favorite", value))
}

#[tauri::command]
pub async fn clipboard_set_note(app: AppHandle, id: i64, note: Option<String>) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_note(c, id, note.as_deref()))
}

/// 分组变了：让面板、主窗口都刷新（卡片的分组、分组标签上的数量）。
fn groups_changed(app: &AppHandle) {
    let _ = app.emit(
        crate::events::CLIPBOARD_CHANGED,
        clipboard::ClipChanged {
            id: 0,
            is_new: false,
        },
    );
}

#[tauri::command]
pub async fn clipboard_set_group(
    app: AppHandle,
    ids: Vec<i64>,
    group_id: Option<i64>,
) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_group(c, &ids, group_id))?;
    groups_changed(&app);
    Ok(())
}

/// 筛选面板"应用"一节：历史里出现过的来源应用
#[tauri::command]
pub async fn clipboard_source_apps(app: AppHandle) -> AppResult<Vec<repo::ClipSourceApp>> {
    blocking(move || state(&app).db.with(|c| repo::source_apps(c, 24))).await
}

#[tauri::command]
pub async fn clipboard_groups(app: AppHandle) -> AppResult<Vec<ClipGroup>> {
    blocking(move || state(&app).db.with(|c| repo::list_groups(c))).await
}

#[tauri::command]
pub async fn clipboard_create_group(
    app: AppHandle,
    name: String,
    color: Option<String>,
) -> AppResult<i64> {
    let id = state(&app)
        .db
        .with(|c| repo::create_group(c, &name, color.as_deref()))?;
    groups_changed(&app);
    Ok(id)
}

#[tauri::command]
pub async fn clipboard_rename_group(app: AppHandle, id: i64, name: String) -> AppResult<()> {
    state(&app).db.with(|c| repo::rename_group(c, id, &name))?;
    groups_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn clipboard_set_group_color(
    app: AppHandle,
    id: i64,
    color: Option<String>,
) -> AppResult<()> {
    state(&app)
        .db
        .with(|c| repo::set_group_color(c, id, color.as_deref()))?;
    groups_changed(&app);
    Ok(())
}

#[tauri::command]
pub async fn clipboard_delete_group(app: AppHandle, id: i64) -> AppResult<()> {
    state(&app).db.with(|c| repo::delete_group(c, id))?;
    groups_changed(&app);
    Ok(())
}

/// scope：`unpinned` = 保留置顶/收藏/有备注/已分组的；`everything` = 全部清空
#[tauri::command]
pub async fn clipboard_clear(app: AppHandle, scope: String) -> AppResult<usize> {
    blocking(move || {
        let ids = state(&app).db.with(|c| repo::ids_for_clear(c, &scope))?;
        let n = ids.len();
        clipboard::delete(&app, &ids)?;
        Ok(n)
    })
    .await
}

#[tauri::command]
pub async fn clipboard_panel_hide(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || panel::dismiss(&ui))?;
    Ok(())
}

/// 文件 → 在资源管理器中显示；链接 → 用浏览器打开。
#[tauri::command]
pub async fn clipboard_open(app: AppHandle, id: i64) -> AppResult<()> {
    let detail = state(&app).db.with(|c| repo::get_detail(c, id))?;
    match detail.item.kind.as_str() {
        "link" => {
            let url = detail.content_text.unwrap_or_default();
            shell_open(app, move |app| {
                app.opener().open_url(url.trim(), None::<&str>)
            })
            .await
        }
        "files" => {
            let first = detail
                .item
                .files
                .first()
                .cloned()
                .ok_or_else(|| AppError::msg("没有文件"))?;
            shell_open(app, move |app| app.opener().reveal_item_in_dir(first)).await
        }
        "image" => {
            let rel = detail
                .item
                .file_path
                .ok_or_else(|| AppError::msg("图片丢失"))?;
            let path = state(&app).paths.abs(&rel);
            shell_open(app, move |app| app.opener().reveal_item_in_dir(path)).await
        }
        _ => Ok(()),
    }
}

// ───────────────────────── 暂停记录 / 顺序粘贴 ─────────────────────────

/// 暂停记录、顺序粘贴队列的现状（面板、主窗口打开时问一次，之后听 `clipboard-status`）
#[tauri::command]
pub async fn clipboard_status() -> AppResult<clipboard::status::Status> {
    Ok(clipboard::status::status())
}

/// 暂停记录剪贴板：`minutes` 为 null = 一直暂停到恢复（只在内存里，重启就恢复记录）
#[tauri::command]
pub async fn clipboard_pause(app: AppHandle, minutes: Option<u32>) -> AppResult<()> {
    clipboard::status::pause(&app, minutes);
    Ok(())
}

#[tauri::command]
pub async fn clipboard_resume(app: AppHandle) -> AppResult<()> {
    clipboard::status::resume(&app);
    Ok(())
}

/// 顺序粘贴：把这几条按顺序排进队列（替换掉没粘完的），之后每按一次"粘贴队列里的下一条"粘一条
#[tauri::command]
pub async fn clipboard_queue_set(app: AppHandle, ids: Vec<i64>) -> AppResult<usize> {
    clipboard::status::queue_set(&app, ids)
}

#[tauri::command]
pub async fn clipboard_queue_clear(app: AppHandle) -> AppResult<()> {
    clipboard::status::queue_clear(&app);
    Ok(())
}

// ───────────────────────── 常用片段 ─────────────────────────

#[tauri::command]
pub async fn clipboard_snippet_create(app: AppHandle, title: String, text: String) -> AppResult<i64> {
    blocking(move || clipboard::snippets::create(&app, &title, &text)).await
}

#[tauri::command]
pub async fn clipboard_snippet_update(
    app: AppHandle,
    id: i64,
    title: String,
    text: String,
) -> AppResult<()> {
    blocking(move || clipboard::snippets::update(&app, id, &title, &text)).await
}

/// 历史里的一条存为片段（复制一份文字），返回新片段的 ID
#[tauri::command]
pub async fn clipboard_snippet_save(app: AppHandle, id: i64) -> AppResult<i64> {
    blocking(move || clipboard::snippets::save_from(&app, id)).await
}

/// 片段按 `ids` 的顺序排
#[tauri::command]
pub async fn clipboard_snippet_reorder(app: AppHandle, ids: Vec<i64>) -> AppResult<()> {
    blocking(move || clipboard::snippets::reorder(&app, &ids)).await
}
