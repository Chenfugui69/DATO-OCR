//! 常用片段：用户自己存的、长期保留的文字（地址、常用回复、代码模板……）。
//!
//! 和历史放在同一张表里（`snippet = 1`，见迁移 007），这样粘贴、拖拽、预览、搜索都直接复用历史那一套；
//! 但查询默认不带它们（不在历史里滚动），去重不认它们，保留天数 / 条数 / 清空历史 / 存储清理也都跳过它们。
//! "存为片段"是复制一份出来，原来那条历史照旧按历史的规矩走。

use tauri::{AppHandle, Emitter};

use super::{preview, sha, text_kind, ClipChanged};
use crate::error::{AppError, AppResult};
use crate::events;
use crate::state::state;
use crate::storage::clipboard::{self as repo, NewClip};

/// 片段标题最多这么多字
const TITLE_CHARS: usize = 80;
/// 片段内容最多这么大（和历史的文字上限一个量级，片段是手打 / 挑出来的，不会很长）
const MAX_BYTES: usize = 5 * 1024 * 1024;

fn changed(app: &AppHandle) {
    let _ = app.emit(
        events::CLIPBOARD_CHANGED,
        ClipChanged {
            id: 0,
            is_new: false,
        },
    );
}

/// 按内容分好类（文字 / 链接 / 颜色），和复制进来的历史用同一套规则
fn clip_of(text: &str) -> AppResult<NewClip> {
    if text.trim().is_empty() {
        return Err(AppError::msg("片段内容不能为空"));
    }
    if text.len() > MAX_BYTES {
        return Err(AppError::msg("片段内容太长"));
    }
    Ok(NewClip {
        kind: text_kind(text).into(),
        preview: Some(preview(text)),
        // 加个前缀：和历史里同样的字哈希不一样（去重本来也不看片段，这里再保险一层）
        hash: sha(format!("snippet\n{}", text.replace("\r\n", "\n")).as_bytes()),
        char_count: Some(text.chars().count() as i64),
        size_bytes: Some(text.len() as i64),
        content_text: Some(text.to_string()),
        ..Default::default()
    })
}

/// 标题：用户给的去掉首尾空白；没给就取内容第一行
fn title_of(title: &str, text: &str) -> String {
    let t = title.trim();
    let base = if t.is_empty() {
        text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default()
    } else {
        t
    };
    base.chars().take(TITLE_CHARS).collect()
}

pub fn create(app: &AppHandle, title: &str, text: &str) -> AppResult<i64> {
    let item = clip_of(text)?;
    let title = title_of(title, text);
    let id = state(app).db.with(|c| repo::insert_snippet(c, &item, &title))?;
    changed(app);
    Ok(id)
}

pub fn update(app: &AppHandle, id: i64, title: &str, text: &str) -> AppResult<()> {
    let item = clip_of(text)?;
    let title = title_of(title, text);
    state(app).db.with(|c| repo::update_snippet(c, id, &item, &title))?;
    changed(app);
    Ok(())
}

/// 历史里的一条"存为片段"：复制一份文字出来。只有文字类的能存（图片、文件存成片段没意义，
/// 它们在数据目录里的那份会跟着历史被清理）；隐藏内容（密码）不让存，免得它绕过自动删除一直留着
pub fn save_from(app: &AppHandle, id: i64) -> AppResult<i64> {
    let detail = state(app).db.with(|c| repo::get_detail(c, id))?;
    if detail.item.concealed {
        return Err(AppError::msg("隐藏内容不能存为片段"));
    }
    if matches!(detail.item.kind.as_str(), "image" | "files") {
        return Err(AppError::msg("只有文字能存为片段"));
    }
    let text = detail.content_text.unwrap_or_default();
    let title = detail.item.note.clone().unwrap_or_default();
    create(app, &title, &text)
}

pub fn reorder(app: &AppHandle, ids: &[i64]) -> AppResult<()> {
    state(app).db.with(|c| repo::reorder_snippets(c, ids))?;
    changed(app);
    Ok(())
}
