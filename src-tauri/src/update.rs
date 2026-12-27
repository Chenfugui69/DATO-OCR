//! 检查更新、下载、校验、换成新版本。
//!
//! - 两个渠道：国内（Gitee）、国外（GitHub）。按选的渠道先试，连不上再试另一个
//! - 更新清单是 Tauri updater 兼容的 JSON，多带一个 `changes`（新增 / 修复 / 改进），给设置页的更新简介用
//! - 安装包下载完先用 minisign 公钥验签（私钥只在发版的电脑上，见 `scripts/release.mjs`），
//!   签名里的可信注释带着文件名、文件名里有版本号，对不上就拒绝（防止有人把旧版的安装包配上新版本号骗你"降级"）
//! - 自动检查：启动 30 秒后一次，之后每 6 小时一次（没查成就半小时后再试），可在设置里关掉；手动检查随时可以
//! - 自动更新（默认关）：发现新版本就在后台下载好，**绝不自己重启**
//!
//! 走到哪一步由 [`flow`] 管（纯状态），下载在 [`download`]，换文件和重开在 [`apply`]：
//! 下好之后停在「重启更新」，只有用户点了才往下走。
//!
//! 联网走 `net::client`，跟着设置里的代理走（国内用户常开代理，GitHub 也常要代理）。
//!
//! 锁：状态只有一把 [`UpdateService::flow`]，拿着它不发事件、不读设置、不碰磁盘。

mod apply;
mod download;
mod flow;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread::Thread;
use std::time::{Duration, Instant};

use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::watch;

use crate::commands::update::UserRestart;
use crate::error::{AppError, AppResult};
use crate::settings::UpdateSettings;
use crate::state::state;
use crate::storage::now_ms;
use crate::webview_env::UpdateBlock;
use crate::{events, net, webview_env, wm};

use download::{Cancel, Request, Staged, Stop};
use flow::{Flow, Job, Phase, Switches, Target};

/// 发版签名的公钥（`tauri signer generate` 生成，minisign 格式再 base64）。
/// 换钥匙的话，已经装着旧版的用户就验不过新版了，只能手动下载一次——别随便换。
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI5QTk0MjAzODkyN0FCM0UKUldRK3F5ZUpBMEtwdVRhYVJjcU01ZnBjQng5ZnlrUFM0dHF6clhoM2xjN1NjVG4zSldQWVdwYUUK";

/// 国内渠道：Gitee 仓库里的清单，安装包在 Gitee 的发行版里
const CN_MANIFEST: &str = "https://gitee.com/Chenfugui69/DATO-OCR/raw/main/update/latest-cn.json";
/// 国外渠道：GitHub 仓库里的清单，安装包在 GitHub Releases 里
const GLOBAL_MANIFEST: &str =
    "https://raw.githubusercontent.com/Chenfugui69/DATO-OCR/main/update/latest.json";

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
/// 多久醒一次看看有没有该做的（该检查了、该自动下载了）。按墙上时间比，电脑睡过去的也算
const TICK: Duration = Duration::from_secs(60);
/// 下载进度最快多久报一次
const PROGRESS_GAP: Duration = Duration::from_millis(200);

/// 数据库 kv：发现新版本提示过的版本（每个版本只提示一次）
const KV_NOTIFIED: &str = "update.notified";
/// 数据库 kv：「已经下载好」提示过的版本
const KV_READY_NOTIFIED: &str = "update.readyNotified";
/// 数据库 kv：正在换成哪个版本。下次启动靠它知道换成了没有
const KV_APPLYING: &str = "update.applying";

fn platform_key() -> &'static str {
    // 绿色版用自己的包（zip）：安装包会另装一份到别处
    if cfg!(all(windows, target_arch = "x86_64")) && crate::paths::portable_dir().is_some() {
        "windows-x86_64-portable"
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        "windows-aarch64"
    } else if cfg!(windows) {
        "windows-x86_64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "darwin-aarch64"
    } else if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    }
}

/// 测试开关 `CHENOCR_TEST_UPDATE_URL=http://127.0.0.1:端口/latest.json`：只查这一个地址（允许 http）。
fn test_url() -> Option<String> {
    std::env::var("CHENOCR_TEST_UPDATE_URL")
        .ok()
        .filter(|u| !u.is_empty())
}

