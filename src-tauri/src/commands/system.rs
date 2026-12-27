//! 设置、外观、热键、密钥、应用信息。

use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use super::blocking;
use crate::error::{AppError, AppResult};
use crate::hotkeys::{self, HotkeyStatus};
use crate::settings::Settings;
use crate::state::state;
use crate::storage::secrets;
use crate::translate::{SECRET_DEEPL, SECRET_OPENAI};
use crate::wm::{self, VisualCapabilities};
use crate::{ocr, translate, tray};

#[tauri::command]
pub async fn settings_get(app: AppHandle) -> AppResult<Settings> {
    Ok(state(&app).settings())
}

/// 设置一次只改一个：拖滑杆、取色时前端会连着发好几次，同时写同一个临时文件会互相
/// 踩掉（"系统找不到指定的文件"），前后比较也会错乱。
static SETTINGS_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Rust 这边改设置（和界面保存走同一把锁，不会互相覆盖）。
pub(crate) fn update_settings_with(
    app: &AppHandle,
    f: impl FnOnce(&mut Settings),
) -> AppResult<Settings> {
    let st = state(app);
    let _guard = SETTINGS_LOCK.lock();
    let mut next = st.settings();
    f(&mut next);
    st.update_settings(app, next)
}

#[tauri::command]
pub async fn settings_set(app: AppHandle, mut settings: Settings) -> AppResult<Settings> {
    crate::i18n::set_language(&settings.general.language);
    settings.ai.follow_language(crate::i18n::english());
    let st = state(&app);
    let (before, next) = {
        let _guard = SETTINGS_LOCK.lock();
        let before = st.settings();
        let next = st.update_settings(&app, settings)?;
        if next.general.offline_mode && !before.general.offline_mode {
            crate::net::disconnect();
        }
        (before, next)
    };
    if next.general.offline_mode && !before.general.offline_mode {
        // 同步的几条长连接不归 `net::while_online` 管。下面的 `reconfigure` 要另起线程，还可能排在上一次后面
        crate::sync::pause(&app);
    }
    if before.network != next.network || (before.general.offline_mode && !next.general.offline_mode) {
        translate::forget_failures();
    }

    crate::i18n::set_language(&next.general.language);
    if before.general.language != next.general.language {
        wm::retitle(&app);
    }
    if before.hotkeys != next.hotkeys || before.general.language != next.general.language {
        let ui = app.clone();
        app.run_on_main_thread(move || {
            hotkeys::register_all(&ui);
            tray::rebuild(&ui);
        })?;
    }
    if before.general.auto_start != next.general.auto_start {
        let manager = app.autolaunch();
        let result = if next.general.auto_start {
            manager.enable()
        } else {
            manager.disable()
        };
        if let Err(err) = result {
            tracing::warn!("设置开机自启失败：{err}");
        }
    }
    if before.clipboard.panel_blur != next.clipboard.panel_blur
        || before.clipboard.panel_docked != next.clipboard.panel_docked
        || before.clipboard.panel_style != next.clipboard.panel_style
    {
        let ui = app.clone();
        app.run_on_main_thread(move || crate::clipboard::panel::apply_material(&ui))?;
    }
    if before.translate.selection != next.translate.selection {
        translate::selection::reconfigure(&app);
    }
    if before.clipboard.mail_codes != next.clipboard.mail_codes
        || before.general.offline_mode != next.general.offline_mode
    {
        crate::otp::mail::reconfigure(&app);
    }
    if before.codes != next.codes {
        crate::code_hint::reconfigure(&app);
    }
    if before.mcp != next.mcp {
        let ui = app.clone();
        std::thread::spawn(move || crate::mcp::reconfigure(&ui));
    }
    if before.sync != next.sync || before.general.offline_mode != next.general.offline_mode {
        // 开关局域网、换端口、改设备名、网盘间隔…：按新设置重开（起服务、mDNS 都可能慢一点，别卡住保存）
        let ui = app.clone();
        std::thread::spawn(move || crate::sync::reconfigure(&ui));
    }
    if before.translate.popup.blur != next.translate.popup.blur
        || before.translate.popup.radius != next.translate.popup.radius
    {
        let ui = app.clone();
        app.run_on_main_thread(move || translate::selection::apply_popup_material(&ui))?;
    }
    // 主题、材质和软件图标分开比：只换图标时不能重设所有窗口的材质，不然毛玻璃会重建、闪一下
    if before.appearance.theme != next.appearance.theme
        || before.appearance.glass_effect != next.appearance.glass_effect
    {
        let ui = app.clone();
        let theme = next.appearance.theme.clone();
        app.run_on_main_thread(move || {
            crate::platform::apply_theme(&ui, &theme);
            wm::refresh_visuals(&ui);
        })?;
    }
    if before.appearance.app_icon != next.appearance.app_icon {
        crate::brand_icon::apply(&app);
    }
    if before.update != next.update
        || before.general.offline_mode != next.general.offline_mode
        || before.general.language != next.general.language
    {
        crate::update::settings_changed(&app);
    }
    Ok(next)
}

