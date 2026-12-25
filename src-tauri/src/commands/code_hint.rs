//! 输入框旁边的验证码小条要用的命令（见 `crate::code_hint`）。
//!
//! 只许小条自己的窗口调：这里能翻出验证码、能替用户往别的程序里打字，别的页面不该碰。
//! 每个都带着 `token`（第几次弹出的），对不上当前这一次就不算。

use tauri::{AppHandle, WebviewWindow};

use super::blocking;
use crate::code_hint::{self, Item, Measured, Position, Revealed, View};
use crate::error::{AppError, AppResult};

fn hint_only(window: &WebviewWindow) -> AppResult<()> {
    if window.label() == code_hint::WINDOW {
        return Ok(());
    }
    tracing::warn!(window = window.label(), "这个窗口不能用验证码小条的命令");
    Err(AppError::msg("只能在验证码小条里用"))
}

/// 页面刚加载好时来取：现在要显示什么（没有就是 null）
#[tauri::command]
pub async fn code_hint_current(app: AppHandle, window: WebviewWindow) -> AppResult<Option<View>> {
    hint_only(&window)?;
    blocking(move || Ok(code_hint::current_view(&app))).await
}

/// 量好大小了：摆到输入框旁边、显示；展开列表之后再调一次更新点得到的地方
#[tauri::command]
pub async fn code_hint_place(app: AppHandle, window: WebviewWindow, token: u64, measured: Measured) -> AppResult<Position> {
    hint_only(&window)?;
    blocking(move || code_hint::place(&app, token, measured)).await
}

/// 点了眼睛
#[tauri::command]
pub async fn code_hint_reveal(app: AppHandle, window: WebviewWindow, token: u64, item: String) -> AppResult<Revealed> {
    hint_only(&window)?;
    blocking(move || code_hint::reveal(&app, token, &item)).await
}

/// 又盖上了
#[tauri::command]
pub async fn code_hint_cover(app: AppHandle, window: WebviewWindow, token: u64) -> AppResult<()> {
    hint_only(&window)?;
    code_hint::cover(&app, token);
    Ok(())
}

/// 点了「选一个…」：最近用过的几个，只有名字
#[tauri::command]
pub async fn code_hint_expand(app: AppHandle, window: WebviewWindow, token: u64) -> AppResult<Vec<Item>> {
    hint_only(&window)?;
    blocking(move || code_hint::expand(&app, token)).await
}

#[tauri::command]
pub async fn code_hint_fill(app: AppHandle, window: WebviewWindow, token: u64, item: String, remember: bool) -> AppResult<()> {
    hint_only(&window)?;
    code_hint::fill(&app, token, &item, remember)
}

#[tauri::command]
pub async fn code_hint_close(window: WebviewWindow, token: u64) -> AppResult<()> {
    hint_only(&window)?;
    code_hint::close(token);
    Ok(())
}