/// 验签用的公钥。调试版可以用 `CHENOCR_TEST_UPDATE_PUBKEY`（`tauri signer generate` 生成的 .pub 内容）换成测试钥匙，
/// 不用发版私钥也能把"下载 → 验签 → 安装"整个走一遍；正式版里没有这个入口，只认内置的公钥。
fn pubkey() -> String {
    if cfg!(debug_assertions) {
        if let Ok(key) = std::env::var("CHENOCR_TEST_UPDATE_PUBKEY") {
            if !key.trim().is_empty() {
                return key.trim().to_string();
            }
        }
    }
    PUBKEY.to_string()
}

/// 测试开关 `CHENOCR_TEST_UPDATE_NO_INSTALL=1`：下载、验签、点「重启更新」都照走，但不换文件、不退出。
fn test_no_install() -> bool {
    std::env::var("CHENOCR_TEST_UPDATE_NO_INSTALL").is_ok_and(|v| v == "1")
}

pub fn endpoints(channel: &str) -> Vec<String> {
    if let Some(url) = test_url() {
        return vec![url];
    }
    let (first, second) = if channel == "global" {
        (GLOBAL_MANIFEST, CN_MANIFEST)
    } else {
        (CN_MANIFEST, GLOBAL_MANIFEST)
    };
    vec![first.to_string(), second.to_string()]
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Changes {
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub fixed: Vec<String>,
    #[serde(default)]
    pub improved: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Platform {
    pub url: String,
    pub signature: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// 更新清单。字段名和 Tauri updater 的静态 JSON 一致，以后换官方插件也能直接用。
#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub changes: Changes,
    /// 英文界面用的简介（可选）
    #[serde(default, rename = "changesEn")]
    pub changes_en: Option<Changes>,
    pub platforms: std::collections::HashMap<String, Platform>,
}

impl Manifest {
    /// 这份清单里给这台电脑的新版本；没有更新的、或者没有这个平台的包就是 None
    fn newer(self, current: &str, platform: &str, source: &str) -> Option<Target> {
        if !is_newer(&self.version, current) {
            return None;
        }
        let package = self.platforms.get(platform).cloned()?;
        Some(Target {
            info: UpdateInfo {
                version: self.version.trim().trim_start_matches('v').to_string(),
                date: self.pub_date,
                changes: self.changes,
                changes_en: self.changes_en,
                notes: self.notes,
                size: package.size,
            },
            package,
            source: source.to_string(),
        })
    }
}

/// 设置页显示的更新简介。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateInfo {
    pub version: String,
    pub date: Option<String>,
    pub changes: Changes,
    pub changes_en: Option<Changes>,
    pub notes: Option<String>,
    pub size: Option<u64>,
}

/// 给界面的状态。侧栏那一行、设置页都照它画
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current: String,
    pub checking: bool,
    pub last_check: Option<i64>,
    /// 「检查」出的错
    pub error: Option<String>,
    pub available: Option<UpdateInfo>,
    pub phase: Phase,
    /// 下载进度 0–1（不知道总大小时为 None）
    pub progress: Option<f32>,
    /// 「下载 / 换成新版本」出的错
    pub download_error: Option<String>,
    /// 这次下载是用户点的，不是自动更新起的
    pub by_user: bool,
    /// 有值 = 这份程序不能自己换新，只能手动下载
    pub manual_reason: Option<String>,
    /// 侧栏那一行显示不显示
    pub sidebar: bool,
}

#[derive(Default)]
pub struct UpdateService {
    flow: Mutex<Flow>,
    /// 现在算数的那个下载任务的代次；旧任务看到它变大就停
    epoch: watch::Sender<u64>,
    /// 更新目录同一时间只让一个人动。取消后马上再点下载时，新任务要等旧的收完尾，不然两个一起写同一个文件
    dir: tokio::sync::Mutex<()>,
    /// 发状态的先后。见 [`emit`]
    emitting: Mutex<()>,
}

/// 改状态，改完告诉界面（锁先放掉）
fn with<R>(app: &AppHandle, f: impl FnOnce(&mut Flow) -> R) -> R {
    let st = state(app);
    let svc = &st.update;
    let (out, epoch) = {
        let mut flow = svc.flow.lock();
        let out = f(&mut flow);
        (out, flow.epoch())
    };
    svc.epoch.send_if_modified(|now| {
        let newer = epoch > *now;
        if newer {
            *now = epoch;
        }
        newer
    });
    emit(app);
    out
}