#[tauri::command]
pub async fn settings_reset(app: AppHandle) -> AppResult<Settings> {
    let mut next = Settings::default();
    // 恢复默认不该让引导再弹一遍
    next.general.onboarded = state(&app).settings.read().general.onboarded;
    // "恢复默认设置"写明了不删截图和剪贴板：存储上限照旧，不能因为默认值是 10 GB 就开始删老数据
    next.storage.max_total_gb = state(&app).settings.read().storage.max_total_gb;
    settings_set(app, next).await
}

/// 导出设置：问存在哪，把当前设置写成 JSON（和 settings.json 同样的内容）。
/// 密钥在数据库 secrets 表、本来就不在设置里，不会被带出去。返回存好的路径，取消了返回 None
#[tauri::command]
pub async fn settings_export(app: AppHandle) -> AppResult<Option<String>> {
    blocking(move || {
        let tr = crate::i18n::localize;
        let picked = app
            .dialog()
            .file()
            .set_title(tr("导出设置"))
            .set_file_name(tr("DATO OCR 设置.json"))
            .add_filter(tr("设置文件"), &["json"])
            .blocking_save_file();
        let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        let path = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            path
        } else {
            path.with_extension("json")
        };
        let text = serde_json::to_string_pretty(&state(&app).settings())?;
        std::fs::write(&path, text)
            .map_err(|e| AppError::msg(format!("写入设置文件失败：{e}")))?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

/// 导入的文件最大多少字节：正常的设置文件几十 KB，选错了大文件时别整个读进内存
const IMPORT_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// 解析导入的设置文件，并保留本机相关、不该被别的电脑覆盖的项。
/// 只解析、不落盘：任何一步出错都直接返回错误，现有设置原样不动
fn parse_imported(text: &str, local: &Settings) -> AppResult<Settings> {
    let value: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| AppError::msg(format!("设置文件格式不对：{e}")))?;
    // 至少得是个对象、带几个认得的分组，免得随便选个 JSON（比如 package.json）也被当成设置导进来、
    // 结果全被重置成默认值
    let known = ["general", "appearance", "hotkeys", "capture", "ocr", "translate", "clipboard"];
    let looks_like = value
        .as_object()
        .is_some_and(|o| known.iter().any(|k| o.get(*k).is_some_and(|v| v.is_object())));
    if !looks_like {
        return Err(AppError::msg("这不是 DATO OCR 的设置文件"));
    }
    let mut next: Settings = serde_json::from_value(value)
        .map_err(|e| AppError::msg(format!("设置文件格式不对：{e}")))?;
    // 本机相关的留着本机的：
    // - 保存目录是本机路径，换台电脑多半不存在
    // - 开机自启要在系统里登记，跟着本机走
    // - 同步里的设备名是这台电脑在别的设备上显示的名字，导进来会和导出的那台撞名
    // - 引导看没看过、跳过了哪个更新版本，都是这台电脑自己的状态
    // 数据位置不在设置里（单独的位置文件），密钥在数据库，本来就不受影响
    next.version = local.version;
    next.general.onboarded = local.general.onboarded;
    next.general.auto_start = local.general.auto_start;
    next.capture.save_directory = local.capture.save_directory.clone();
    next.sync.device_name = local.sync.device_name.clone();
    next.update.skipped_version = local.update.skipped_version.clone();
    Ok(next)
}

/// 导入设置：选文件 → 解析校验 → 保留本机项 → 照"保存设置"的流程应用（热键、托盘、主题等跟着刷新）。
/// 取消了返回 None
#[tauri::command]
pub async fn settings_import(app: AppHandle) -> AppResult<Option<Settings>> {
    let ui = app.clone();
    let text = blocking(move || {
        let tr = crate::i18n::localize;
        let picked = ui
            .dialog()
            .file()
            .set_title(tr("导入设置"))
            .add_filter(tr("设置文件"), &["json"])
            .blocking_pick_file();
        let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        let size = std::fs::metadata(&path)
            .map_err(|e| AppError::msg(format!("读不了这个文件：{e}")))?
            .len();
        if size > IMPORT_MAX_BYTES {
            return Err(AppError::msg("文件太大，不像是设置文件"));
        }
        std::fs::read_to_string(&path)
            .map(Some)
            .map_err(|e| AppError::msg(format!("读不了这个文件：{e}")))
    })
    .await?;
    let Some(text) = text else {
        return Ok(None);
    };
    let next = parse_imported(&text, &state(&app).settings())?;
    tracing::info!("导入设置");
    settings_set(app, next).await.map(Some)
}

#[tauri::command]
pub async fn visuals_get(app: AppHandle) -> AppResult<VisualCapabilities> {
    Ok(wm::visual_capabilities(&app))
}

#[tauri::command]
pub async fn hotkeys_status(app: AppHandle) -> AppResult<Vec<HotkeyStatus>> {
    Ok(state(&app).hotkeys.status())
}

/// 录入快捷键期间暂停全部热键，避免按下的组合直接触发功能。
#[tauri::command]
pub async fn hotkeys_suspend(app: AppHandle) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || hotkeys::suspend(&ui))?;
    Ok(())
}

