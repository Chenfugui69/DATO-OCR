//! 两步验证命令（见 `crate::totp`）。
//!
//! 除了 `totp_import_open`（截图、贴图里点「添加」），别的只许主窗口调：自定义命令哪个窗口都能调，
//! 而能翻出验证码的口子越少越好。都放到阻塞线程池上：解密在 macOS 上可能要等钥匙串的弹框。

use tauri::{AppHandle, WebviewWindow};

use super::blocking;
use crate::capture;
use crate::error::{AppError, AppResult};
use crate::platform;
use crate::state::state;
use crate::totp::images::Found;
use crate::totp::{self, AddResult, Code, ExportResult, List, Manual, OtpView, Pick};
use crate::wm;

fn main_only(window: &WebviewWindow) -> AppResult<()> {
    if window.label() == wm::MAIN {
        return Ok(());
    }
    tracing::warn!(window = window.label(), "这个窗口不能用两步验证的命令");
    Err(AppError::msg("只能在主窗口里用"))
}

/// `retry`：用户点了「重试」，马上再问一次钥匙串
#[tauri::command]
pub async fn totp_list(app: AppHandle, window: WebviewWindow, retry: Option<bool>) -> AppResult<List> {
    main_only(&window)?;
    if retry == Some(true) {
        platform::retry_unprotect();
    }
    blocking(move || totp::list(&app)).await
}

/// 正显示着的那几条的当前验证码
#[tauri::command]
pub async fn totp_codes(app: AppHandle, window: WebviewWindow, ids: Vec<i64>) -> AppResult<Vec<Code>> {
    main_only(&window)?;
    blocking(move || totp::codes(&app, &ids)).await
}

#[tauri::command]
pub async fn totp_copy(app: AppHandle, window: WebviewWindow, id: i64) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::copy(&app, id)).await
}

#[tauri::command]
pub async fn totp_hotp_next(app: AppHandle, window: WebviewWindow, id: i64) -> AppResult<Code> {
    main_only(&window)?;
    blocking(move || totp::hotp_next(&app, id)).await
}

/// 截图、贴图里扫到两步验证，点了「添加」：打开主窗口来确认。加过了的没有 token，只打开那一页
#[tauri::command]
pub async fn totp_import_open(app: AppHandle, window: WebviewWindow, token: Option<String>) -> AppResult<()> {
    totp::check_token(token.as_deref())?;
    // 从截图里点的：这次截图到此为止，图不留。由这里来收，不让页面自己收：那样会把焦点还给截图前的程序，
    // 和打开主窗口抢，主窗口可能刚出来就被压到后面
    if window.label().starts_with(capture::overlay::LABEL_PREFIX) {
        if let Some(session) = state(&app).capture.current() {
            capture::end_session(&app, session.id, false);
        }
    }
    totp::open_page(&app, token.as_deref());
    Ok(())
}

#[tauri::command]
pub async fn totp_draft(window: WebviewWindow, token: String) -> AppResult<OtpView> {
    main_only(&window)?;
    totp::draft_view(&token)
}

/// 确认框取消了：扫到的密钥马上丢掉
#[tauri::command]
pub async fn totp_draft_forget(window: WebviewWindow, token: String) -> AppResult<()> {
    main_only(&window)?;
    totp::draft_forget(&token);
    Ok(())
}

/// 扫屏幕上的二维码（主窗口先让开）。没扫到返回 None
#[tauri::command]
pub async fn totp_scan_screen(app: AppHandle, window: WebviewWindow) -> AppResult<Option<OtpView>> {
    main_only(&window)?;
    blocking(move || totp::scan_screen(&app)).await
}

/// 挑几张图片（系统的选文件框）。取消了返回 false；挑好的由 `totp_images_read` 来认，路径不给页面
#[tauri::command]
pub async fn totp_images_pick(app: AppHandle, window: WebviewWindow) -> AppResult<bool> {
    main_only(&window)?;
    blocking(move || Ok(totp::images::pick(&app))).await
}

/// 认刚拖进来的 / 刚挑好的那几张。`token`：确认框还开着，认到的并进那一份
#[tauri::command]
pub async fn totp_images_read(window: WebviewWindow, token: Option<String>) -> AppResult<Found> {
    main_only(&window)?;
    blocking(move || Ok(totp::images::read_stashed(token.as_deref()))).await
}

/// 认剪贴板里的图片。剪贴板里没有图片返回 None
#[tauri::command]
pub async fn totp_images_paste(window: WebviewWindow, token: Option<String>) -> AppResult<Option<Found>> {
    main_only(&window)?;
    blocking(move || Ok(totp::images::paste(token.as_deref()))).await
}

#[tauri::command]
pub async fn totp_add(app: AppHandle, window: WebviewWindow, token: String, picks: Vec<Pick>) -> AppResult<AddResult> {
    main_only(&window)?;
    blocking(move || totp::add(&app, &token, picks)).await
}

#[tauri::command]
pub async fn totp_add_manual(app: AppHandle, window: WebviewWindow, manual: Manual) -> AppResult<AddResult> {
    main_only(&window)?;
    blocking(move || totp::add_manual(&app, manual)).await
}

#[tauri::command]
pub async fn totp_update(
    app: AppHandle,
    window: WebviewWindow,
    id: i64,
    issuer: String,
    account: String,
    hosts: Vec<String>,
    apps: Option<Vec<String>>,
) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::update(&app, id, &issuer, &account, &hosts, apps.as_deref())).await
}

#[tauri::command]
pub async fn totp_reorder(app: AppHandle, window: WebviewWindow, ids: Vec<i64>) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::reorder(&app, &ids)).await
}

/// 挪进「最近删除」
#[tauri::command]
pub async fn totp_delete(app: AppHandle, window: WebviewWindow, id: i64) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::remove(&app, id)).await
}

#[tauri::command]
pub async fn totp_restore(app: AppHandle, window: WebviewWindow, id: i64) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::restore(&app, id)).await
}

/// 从「最近删除」里彻底删掉
#[tauri::command]
pub async fn totp_purge(app: AppHandle, window: WebviewWindow, id: i64) -> AppResult<()> {
    main_only(&window)?;
    blocking(move || totp::purge(&app, id)).await
}

/// 导出带密码的备份文件。在保存对话框里取消了返回 None
#[tauri::command]
pub async fn totp_export(app: AppHandle, window: WebviewWindow, password: String) -> AppResult<Option<ExportResult>> {
    main_only(&window)?;
    let password = zeroize::Zeroizing::new(password);
    blocking(move || totp::export(&app, &password)).await
}

/// 挑一个备份文件，返回文件名；取消了是 None
#[tauri::command]
pub async fn totp_backup_pick(app: AppHandle, window: WebviewWindow) -> AppResult<Option<String>> {
    main_only(&window)?;
    blocking(move || totp::pick_backup(&app)).await
}

/// 用密码打开刚挑的备份文件，合并进来
#[tauri::command]
pub async fn totp_backup_import(app: AppHandle, window: WebviewWindow, password: String) -> AppResult<AddResult> {
    main_only(&window)?;
    let password = zeroize::Zeroizing::new(password);
    blocking(move || totp::import_backup(&app, &password)).await
}