/// 更新这一节的设置，和离线模式开着没有
fn switches(app: &AppHandle) -> (UpdateSettings, bool) {
    let st = state(app);
    let s = st.settings.read();
    (s.update.clone(), s.general.offline_mode)
}

/// 读状态和发出去要排着队一起做：两条线程各改各的时，读得早、发得晚的那条会用旧状态盖掉新的，
/// 界面就停在「正在下载 42%」上了
fn emit(app: &AppHandle) {
    let st = state(app);
    let _turn = st.update.emitting.lock();
    let _ = app.emit(events::UPDATE_STATUS, status(app));
}

pub fn current_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

pub fn status(app: &AppHandle) -> UpdateStatus {
    let (settings, _) = switches(app);
    let flow = state(app).update.flow.lock().clone();
    flow.status(current_version(app), &settings)
}

/// `remote` 比 `current` 新才算更新。版本号解析不了的一律不算。
pub fn is_newer(remote: &str, current: &str) -> bool {
    match (
        semver::Version::parse(remote.trim().trim_start_matches('v')),
        semver::Version::parse(current.trim().trim_start_matches('v')),
    ) {
        (Ok(r), Ok(c)) => r > c,
        _ => false,
    }
}

/// 更新目录：放下载的包。放在系统的缓存目录，不放用户的数据目录——那个能搬到 exFAT 盘上，
/// macOS 在那种盘上解包会多出 `._` 文件，签名就验不过了
fn work_dir(app: &AppHandle) -> AppResult<PathBuf> {
    if std::env::var_os("CHENOCR_TEST_DATA_DIR").is_some() {
        return Ok(state(app).paths.root().join("update"));
    }
    if let Some(dir) = crate::paths::portable_dir() {
        return Ok(dir.join(crate::paths::PORTABLE_DATA).join("update"));
    }
    // Windows 上它和 WebView2 的 EBWebView 同级：只能动自己这个子目录
    Ok(app.path().app_cache_dir()?.join("update"))
}

// ───────────────────────── 定时 ─────────────────────────

/// 定时的那条线程，设置改了用它叫醒（见 `settings_changed`）
static CLOCK: OnceLock<Thread> = OnceLock::new();

pub fn start(app: &AppHandle) {
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let _ = CLOCK.set(std::thread::current());
            restore(&app);
            // 测试时不用等半分钟
            let (delay, tick) = if test_url().is_some() {
                (Duration::from_secs(3), Duration::from_secs(2))
            } else {
                (FIRST_CHECK_DELAY, TICK)
            };
            std::thread::sleep(delay);
            loop {
                on_tick(&app);
                let (settings, offline) = switches(&app);
                if test_url().is_some() || (settings.auto_check && !offline) {
                    std::thread::park_timeout(tick);
                } else {
                    // 关了自动检查、开着离线模式：没有到点要做的事，不用每分钟醒一次，一直睡到设置改了
                    std::thread::park();
                }
            }
        });
    if let Err(err) = spawned {
        tracing::error!("起不了检查更新的线程：{err}");
    }
}

fn on_tick(app: &AppHandle) {
    let (settings, offline) = switches(app);
    let now = now_ms();
    let due = state(app).update.flow.lock().check_due(now);
    if settings.auto_check && !offline && due {
        // 检查只拿一个小 JSON，在这条线程上等没关系；下载不行，堵住了就取消不了
        let _ = tauri::async_runtime::block_on(check(app, false));
    }
    if settings.auto_check && settings.auto_download && !offline {
        let recording = webview_env::is_recording(app);
        let flow = state(app).update.flow.lock().clone();
        let auto = flow.auto_due(
            now_ms(),
            Switches {
                auto_download: true,
                offline: false,
                skipped: flow.version() == Some(settings.skipped_version.as_str()),
                recording,
            },
        );
        if auto {
            if let Err(err) = download(app, false) {
                tracing::warn!("自动下载更新没开始：{err}");
            }
        }
    }
    #[cfg(debug_assertions)]
    test_auto_restart(app);
}