#[tauri::command]
pub async fn hotkeys_resume(app: AppHandle) -> AppResult<Vec<HotkeyStatus>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(hotkeys::register_all(&ui));
    })?;
    rx.await.map_err(|_| AppError::msg("注册热键失败"))
}

/// 这个平台的默认热键（设置页"恢复默认"用）。
#[tauri::command]
pub async fn hotkeys_defaults() -> AppResult<crate::settings::HotkeySettings> {
    Ok(Default::default())
}

#[tauri::command]
pub async fn hotkey_validate(accelerator: String) -> AppResult<()> {
    hotkeys::validate(&accelerator).map_err(AppError::Msg)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretsStatus {
    pub deepl: Option<String>,
    pub openai: Option<String>,
}

#[tauri::command]
pub async fn secrets_status(app: AppHandle) -> AppResult<SecretsStatus> {
    let st = state(&app);
    let get = |k: &str| -> Option<String> {
        secrets::get(&st.db, k)
            .ok()
            .flatten()
            .map(|s| secrets::masked(&s))
    };
    Ok(SecretsStatus {
        deepl: get(SECRET_DEEPL),
        openai: get(SECRET_OPENAI),
    })
}

#[tauri::command]
pub async fn secret_set(app: AppHandle, key: String, value: Option<String>) -> AppResult<()> {
    let key = match key.as_str() {
        "deepl" => SECRET_DEEPL,
        "openai" => SECRET_OPENAI,
        _ => return Err(AppError::msg("未知密钥")),
    };
    secrets::set(&state(&app).db, key, value.as_deref())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub data_dir: String,
    pub save_dir: String,
    pub ocr: ocr::EngineStatus,
    pub data_bytes: u64,
    /// 默认的数据位置（和 data_dir 不一样 = 用户改过）
    pub default_data_dir: String,
    /// 上次启动搬数据位置失败的原因
    pub relocate_error: Option<String>,
}

/// 换数据位置：记下来，然后重启，新进程在打开数据库之前把数据搬过去。`dir` 为空 = 搬回默认位置
#[tauri::command]
pub async fn data_dir_change(app: AppHandle, dir: Option<String>) -> AppResult<String> {
    // 搬数据要重启：正在录屏、编辑窗口开着的时候不能不打招呼就退出。先查，挡住了就什么都不记
    if let Some(what) = crate::webview_env::move_blocker(&app) {
        return Err(AppError::msg(format!("{what}，先处理完再换数据位置")));
    }
    if let Some(d) = dir.as_deref() {
        check_data_dir(d)?;
    }
    let target = blocking({
        let app = app.clone();
        move || crate::paths::request_move(&state(&app).paths, dir.as_deref().map(std::path::Path::new))
    })
    .await?;
    tracing::info!(to = %target.display(), "数据位置改了，重启后搬过去");
    let ui = app.clone();
    std::thread::spawn(move || {
        // 让前端先收到返回值、关掉确认框
        std::thread::sleep(std::time::Duration::from_millis(300));
        ui.restart();
    });
    Ok(target.display().to_string())
}

/// 拒绝明显不该放数据库的位置。数据库开 WAL，要共享内存和文件锁，网络盘上会锁不住、写坏库；
/// 网络断开时启动还会卡在搬数据 / 打开库上
fn check_data_dir(dir: &str) -> AppResult<()> {
    let path = std::path::Path::new(dir);
    // `\\server\share`、`//server/share`（以及 `\\?\UNC\…`）都是网络路径
    if dir.starts_with("\\\\") || dir.starts_with("//") {
        return Err(AppError::msg("不能把数据放在网络位置，请选本机磁盘上的文件夹"));
    }
    if !path.is_absolute() {
        return Err(AppError::msg("请选一个完整的文件夹路径"));
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(AppError::msg("文件夹路径里不能有 .."));
    }
    Ok(())
}

use crate::cleanup::dir_size;

/// 设置 → 存储：每一类占了多少空间、多少条
#[tauri::command]
pub async fn storage_usage(app: AppHandle) -> AppResult<Vec<crate::cleanup::Usage>> {
    blocking(move || Ok(crate::cleanup::usage(&app))).await
}

/// 清理 `targets`（clipboard / screenshots / ocr / logs）；`olderThanDays` = 0 不论新旧
#[tauri::command]
pub async fn storage_clean(
    app: AppHandle,
    targets: Vec<String>,
    older_than_days: Option<u32>,
) -> AppResult<crate::cleanup::CleanResult> {
    blocking(move || crate::cleanup::clean(&app, &targets, older_than_days.unwrap_or(0))).await
}

/// 前端拼 asset 协议地址要用的数据目录绝对路径（廉价，启动时调一次）。
#[tauri::command]
pub async fn data_dir(app: AppHandle) -> AppResult<String> {
    Ok(state(&app).paths.root().display().to_string())
}

#[tauri::command]
pub async fn app_info(app: AppHandle) -> AppResult<AppInfo> {
    blocking(move || {
        let st = state(&app);
        let settings = st.settings.read().capture.clone();
        Ok(AppInfo {
            version: app.package_info().version.to_string(),
            data_dir: st.paths.root().display().to_string(),
            save_dir: crate::capture::save_directory(&settings)
                .display()
                .to_string(),
            ocr: ocr::status(&app),
            data_bytes: dir_size(st.paths.root()),
            default_data_dir: st.paths.default_root.display().to_string(),
            relocate_error: st.paths.relocated.as_ref().and_then(|r| r.as_ref().err().cloned()),
        })
    })
    .await
}

/// 正在打开、系统还没返回的文件夹：哪一个、什么时候点的
static OPENING: parking_lot::Mutex<Vec<(String, Instant)>> = parking_lot::Mutex::new(Vec::new());
/// 上一次打开这么久还没返回，就当它不会回来了，允许再点一次（不然这个按钮要等重启才能再用）
const OPENING_GIVE_UP: Duration = Duration::from_secs(30);

/// 占上"正在打开"。同一个文件夹上一次还没返回就占不上：资源管理器没反应时用户会接着点，
/// 每点一次就多一条卡住的线程
fn claim_opening(list: &mut Vec<(String, Instant)>, which: &str, now: Instant) -> bool {
    list.retain(|(_, at)| now.saturating_duration_since(*at) < OPENING_GIVE_UP);
    if list.iter().any(|(w, _)| w == which) {
        return false;
    }
    list.push((which.to_string(), now));
    true
}

/// 打开完了（成没成都算）就放开。`at`：占的时候的时刻，超时后别人重新占上的不动
struct OpeningGuard(String, Instant);

impl Drop for OpeningGuard {
    fn drop(&mut self) {
        OPENING.lock().retain(|(w, at)| (w, at) != (&self.0, &self.1));
    }
}

#[tauri::command]
pub async fn open_data_folder(app: AppHandle, which: String) -> AppResult<()> {
    let now = Instant::now();
    if !claim_opening(&mut OPENING.lock(), &which, now) {
        tracing::info!(%which, "上一次打开这个文件夹还没返回，忽略这次点击");
        return Ok(());
    }
    let _opening = OpeningGuard(which.clone(), now);
    let from = app.clone();
    let path = blocking(move || {
        let st = state(&from);
        Ok(match which.as_str() {
            "logs" => st.paths.logs(),
            "save" => {
                let settings = st.settings.read().capture.clone();
                let dir = crate::capture::save_directory(&settings);
                std::fs::create_dir_all(&dir)?;
                // 录制栏上点的：之后退出录制别把焦点抢回截图前的窗口，不然访达窗口被压下去像是关掉了
                st.capture.focus_moved_elsewhere();
                dir
            }
            _ => st.paths.root().to_path_buf(),
        })
    })
    .await?;
    shell_open(app, move |app| {
        app.opener()
            .open_path(path.to_string_lossy(), None::<&str>)
    })
    .await
}

/// 系统打开文件夹 / 链接这么久还没返回就记一条日志
const SHELL_SLOW: Duration = Duration::from_secs(3);

/// 打开文件夹、链接。系统的打开是同步调用（Windows 上要等资源管理器 / 外壳扩展回话，慢的时候好几秒），
/// 占着异步线程的话，别的命令（报能点的区域、停止录制）都得排队。
///
/// 用一条单独的线程、做完就退出，不用 `blocking` 的线程池：Windows 上 opener 会在调用它的线程上
/// `CoInitialize` 而且不还原，那条线程从此是单线程套间、又没有消息循环，留在池子里接着给识字、录屏这些
/// 用 COM 的活用，等跨套间的调用时可能一直等不到
pub(crate) async fn shell_open(
    app: AppHandle,
    open: impl FnOnce(&AppHandle) -> Result<(), tauri_plugin_opener::Error> + Send + 'static,
) -> AppResult<()> {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("shell-open".into())
        .spawn(move || {
            let started = Instant::now();
            let opened = open(&app).map_err(|e| AppError::msg(e.to_string()));
            let ms = started.elapsed().as_millis() as u64;
            if ms > 1000 {
                tracing::warn!(ms, "系统打开文件夹 / 链接很慢");
            }
            let _ = tx.send(opened);
        })?;
    // 真不返回的话上面那句"很慢"永远打不出来：等到一半先记一条，不然日志里什么都没有
    let opened = match tokio::time::timeout(SHELL_SLOW, &mut rx).await {
        Ok(opened) => opened,
        Err(_) => {
            tracing::warn!(
                ms = SHELL_SLOW.as_millis() as u64,
                "系统打开文件夹 / 链接还没有返回，接着等"
            );
            rx.await
        }
    };
    opened
        .map_err(|e| AppError::msg(format!("后台任务失败：{e}")))?
}

#[tauri::command]
pub async fn open_url(app: AppHandle, url: String) -> AppResult<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(AppError::msg("只能打开网页链接"));
    }
    shell_open(app, move |app| app.opener().open_url(url, None::<&str>)).await
}

