//! 翻译命令。

use tauri::{AppHandle, Emitter};

use crate::error::AppResult;
use crate::events;
use crate::state::state;
use crate::storage::translate as tr_store;
use crate::translate::{self, detect, selection, ProviderInfo, TranslateRequest, TranslateResult};

#[tauri::command]
pub async fn translate_text(
    app: AppHandle,
    request: TranslateRequest,
) -> AppResult<TranslateResult> {
    translate::translate(&app, request).await
}

#[tauri::command]
pub async fn translate_providers(app: AppHandle) -> AppResult<Vec<ProviderInfo>> {
    Ok(translate::list_providers(&app))
}

#[tauri::command]
pub async fn translate_detect(text: String) -> AppResult<String> {
    Ok(detect::detect(&text).to_string())
}

/// 划词翻译气泡当前要翻译的文字。
#[tauri::command]
pub async fn translate_popup_text() -> AppResult<Option<String>> {
    Ok(selection::current())
}

/// 划词圆点的页面自己收到了点击（监听没认出来时）：按点了圆点处理，或者把残留的圆点收起来
#[tauri::command]
pub async fn selection_button_pressed(app: AppHandle) -> AppResult<()> {
    selection::button_pressed_in_page(&app);
    Ok(())
}

/// 系统的语言（zh、en、ja……）：设置页"系统语言不弹"那一行写明是哪种
#[tauri::command]
pub async fn system_language() -> AppResult<String> {
    Ok(selection::system_language())
}

/// 翻译面板这会儿是不是输入翻译（页面刚加载完、可能错过了事件时来问）
#[tauri::command]
pub async fn translate_popup_input() -> AppResult<bool> {
    Ok(selection::is_input())
}

/// 设置页调划词面板外观时的预览：在主窗口旁边亮出真的面板 / 收起。
#[tauri::command]
pub async fn translate_popup_preview(app: AppHandle, show: bool) -> AppResult<()> {
    crate::translate::selection::preview_popup(&app, show);
    Ok(())
}

/// 存 / 清掉某个翻译源要填的一项（密钥、应用 ID、区域……）。
#[tauri::command]
pub async fn translate_set_field(
    app: AppHandle,
    provider: String,
    field: String,
    value: Option<String>,
) -> AppResult<()> {
    super::blocking(move || translate::set_field(&app, &provider, &field, value.as_deref())).await
}

/// 划词面板上方预留了多高（逻辑像素）
#[tauri::command]
pub async fn translate_popup_reserve() -> AppResult<f64> {
    Ok(crate::translate::selection::current_reserve())
}

// ───────────────────────── 翻译记录 ─────────────────────────

/// 存一条翻译记录（划词翻译、输入翻译看到结果时前端调）。设置里关了就不存，返回 None。
/// 同一段原文 + 目标语言 + 翻译源只留一条，再存只更新时间
#[tauri::command]
pub async fn translate_history_save(
    app: AppHandle,
    record: tr_store::NewHistory,
) -> AppResult<Option<i64>> {
    if !state(&app).settings.read().translate.save_history {
        return Ok(None);
    }
    super::blocking(move || {
        let id = state(&app).db.with(|c| tr_store::save(c, &record))?;
        let _ = app.emit(events::TRANSLATE_HISTORY_CHANGED, ());
        Ok(Some(id))
    })
    .await
}

#[tauri::command]
pub async fn translate_history_query(
    app: AppHandle,
    query: tr_store::HistoryQuery,
) -> AppResult<tr_store::HistoryPage> {
    super::blocking(move || state(&app).db.with(|c| tr_store::query(c, &query))).await
}

/// 一条的全文（列表里只有预览）
#[tauri::command]
pub async fn translate_history_get(app: AppHandle, id: i64) -> AppResult<tr_store::HistoryItem> {
    super::blocking(move || state(&app).db.with(|c| tr_store::get(c, id))).await
}

#[tauri::command]
pub async fn translate_history_favorite(app: AppHandle, id: i64, favorite: bool) -> AppResult<()> {
    super::blocking(move || {
        state(&app)
            .db
            .with(|c| tr_store::set_favorite(c, id, favorite))?;
        let _ = app.emit(events::TRANSLATE_HISTORY_CHANGED, ());
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn translate_history_delete(app: AppHandle, ids: Vec<i64>) -> AppResult<usize> {
    super::blocking(move || {
        let n = state(&app).db.with(|c| tr_store::delete(c, &ids))?;
        let _ = app.emit(events::TRANSLATE_HISTORY_CHANGED, ());
        Ok(n)
    })
    .await
}

/// 清空翻译记录（收藏的留着）
#[tauri::command]
pub async fn translate_history_clear(app: AppHandle) -> AppResult<usize> {
    super::blocking(move || {
        let n = state(&app).db.with(tr_store::clear)?;
        let _ = app.emit(events::TRANSLATE_HISTORY_CHANGED, ());
        Ok(n)
    })
    .await
}

/// 定时清理（`cleanup::run_scheduled`）：按设置里的保留天数删旧记录，收藏的不清；0 天 = 永久保留
pub fn prune_translate_history(app: &AppHandle) {
    let days = state(app).settings.read().translate.history_days;
    if days == 0 {
        return;
    }
    match state(app).db.with(|c| tr_store::prune(c, days)) {
        Ok(0) => {}
        Ok(removed) => {
            tracing::info!(removed, days, "按保留天数清理翻译记录");
            let _ = app.emit(events::TRANSLATE_HISTORY_CHANGED, ());
        }
        Err(err) => tracing::warn!("清理翻译记录失败：{err}"),
    }
}

// ───────────────────────── 术语表 ─────────────────────────
//
// 改了术语表不用清翻译缓存：缓存键里带着这段原文用到的术语的指纹（`glossary::fingerprint`），
// 加词、改译法、开关、换语言都会让指纹变掉。

#[tauri::command]
pub async fn glossary_list(app: AppHandle) -> AppResult<Vec<tr_store::GlossaryEntry>> {
    super::blocking(move || state(&app).db.with(|c| tr_store::glossary_list(c))).await
}

/// 新加或修改一条术语，返回它的 id
#[tauri::command]
pub async fn glossary_save(app: AppHandle, entry: tr_store::GlossaryInput) -> AppResult<i64> {
    super::blocking(move || {
        let id = state(&app).db.with(|c| tr_store::glossary_save(c, &entry))?;
        let _ = app.emit(events::GLOSSARY_CHANGED, ());
        Ok(id)
    })
    .await
}

#[tauri::command]
pub async fn glossary_delete(app: AppHandle, ids: Vec<i64>) -> AppResult<usize> {
    super::blocking(move || {
        let n = state(&app).db.with(|c| tr_store::glossary_delete(c, &ids))?;
        let _ = app.emit(events::GLOSSARY_CHANGED, ());
        Ok(n)
    })
    .await
}

/// 批量导入：粘贴的多行 `原词=译法`，都按同一个目标语言和大小写规则
#[tauri::command]
pub async fn glossary_import(
    app: AppHandle,
    text: String,
    lang: String,
    case_sensitive: bool,
) -> AppResult<tr_store::ImportResult> {
    super::blocking(move || {
        let (items, bad) = translate::glossary::parse_import(&text);
        let mut res = state(&app)
            .db
            .with(|c| tr_store::glossary_import(c, &items, &lang, case_sensitive))?;
        res.skipped += bad;
        let _ = app.emit(events::GLOSSARY_CHANGED, ());
        Ok(res)
    })
    .await
}