/// 测试开关 `CHENOCR_TEST_UPDATE_AUTO_INSTALL=1`（只在调试版里、`CHENOCR_TEST_UPDATE_URL` 也设了时有效）：
/// 查到更新就下载、下完就换，不用点界面，好把"下载 → 验签 → 替换 → 重开"整个自动走一遍。正式版里没有这段代码
#[cfg(debug_assertions)]
fn test_auto_restart(app: &AppHandle) {
    if test_url().is_none() || std::env::var("CHENOCR_TEST_UPDATE_AUTO_INSTALL").as_deref() != Ok("1") {
        return;
    }
    let phase = state(app).update.flow.lock().phase();
    let result = match phase {
        Phase::Available => download(app, true),
        Phase::Ready => tauri::async_runtime::block_on(restart(app, UserRestart::for_test(), false)).map(|_| ()),
        _ => Ok(()),
    };
    if let Err(err) = result {
        tracing::warn!("测试自动更新失败：{err}");
    }
}

/// 启动时接上上次的：上次换成了没有、下好的包还在不在。在更新线程上跑（验签要读完整个包）
fn restore(app: &AppHandle) {
    let current = current_version(app);
    let st = state(app);
    let applying = st.db.kv_get(KV_APPLYING).ok().flatten().filter(|v| !v.is_empty());
    if applying.is_some() {
        let _ = st.db.kv_set(KV_APPLYING, "");
    }
    // 上次点了重启更新，起来的还是旧版：没装成功
    let failed = applying.as_deref().is_some_and(|v| is_newer(v, &current));
    if let Some(version) = applying.filter(|_| !failed) {
        tracing::info!(version, "已经换成新版本");
        // 等主窗口先出来再提示
        let ui = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            wm::toast(&ui, "success", format!("已更新到 {version}"));
        });
    } else if failed {
        tracing::warn!(current, "上次没换成新版本");
    }

    // 自己换不了的（开发版、本机编译的测试版、没拖进「应用程序」）用不上下好的包。也别清：
    // 更新目录是按包标识分的，里面可能是装着的那份正式版下好、等着用户点的
    if apply::manual_reason().is_some() {
        return;
    }
    let Ok(dir) = work_dir(app) else { return };
    let turn = st.update.dir.blocking_lock();
    match download::load_staged(&dir, &current, &pubkey()) {
        Some((staged, file)) => {
            download::clear(&dir, Some(&staged.version));
            tracing::info!(version = %staged.version, "上次下好的更新还在，等用户点重启更新");
            let error = failed.then(|| "上次没有装成功，再点一次试试".to_string());
            let target = Target {
                package: Platform {
                    url: staged.url,
                    signature: staged.signature,
                    size: Some(staged.size),
                },
                info: staged.info,
                source: staged.source,
            };
            with(app, |f| f.restore(target, file, error));
        }
        // 下了一半就退出的留着，下次接着下；别的都是用不上的
        None => download::clear(&dir, download::unfinished(&dir, &current).as_deref()),
    }
    drop(turn);
    // 以前的版本把安装包放在系统临时目录里。测试实例不碰
    if std::env::var_os("CHENOCR_TEST_DATA_DIR").is_none() {
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("DATO-OCR-update"));
    }
}

/// 设置改了（更新这一节，或者离线模式）：该停的下载停掉，侧栏那一行按新的开关重算
pub fn settings_changed(app: &AppHandle) {
    let (settings, offline) = switches(app);
    with(app, |f| {
        if offline {
            f.go_offline();
        } else if !(settings.auto_check && settings.auto_download) {
            f.cancel_auto();
        }
    });
    // 刚打开自动检查、关掉离线模式：定时的线程可能正睡着，叫它起来看一眼
    if let Some(clock) = CLOCK.get() {
        clock.unpark();
    }
}

// ───────────────────────── 检查 ─────────────────────────

async fn fetch_manifest(client: &reqwest::Client, url: &str) -> AppResult<Manifest> {
    let res = client
        .get(url)
        .header("Cache-Control", "no-cache")
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(AppError::Network(format!("HTTP {}", res.status().as_u16())));
    }
    let text = res.text().await?;
    serde_json::from_str(&text).map_err(|e| AppError::msg(format!("更新信息格式不对：{e}")))
}