#[tauri::command]
pub async fn pick_directory(app: AppHandle) -> AppResult<Option<String>> {
    blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title("选择文件夹")
            .blocking_pick_folder();
        Ok(picked
            .and_then(|p| p.into_path().ok())
            .map(|p| p.display().to_string()))
    })
    .await
}

#[tauri::command]
pub async fn show_main(app: AppHandle, page: Option<String>) -> AppResult<()> {
    let ui = app.clone();
    app.run_on_main_thread(move || wm::show_main(&ui, page.as_deref()))?;
    Ok(())
}

/// 朗读（翻译面板的小喇叭）。返回错误 "unsupported" 时页面改用浏览器的语音合成
#[tauri::command]
pub async fn speak(app: AppHandle, text: String, lang: String) -> AppResult<()> {
    let sp = crate::state::state(&app)
        .settings
        .read()
        .translate
        .speech
        .clone();
    let options = crate::platform::SpeakOptions {
        rate: sp.rate,
        pitch: sp.pitch,
        voices: sp.voices,
    };
    crate::platform::speak(&text, &lang, &options)
}

#[tauri::command]
pub async fn speak_stop() -> AppResult<()> {
    crate::platform::stop_speaking();
    Ok(())
}

#[tauri::command]
pub async fn speak_status() -> AppResult<bool> {
    Ok(crate::platform::is_speaking())
}

