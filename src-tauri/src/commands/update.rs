//! 检查更新命令。

use serde::Serialize;
use tauri::AppHandle;

use crate::error::AppResult;
use crate::update::{self, UpdateStatus};
use crate::webview_env::UpdateBlock;

/// 用户亲手点了「重启更新」的凭证。
///
/// 换文件、退出、重开的入口（`update::restart`）要它，而它只有这个文件造得出来：里面那个字段是私有的。
/// 所以后台的自动检查、自动下载不可能走到重启那一步。**不要给它加公开的构造函数。**
pub struct UserRestart(());

#[cfg(debug_assertions)]
impl UserRestart {
    /// 只给调试版的自动化测试（`CHENOCR_TEST_UPDATE_AUTO_INSTALL`），正式版里没有
    pub fn for_test() -> Self {
        Self(())
    }
}

#[tauri::command]
pub async fn update_status(app: AppHandle) -> AppResult<UpdateStatus> {
    Ok(update::status(&app))
}

/// 手动检查
#[tauri::command]
pub async fn update_check(app: AppHandle) -> AppResult<UpdateStatus> {
    update::check(&app, true).await
}

/// 开始下载，马上返回；进度走 `update-status` 事件。重复点无害
#[tauri::command]
pub async fn update_download(app: AppHandle) -> AppResult<UpdateStatus> {
    update::download(&app, true)?;
    Ok(update::status(&app))
}

/// 取消下载，下了一半的留着
#[tauri::command]
pub async fn update_cancel(app: AppHandle) -> AppResult<()> {
    update::cancel(&app);
    Ok(())
}

/// 挡住「重启更新」的那件事
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocked {
    /// busy = 等做完再点；unsaved = 会丢东西，用户点头（`force`）才继续
    kind: &'static str,
    /// 说给用户听的。unsaved 可能有好几条，一行一条
    what: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestartResult {
    blocked: Option<Blocked>,
}

/// 用户点了「重启更新」。没被挡住的话程序马上就会退出、换成新版本再打开
#[tauri::command]
pub async fn update_restart(app: AppHandle, force: bool) -> AppResult<RestartResult> {
    let blocked = update::restart(&app, UserRestart(()), force).await?;
    Ok(RestartResult {
        blocked: blocked.map(|block| match block {
            UpdateBlock::Busy(what) => Blocked {
                kind: "busy",
                what: crate::i18n::text(what),
            },
            UpdateBlock::Unsaved(items) => Blocked {
                kind: "unsaved",
                what: items.into_iter().map(crate::i18n::text).collect::<Vec<_>>().join("\n"),
            },
        }),
    })
}

/// "不显示更新提示"：这个版本不再提示
#[tauri::command]
pub async fn update_skip(app: AppHandle, version: String) -> AppResult<()> {
    update::skip(&app, &version)
}