/// 依次读几个渠道的清单，读到第一份为止。一份都没读到就把各自的原因都带回来
async fn first_manifest(client: &reqwest::Client, urls: &[String]) -> Result<(String, Manifest), Vec<AppError>> {
    let mut errors = Vec::new();
    for url in urls {
        match fetch_manifest(client, url).await {
            Ok(manifest) => return Ok((url.clone(), manifest)),
            Err(err) => {
                tracing::info!(url, "检查更新失败：{err}");
                errors.push(err);
            }
        }
    }
    Err(errors)
}

/// 查一次。`manual` = 用户点了"检查更新"：不弹提示（设置页上直接显示结果）。
pub async fn check(app: &AppHandle, manual: bool) -> AppResult<UpdateStatus> {
    let (settings, offline) = switches(app);
    if offline {
        return Err(AppError::Offline("已开启离线模式，不能检查更新"));
    }
    if !with(app, Flow::check_begin) {
        return Ok(status(app));
    }
    let client = net::client(app, net::Purpose::Update);
    let response = net::while_online(app, async {
        Ok(first_manifest(&client, &endpoints(&settings.channel)).await)
    }).await;
    let (source, manifest) = match response.unwrap_or_else(|e| Err(vec![e])) {
        Ok(found) => found,
        // 查到一半用户打开了离线模式：不是没查成，关掉离线后照常再查，也不留一句过时的红字
        Err(errors) if errors.iter().any(|e| matches!(e, AppError::Offline(_))) => {
            with(app, Flow::check_dropped);
            return Ok(status(app));
        }
        Err(errors) => {
            let message = check_error(&errors);
            with(app, |f| f.check_failed(message, now_ms()));
            return Ok(status(app));
        }
    };
    let latest = manifest.newer(&current_version(app), platform_key(), &source);
    // 能不能自己换要看磁盘，在锁外面先算好
    let manual_reason = latest.as_ref().and_then(|_| apply::manual_reason());
    let (discard, waiting) = with(app, |f| {
        if latest.is_some() {
            f.set_manual_reason(manual_reason);
        }
        let discard = f.checked(&source, latest, now_ms());
        let waiting = (f.phase() == Phase::Available).then(|| (f.version().unwrap_or_default().to_string(), f.is_manual()));
        (discard, waiting)
    });
    if discard {
        discard_files(app);
    }
    if let Some((version, by_hand)) = waiting {
        tracing::info!(version, "有新版本");
        let auto = state(app).settings.read().update.auto_download;
        // 开着自动更新的先不说，下好了再提示一次；自己换不了的除外，那种不会去下
        if !manual && (!auto || by_hand) {
            notify_once(
                app,
                KV_NOTIFIED,
                &version,
                format!("DATO OCR 有新版本 {version}，可以在「设置 → 更新和关于」里查看"),
            );
        }
    }
    Ok(status(app))
}

/// 两个渠道都没查成时说哪个的原因：连不上比"服务器上没有"更说明问题
fn check_error(errors: &[AppError]) -> String {
    let missing = |e: &&AppError| matches!(e, AppError::Network(m) if m.contains("HTTP 404"));
    let err = errors.iter().find(|e| !missing(e)).or_else(|| errors.first());
    match err {
        None => "没有可用的更新地址".into(),
        Some(AppError::Network(m)) if m.contains("HTTP 404") => "更新服务器上还没有发布信息".into(),
        Some(AppError::Network(_)) => {
            "连不上更新服务器，检查一下网络或代理，或者换个更新渠道".into()
        }
        Some(other) => other.to_string(),
    }
}

/// 右下角轻提示，每个版本只提示一次（用户选了"不显示更新提示"的不提示）。
/// 主窗口平时关着，只靠侧栏那一行的话很多人看不到
fn notify_once(app: &AppHandle, key: &str, version: &str, message: String) {
    let st = state(app);
    if st.settings.read().update.skipped_version == version {
        return;
    }
    if st.db.kv_get(key).ok().flatten().as_deref() == Some(version) {
        return;
    }
    let _ = st.db.kv_set(key, version);
    wm::toast_action(app, "info", message, wm::ToastAction::OpenUpdate);
}

/// "不显示更新提示"：这个版本不再提示，有更新的版本时再提示。正在下的停掉，下好的删掉
pub fn skip(app: &AppHandle, version: &str) -> AppResult<()> {
    let skipped = version.to_string();
    crate::commands::system::update_settings_with(app, move |s| {
        s.update.skipped_version = skipped;
    })?;
    if with(app, |f| f.skip(version)) {
        discard_files(app);
    }
    Ok(())
}