/// 系统里装好的朗读声音（设置页选声音用）
#[tauri::command]
pub async fn speak_voices() -> AppResult<Vec<crate::platform::Voice>> {
    Ok(crate::platform::voices())
}

/// 前端要在截图遮罩关掉之后再提示一句（遮罩里的提示随遮罩一起没了）：走右下角的 toast。
#[tauri::command]
pub async fn toast_show(app: AppHandle, kind: String, message: String) -> AppResult<()> {
    let kind = match kind.as_str() {
        "error" => "error",
        "info" => "info",
        _ => "success",
    };
    wm::toast(&app, kind, message);
    Ok(())
}

/// 提示条上的按钮被点了。前端只传动作的枚举值，做什么由后端决定（见 `wm::ToastAction`）
#[tauri::command]
pub async fn toast_action_run(app: AppHandle, action: wm::ToastAction) -> AppResult<()> {
    wm::run_toast_action(&app, action)
}

/// 带按钮的提示条占的那一块（逻辑像素 [x, y, 宽, 高]，相对提示条窗口；null = 没有带按钮的了）。
/// 鼠标移进这一块时窗口才不穿透，按钮点得到
#[tauri::command]
pub async fn toast_hit_area(app: AppHandle, rect: Option<[f64; 4]>) -> AppResult<()> {
    wm::set_toast_hit_area(&app, rect);
    Ok(())
}