/// 清掉磁盘上不要的包。等正在收尾的任务停下来再清；轮到它时用户可能又点了下载，
/// 所以要留哪个版本到那时候才看，不然会把刚下好的删掉
fn discard_files(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(dir) = work_dir(&app) else { return };
        let st = state(&app);
        let _turn = st.update.dir.lock().await;
        let keep = st.update.flow.lock().using().map(str::to_string);
        let _ = tauri::async_runtime::spawn_blocking(move || download::clear(&dir, keep.as_deref())).await;
    });
}

// ───────────────────────── 下载 ─────────────────────────

/// 开始下载，马上返回。重复点无害：正在下的接着下，下好了的不动
pub fn download(app: &AppHandle, by_user: bool) -> AppResult<()> {
    let (settings, offline) = switches(app);
    if offline {
        return Err(AppError::Offline("已开启离线模式，不能下载更新"));
    }
    let st = state(app);
    let (version, manual) = {
        let flow = st.update.flow.lock();
        (
            flow.version().map(str::to_string),
            flow.manual_reason().map(str::to_string),
        )
    };
    let Some(version) = version else {
        return Err(AppError::msg("没有可安装的更新，先检查一下更新"));
    };
    if let Some(reason) = manual {
        return Err(AppError::msg(reason));
    }
    if by_user && settings.skipped_version == version {
        // 说过不提示的版本，又自己来下：当然要显示进度和「重启更新」
        crate::commands::system::update_settings_with(app, |s| s.update.skipped_version.clear())?;
    }
    if let Some(job) = with(app, |f| f.download_begin(by_user)) {
        tracing::info!(version = %job.target.info.version, by_user, "开始下载更新");
        // 下载不拿 `webview_env` 的"手上有活"：能续传，不该挡着界面坏了时的自救重启
        tauri::async_runtime::spawn(run_download(app.clone(), job));
    }
    Ok(())
}

/// 取消下载。下了一半的留着，下次接着下
pub fn cancel(app: &AppHandle) {
    if with(app, Flow::cancel) {
        tracing::info!("用户取消了更新的下载");
    }
}

async fn run_download(app: AppHandle, job: Job) {
    let st = state(&app);
    let svc = &st.update;
    let mut cancel = Cancel::new(svc.epoch.subscribe(), job.epoch);
    let result = {
        let _turn = svc.dir.lock().await;
        fetch_any(&app, &job, &mut cancel).await
    };
    let version = &job.target.info.version;
    match result {
        Ok(file) => {
            if with(&app, |f| f.download_done(job.epoch, file)) {
                tracing::info!(version, "更新已下载好并通过验签，等用户点重启更新");
                notify_ready(&app, version);
            }
        }
        Err(Stop::Cancelled) => tracing::info!(version, "更新的下载停了"),
        Err(Stop::Unreachable(err) | Stop::Failed(err)) => {
            tracing::warn!(version, "更新没下载成：{}", err.for_log());
            with(&app, |f| f.download_failed(job.epoch, err.to_string(), now_ms()));
        }
    }
}

/// 从清单给的地址下；怎么都下不动就看另一个渠道有没有同一个版本，换那边的地址再来一轮
async fn fetch_any(app: &AppHandle, job: &Job, cancel: &mut Cancel) -> Result<PathBuf, Stop> {
    let dir = work_dir(app).map_err(Stop::Failed)?;
    let target = &job.target;
    let version = target.info.version.as_str();
    let mut shown = Throttle::default();
    let mut on_progress = |progress: Option<f32>| {
        if shown.pass(progress, Instant::now()) {
            with(app, |f| f.download_progress(job.epoch, progress));
        }
    };
    let elsewhere = async {
        let client = net::client(app, net::Purpose::Update);
        let urls = endpoints(&switches(app).0.channel);
        same_version_elsewhere(&client, &urls, target).await
    };
    let (file, package) = download::fetch_first(
        &net::client(app, net::Purpose::Download),
        &dir,
        &Request {
            version,
            package: &target.package,
            pubkey: &pubkey(),
            waits: &download::WAITS,
        },
        elsewhere,
        cancel,
        &mut on_progress,
    )
    .await?;
    // 记下来，重开软件后还认得
    let staged = Staged {
        version: version.to_string(),
        file: download::package_name(version),
        size: std::fs::metadata(&file).map_or(0, |m| m.len()),
        url: package.url,
        signature: package.signature,
        info: target.info.clone(),
        source: target.source.clone(),
    };
    if let Err(err) = download::save_staged(&dir, &staged) {
        // 记不下来不影响这次用，只是重开后要重下
        tracing::warn!("记不下已经下好的更新：{err}");
    }
    Ok(file)
}