/// toast 全部消失后由前端调用：藏窗口（诊断模式下顺带恢复抓屏排除）。
/// 显示时走的是原生"显示但不激活"，隐藏也要走原生的，只调 Tauri 的 `hide()` 窗口会一直挂着。
#[tauri::command]
pub async fn toast_hide(app: AppHandle) -> AppResult<()> {
    // 带按钮的提示条都没了：停掉盯光标的线程，窗口恢复整个穿透
    wm::set_toast_hit_area(&app, None);
    if let Some(w) = tauri::Manager::get_webview_window(&app, wm::TOAST) {
        // 先排除再藏：藏起来的窗口在下一帧合成之前还可能被抓到
        wm::conceal_floating(&w);
        crate::platform::hide_window(&w);
    }
    Ok(())
}

/// 调用方窗口一次同时改位置和大小（逻辑像素）。划词面板展开 / 收起 AI 时用，
/// 让窗口一步到位，动画全在页面里做。
#[tauri::command]
pub async fn window_set_bounds(
    window: tauri::WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    backdrop: Option<BackdropRect>,
) -> AppResult<()> {
    let Some(b) = backdrop else {
        return crate::platform::set_bounds_logical(&window, x, y, width, height);
    };
    // 毛玻璃面板展开 / 收起：窗口挪动和背板范围在 UI 线程上一起改，系统合成时是同一帧
    let s = window.scale_factor()?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let w = window.clone();
    // 划词面板的背板跟着窗口一起伸缩（四周让出了透明边），得等窗口改完再摆，先摆好的会被窗口带着变大
    let bounds_first = window.label() == crate::translate::selection::WINDOW;
    window.run_on_main_thread(move || {
        if !bounds_first {
            crate::platform::set_backdrop_rect(&w, Some(b.physical(s)), 0);
        }
        let done = crate::platform::set_bounds_logical(&w, x, y, width, height);
        if bounds_first {
            crate::platform::set_backdrop_rect(&w, Some(b.physical(s)), 0);
        }
        let _ = tx.send(done);
    })?;
    rx.await
        .map_err(|_| crate::error::AppError::msg("窗口操作被取消"))?
}

/// 窗口里的一块（逻辑像素）。
#[derive(serde::Deserialize, Clone, Copy)]
pub struct BackdropRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl BackdropRect {
    fn physical(self, s: f64) -> (f32, f32, f32, f32) {
        (
            (self.x * s) as f32,
            (self.y * s) as f32,
            (self.width * s) as f32,
            (self.height * s) as f32,
        )
    }
}

/// 窗口只保留一块（逻辑像素）：外面不显示、点击穿透；`rect` 为空 = 整个窗口。
#[tauri::command]
pub async fn window_set_region(
    window: tauri::WebviewWindow,
    rect: Option<BackdropRect>,
) -> AppResult<()> {
    let s = window.scale_factor()?;
    let rect = rect.map(|r| {
        let (x, y, w, h) = r.physical(s);
        (
            x.round() as i32,
            y.round() as i32,
            w.round() as i32,
            h.round() as i32,
        )
    });
    // 在窗口所在的 UI 线程上改：异步线程上跨线程连着改两次（裁上、马上又放开），系统实际生效的先后不一定和
    // 调用顺序一样，最后可能停在"裁上"（剪贴板面板的筛选面板就这样偶尔出不来）
    let (tx, rx) = tokio::sync::oneshot::channel();
    let w = window.clone();
    window.run_on_main_thread(move || {
        crate::platform::set_rect_region(&w, rect);
        let _ = tx.send(());
    })?;
    rx.await
        .map_err(|_| crate::error::AppError::msg("窗口操作被取消"))
}

/// 毛玻璃背板只铺窗口里的一块，`ms` > 0 时动画过去（和页面同一条缓动曲线）；`rect` 为空 = 铺满窗口。
#[tauri::command]
pub async fn window_backdrop(
    window: tauri::WebviewWindow,
    rect: Option<BackdropRect>,
    ms: u32,
) -> AppResult<()> {
    let s = window.scale_factor()?;
    let w = window.clone();
    window.run_on_main_thread(move || {
        crate::platform::set_backdrop_rect(&w, rect.map(|r| r.physical(s)), ms);
    })?;
    Ok(())
}