/// 别的渠道里同一个版本的包（地址一样的不算）
async fn same_version_elsewhere(client: &reqwest::Client, urls: &[String], target: &Target) -> Vec<Platform> {
    let mut found = Vec::new();
    for url in urls.iter().filter(|u| **u != target.source) {
        let Ok(manifest) = fetch_manifest(client, url).await else {
            continue;
        };
        let same = manifest.version.trim().trim_start_matches('v') == target.info.version;
        if let Some(package) = manifest.platforms.get(platform_key()).filter(|p| same && p.url != target.package.url) {
            found.push(package.clone());
        }
    }
    found
}

/// 进度只在整数百分比变了、离上次又过了一会儿时才报：一个包几千块数据，块块都报会把界面淹了
#[derive(Default)]
struct Throttle {
    last: Option<(Option<u32>, Instant)>,
}

impl Throttle {
    fn pass(&mut self, progress: Option<f32>, now: Instant) -> bool {
        let percent = progress.map(|p| (p * 100.0) as u32);
        let pass = self.last.is_none_or(|(shown, at)| {
            shown != percent && (now.duration_since(at) >= PROGRESS_GAP || percent == Some(100))
        });
        if pass {
            self.last = Some((percent, now));
        }
        pass
    }
}

/// 下好了：主窗口开着、又是用户自己点的，他看得到侧栏变成「重启更新」，不用再弹
fn notify_ready(app: &AppHandle, version: &str) {
    let by_user = status(app).by_user;
    let watching = app
        .get_webview_window(wm::MAIN)
        .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false));
    if by_user && watching {
        return;
    }
    notify_once(
        app,
        KV_READY_NOTIFIED,
        version,
        format!("DATO OCR {version} 已经下载好，在主窗口左侧点「重启更新」就能换上"),
    );
}

// ───────────────────────── 重启更新 ─────────────────────────

/// 用户点了「重启更新」，见 [`apply::run`]
pub async fn restart(app: &AppHandle, by: UserRestart, force: bool) -> AppResult<Option<UpdateBlock>> {
    apply::run(app, by, force).await
}

// ───────────────────────── 验签 ─────────────────────────

/// 签名可信注释里的文件名要带着这个版本号（`DATO-OCR_0.3.1_x64-setup.exe`）。
fn signed_for_version(trusted_comment: &str, version: &str) -> bool {
    trusted_comment
        .split('\t')
        .find_map(|part| part.strip_prefix("file:"))
        .is_some_and(|file| file.contains(&format!("_{version}_")))
}

/// 验一个下载好的包：是发版私钥签的、一个字节没改过、签的就是这个版本
fn verify(file: &Path, pubkey: &str, signature_b64: &str, version: &str) -> AppResult<()> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let decode = |s: &str| -> AppResult<String> {
        let bytes = b64
            .decode(s.trim())
            .map_err(|_| AppError::msg("签名格式不对"))?;
        String::from_utf8(bytes).map_err(|_| AppError::msg("签名格式不对"))
    };
    let pk = minisign_verify::PublicKey::decode(&decode(pubkey)?)
        .map_err(|e| AppError::msg(format!("公钥无效：{e}")))?;
    let sig = minisign_verify::Signature::decode(&decode(signature_b64)?)
        .map_err(|e| AppError::msg(format!("签名无效：{e}")))?;
    let bad = |_| AppError::msg("安装包签名校验失败，已停止更新（文件可能被改过）");
    let mut verifier = pk.verify_stream(&sig).map_err(bad)?;
    download::read_chunks(file, |chunk| verifier.update(chunk))?;
    verifier.finalize().map_err(bad)?;
    if !signed_for_version(sig.trusted_comment(), version) {
        return Err(AppError::msg("安装包和版本号对不上，已停止更新"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "update/update_tests.rs"]
mod tests;