/// 毛玻璃背板整体淡入 / 淡出（面板出场、收起时和页面的动画一起走）。没挂背板什么都不做。
#[tauri::command]
pub async fn window_backdrop_fade(
    window: tauri::WebviewWindow,
    visible: bool,
    ms: u32,
) -> AppResult<()> {
    let w = window.clone();
    window.run_on_main_thread(move || crate::platform::fade_backdrop(&w, visible, ms))?;
    Ok(())
}

/// 页面已经换成实心底、画完了一帧（截图前，见 `wm::GlassSnapshot`）
#[tauri::command]
pub async fn window_glass_snapshot_ready(window: tauri::WebviewWindow) -> AppResult<()> {
    crate::wm::glass_snapshot_ready(window.label());
    Ok(())
}

/// 窗口的位置和所在屏的可用区域（逻辑像素）。null = 页面自己读 `window.screenX` 那一套就行。
#[tauri::command]
pub async fn window_placement(
    window: tauri::WebviewWindow,
) -> AppResult<Option<crate::platform::WindowPlacement>> {
    Ok(crate::platform::window_placement(&window))
}

/// 让某个浮层（截图遮罩、划词面板……）当键盘焦点窗口。页面别用 `setFocus()`：它会激活整个应用，
/// 主窗口开着的话也会跟着跑到最前面；浮层是不激活应用的面板，这里只让它自己拿焦点。
#[tauri::command]
pub async fn window_take_focus(app: AppHandle, label: String) -> AppResult<()> {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window(&label) {
        if w.is_visible().unwrap_or(false) {
            crate::platform::take_focus(&w)?;
        }
    }
    Ok(())
}

/// 鼠标已经按在窗口边上：跟着鼠标改大小。返回 false = 页面改用 Tauri 的 `startResizeDragging`。
#[tauri::command]
pub async fn window_start_resize(
    window: tauri::WebviewWindow,
    direction: String,
    min_width: f64,
    min_height: f64,
    top_inset: f64,
) -> AppResult<bool> {
    Ok(crate::platform::start_resize_drag(
        &window,
        &direction,
        (min_width, min_height),
        top_inset,
    ))
}

/// 页面加载好了（`src/main.tsx` 渲染完调一次）：按需创建的窗口等到这一下才显示，见 lifecycle.rs。
#[tauri::command]
pub fn window_ready(window: tauri::WebviewWindow) {
    crate::lifecycle::mark_ready(window.label());
}

/// 页面回应"在吗"（见 web_watch.rs）
#[tauri::command]
pub async fn web_pong(window: tauri::WebviewWindow) {
    crate::web_watch::pong(window.label());
}

/// 界面实际用的语言（设置是「跟随系统」时由这里按系统语言定，前后端用同一个结果）。
#[tauri::command]
pub async fn ui_language(app: AppHandle) -> AppResult<&'static str> {
    Ok(crate::i18n::resolve(
        &state(&app).settings.read().general.language,
    ))
}

/// 要用户手动授予的系统权限（macOS 的屏幕录制、辅助功能）。别的平台两项都是 null。
#[tauri::command]
pub async fn permissions_status() -> AppResult<crate::platform::Permissions> {
    Ok(crate::platform::permissions())
}

/// 弹系统的授权引导并打开对应的系统设置页。
#[tauri::command]
pub async fn permission_request(which: crate::platform::Permission) -> AppResult<()> {
    crate::platform::request_permission(which);
    Ok(())
}

#[tauri::command]
pub async fn quit_app(app: AppHandle) -> AppResult<()> {
    crate::quit(&app);
    Ok(())
}

/// 前端异常写进 Rust 日志。截图遮罩是隐藏窗口且没有 devtools，是全项目最深的调试
/// 盲区，里面的异常在界面上完全不可见，只表现为"按 F1 没反应"。
#[tauri::command]
pub fn report_error(window: tauri::Window, scope: String, message: String) {
    // 页面里一个渲染循环出错就可能每帧报一次：每秒最多记这么多条，多出来的只计数，下一秒补一句
    const PER_SEC: u32 = 5;
    /// 单条最多记多少字（带整段组件栈的报错能有几十 KB）
    const MAX_CHARS: usize = 4000;
    static WINDOW: parking_lot::Mutex<Option<(std::time::Instant, u32, u32)>> =
        parking_lot::Mutex::new(None);
    {
        let mut w = WINDOW.lock();
        let now = std::time::Instant::now();
        let (start, count, dropped) = w.get_or_insert((now, 0, 0));
        if now.duration_since(*start) >= std::time::Duration::from_secs(1) {
            if *dropped > 0 {
                tracing::warn!(dropped = *dropped, "前端错误太多，上一秒有一些没记");
            }
            *start = now;
            *count = 0;
            *dropped = 0;
        }
        if *count >= PER_SEC {
            *dropped += 1;
            return;
        }
        *count += 1;
    }
    let scope: String = scope.chars().take(100).collect();
    let message = match message.char_indices().nth(MAX_CHARS) {
        Some((cut, _)) => format!("{}…（截断，原长 {} 字节）", &message[..cut], message.len()),
        None => message,
    };
    tracing::error!(window = window.label(), %scope, "前端错误：{message}");
}

/// 调用方窗口现在是不是前台窗口（剪贴板面板关掉右键菜单后用它判断要不要收起）。
#[tauri::command]
pub async fn window_is_foreground(window: tauri::WebviewWindow) -> AppResult<bool> {
    Ok(crate::platform::window_is_foreground(&window))
}

/// 给 AI 工具用的 MCP 服务的状态（设置页显示地址、令牌、配置示例）。
#[tauri::command]
pub async fn mcp_status(app: AppHandle) -> AppResult<crate::mcp::McpStatus> {
    Ok(crate::mcp::status(&app))
}

/// 换一个 MCP 令牌（之前配好的、填了令牌的客户端要重新配置）。
#[tauri::command]
pub async fn mcp_regenerate_token(app: AppHandle) -> AppResult<crate::mcp::McpStatus> {
    crate::mcp::regenerate_token(&app);
    Ok(crate::mcp::status(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_folder_clicks_are_ignored_until_the_first_returns() {
        let t = Instant::now();
        let mut list = Vec::new();
        assert!(claim_opening(&mut list, "save", t));
        // 还没返回：同一个文件夹不再开，别的不受影响
        assert!(!claim_opening(&mut list, "save", t + Duration::from_secs(5)));
        assert!(claim_opening(&mut list, "logs", t + Duration::from_secs(5)));
        // 一直不返回：过了时限允许再试
        assert!(claim_opening(&mut list, "save", t + OPENING_GIVE_UP));
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn import_keeps_local_items() {
        let mut local = Settings::default();
        local.general.onboarded = true;
        local.sync.device_name = "本机".into();
        local.capture.save_directory = Some("/local/dir".into());
        let text = r#"{"general":{"language":"en-US","onboarded":false},"sync":{"deviceName":"别的电脑"},"capture":{"saveDirectory":"/other"}}"#;
        let next = parse_imported(text, &local).ok();
        let next = next.as_ref();
        assert_eq!(next.map(|s| s.general.language.as_str()), Some("en-US"));
        assert_eq!(next.map(|s| s.general.onboarded), Some(true));
        assert_eq!(next.map(|s| s.sync.device_name.as_str()), Some("本机"));
        assert_eq!(next.and_then(|s| s.capture.save_directory.as_deref()), Some("/local/dir"));
    }

    /// 0.3.5 导出来的文件导得进来；现在导出的再导回来，一项不差
    #[test]
    fn exports_from_the_old_and_the_current_version_import() {
        let local = Settings::default().sanitized();
        let old = parse_imported(include_str!("../testdata/settings-0.3.5.json"), &local).ok().unwrap();
        // 应用时走的是保存设置那条路，先校正一遍
        let old = old.sanitized();
        assert_eq!(old.hotkeys.capture, "Super+Shift+X");
        assert_eq!(old.ai.providers.len(), 3);
        assert_eq!(old.storage.max_total_gb, 0, "旧文件里没有上限，不能变成 10 GB");
        assert!(old.capture.toolbar_actions.iter().any(|a| a == "collage"));

        let text = serde_json::to_string_pretty(&old).unwrap();
        assert_eq!(parse_imported(&text, &old).ok().unwrap().sanitized(), old);
    }

    #[test]
    fn import_rejects_other_files() {
        let local = Settings::default();
        assert!(parse_imported("not json", &local).is_err());
        assert!(parse_imported(r#"{"name":"pkg","version":"1.0.0"}"#, &local).is_err());
        assert!(parse_imported(r#"[1,2]"#, &local).is_err());
        // 认得的分组里类型不对：报错，不悄悄换成默认值
        assert!(parse_imported(r#"{"general":{"autoStart":"yes"}}"#, &local).is_err());
    }
}
