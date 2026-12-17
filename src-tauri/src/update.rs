//! 检查更新、下载、校验、安装。
//!
//! - 两个渠道：国内（Gitee）、国外（GitHub）。按选的渠道先试，连不上再试另一个
//! - 更新清单是 Tauri updater 兼容的 JSON，多带一个 `changes`（新增 / 修复 / 改进），给设置页的更新简介用
//! - 安装包下载完先用 minisign 公钥验签（私钥只在发版的电脑上，见 `scripts/release.mjs`），
//!   签名里的可信注释带着文件名、文件名里有版本号，对不上就拒绝（防止有人把旧版的安装包配上新版本号骗你"降级"）
//! - 自动检查：启动 30 秒后一次，之后每 6 小时一次，可在设置里关掉；手动检查随时可以
//!
//! 联网走 `net::client`，跟着设置里的代理走（国内用户常开代理，GitHub 也常要代理）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::state::state;
use crate::storage::now_ms;
use crate::{events, net, wm};

/// 发版签名的公钥（`tauri signer generate` 生成，minisign 格式再 base64）。
/// 换钥匙的话，已经装着旧版的用户就验不过新版了，只能手动下载一次——别随便换。
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI5QTk0MjAzODkyN0FCM0UKUldRK3F5ZUpBMEtwdVRhYVJjcU01ZnBjQng5ZnlrUFM0dHF6clhoM2xjN1NjVG4zSldQWVdwYUUK";

/// 国内渠道：Gitee 仓库里的清单，安装包在 Gitee 的发行版里
const CN_MANIFEST: &str = "https://gitee.com/Chenfugui69/DATO-OCR/raw/main/update/latest-cn.json";
/// 国外渠道：GitHub 仓库里的清单，安装包在 GitHub Releases 里
const GLOBAL_MANIFEST: &str =
    "https://raw.githubusercontent.com/Chenfugui69/DATO-OCR/main/update/latest.json";

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const MAX_INSTALLER: u64 = 300 * 1024 * 1024;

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

/// 测试开关 `CHENOCR_TEST_UPDATE_NO_INSTALL=1`：下载并验签，但不运行安装包、不退出。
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

/// 设置页显示的更新简介。
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub date: Option<String>,
    pub changes: Changes,
    pub changes_en: Option<Changes>,
    pub notes: Option<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current: String,
    pub checking: bool,
    pub last_check: Option<i64>,
    pub error: Option<String>,
    pub available: Option<UpdateInfo>,
    /// downloading | verifying | installing | ready（测试模式下载好了） | None
    pub stage: Option<String>,
    /// 下载进度 0–1（不知道总大小时为 None）
    pub progress: Option<f32>,
}

#[derive(Default)]
pub struct UpdateService {
    status: Mutex<UpdateStatus>,
    pending: Mutex<Option<(Manifest, Platform)>>,
    installing: AtomicBool,
}

fn emit(app: &AppHandle) {
    let _ = app.emit(events::UPDATE_STATUS, status(app));
}

fn set(app: &AppHandle, f: impl FnOnce(&mut UpdateStatus)) {
    f(&mut state(app).update.status.lock());
    emit(app);
}

pub fn current_version(app: &AppHandle) -> String {
    app.package_info().version.to_string()
}

pub fn status(app: &AppHandle) -> UpdateStatus {
    let mut s = state(app).update.status.lock().clone();
    s.current = current_version(app);
    s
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

pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        // 测试时不用等半分钟
        let delay = if test_url().is_some() {
            Duration::from_secs(3)
        } else {
            FIRST_CHECK_DELAY
        };
        std::thread::sleep(delay);
        loop {
            if state(&app).settings.read().update.auto_check {
                let _ = tauri::async_runtime::block_on(check(&app, false));
                // 测试开关 `CHENOCR_TEST_UPDATE_AUTO_INSTALL=1`（只在 CHENOCR_TEST_UPDATE_URL 也设了时有效）：
                // 查到更新直接安装，不用点界面，好把"下载 → 验签 → 替换 → 重开"整个自动走一遍
                if test_url().is_some()
                    && std::env::var("CHENOCR_TEST_UPDATE_AUTO_INSTALL").is_ok_and(|v| v == "1")
                    && status(&app).available.is_some()
                {
                    if let Err(err) = tauri::async_runtime::block_on(install(&app)) {
                        tracing::warn!("测试自动安装失败：{err}");
                    }
                }
            }
            std::thread::sleep(CHECK_INTERVAL);
        }
    });
}

async fn fetch_manifest(app: &AppHandle, url: &str) -> AppResult<Manifest> {
    let res = net::client(app, net::Purpose::Update)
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

/// 查一次。`manual` = 用户点了"检查更新"：不弹提示（设置页上直接显示结果）。
pub async fn check(app: &AppHandle, manual: bool) -> AppResult<UpdateStatus> {
    if state(app).update.status.lock().checking {
        return Ok(status(app));
    }
    set(app, |s| {
        s.checking = true;
        s.error = None;
    });
    let channel = state(app).settings.read().update.channel.clone();
    let mut last_err = None;
    let mut found = None;
    for url in endpoints(&channel) {
        match fetch_manifest(app, &url).await {
            Ok(m) => {
                found = Some(m);
                break;
            }
            Err(err) => {
                tracing::info!(url, "检查更新失败：{err}");
                last_err = Some(err);
            }
        }
    }
    let current = current_version(app);
    let result = match found {
        None => Err(last_err.unwrap_or_else(|| AppError::msg("没有可用的更新地址"))),
        Some(m) => {
            let platform = m.platforms.get(platform_key()).cloned();
            match platform {
                Some(p) if is_newer(&m.version, &current) => {
                    let info = UpdateInfo {
                        version: m.version.trim_start_matches('v').to_string(),
                        date: m.pub_date.clone(),
                        changes: m.changes.clone(),
                        changes_en: m.changes_en.clone(),
                        notes: m.notes.clone(),
                        size: p.size,
                    };
                    *state(app).update.pending.lock() = Some((m, p));
                    Ok(Some(info))
                }
                _ => {
                    *state(app).update.pending.lock() = None;
                    Ok(None)
                }
            }
        }
    };
    let now = now_ms();
    match result {
        Ok(available) => {
            set(app, |s| {
                s.checking = false;
                s.last_check = Some(now);
                s.error = None;
                s.available = available.clone();
            });
            if let Some(info) = available {
                tracing::info!(version = %info.version, "发现新版本");
                if !manual {
                    notify_once(app, &info.version);
                }
            }
        }
        Err(err) => {
            set(app, |s| {
                s.checking = false;
                s.last_check = Some(now);
                s.error = Some(crate::i18n::text(friendly(&err)));
            });
        }
    }
    Ok(status(app))
}

fn friendly(err: &AppError) -> String {
    match err {
        AppError::Network(m) if m.contains("HTTP 404") => "更新服务器上还没有发布信息".into(),
        AppError::Network(_) => "连不上更新服务器，检查一下网络或代理，或者换个更新渠道".into(),
        other => other.to_string(),
    }
}

/// 自动检查发现新版本：右下角轻提示一次（每个版本只提示一次；用户选了"不显示更新提示"的不提示）。
fn notify_once(app: &AppHandle, version: &str) {
    let st = state(app);
    if st.settings.read().update.skipped_version == version {
        return;
    }
    if st.db.kv_get("update.notified").ok().flatten().as_deref() == Some(version) {
        return;
    }
    let _ = st.db.kv_set("update.notified", version);
    wm::toast(
        app,
        "info",
        format!("DATO OCR 有新版本 {version}，可以在「设置 → 更新」里查看"),
    );
}

/// "不显示更新提示"：这个版本不再提示，有更新的版本时再提示。
pub fn skip(app: &AppHandle, version: &str) -> AppResult<()> {
    let version = version.to_string();
    crate::commands::system::update_settings_with(app, move |s| {
        s.update.skipped_version = version;
    })?;
    emit(app);
    Ok(())
}

/// 签名可信注释里的文件名要带着这个版本号（`DATO-OCR_0.3.1_x64-setup.exe`）。
fn signed_for_version(trusted_comment: &str, version: &str) -> bool {
    trusted_comment
        .split('\t')
        .find_map(|part| part.strip_prefix("file:"))
        .is_some_and(|file| file.contains(&format!("_{version}_")))
}

pub fn verify(data: &[u8], signature_b64: &str, version: &str) -> AppResult<()> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let decode = |s: &str| -> AppResult<String> {
        let bytes = b64
            .decode(s.trim())
            .map_err(|_| AppError::msg("签名格式不对"))?;
        String::from_utf8(bytes).map_err(|_| AppError::msg("签名格式不对"))
    };
    let pk = minisign_verify::PublicKey::decode(&decode(&pubkey())?)
        .map_err(|e| AppError::msg(format!("公钥无效：{e}")))?;
    let sig = minisign_verify::Signature::decode(&decode(signature_b64)?)
        .map_err(|e| AppError::msg(format!("签名无效：{e}")))?;
    pk.verify(data, &sig, true)
        .map_err(|_| AppError::msg("安装包签名校验失败，已停止更新（文件可能被改过）"))?;
    if !signed_for_version(sig.trusted_comment(), version) {
        return Err(AppError::msg("安装包和版本号对不上，已停止更新"));
    }
    Ok(())
}

/// 下载安装包并验签，返回文件内容。`on_progress` 拿到 0–1 的进度（不知道总大小时是 None）。
pub async fn download_verified(
    client: &reqwest::Client,
    platform: &Platform,
    version: &str,
    mut on_progress: impl FnMut(Option<f32>),
) -> AppResult<Vec<u8>> {
    let res = client.get(&platform.url).send().await?;
    if !res.status().is_success() {
        return Err(AppError::Network(format!(
            "下载安装包失败：HTTP {}",
            res.status().as_u16()
        )));
    }
    let total = res.content_length().or(platform.size);
    if total.is_some_and(|t| t > MAX_INSTALLER) {
        return Err(AppError::msg("安装包大小不对，已停止"));
    }
    let mut data: Vec<u8> = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        data.extend_from_slice(&chunk?);
        if data.len() as u64 > MAX_INSTALLER {
            return Err(AppError::msg("安装包大小不对，已停止"));
        }
        on_progress(total.map(|t| (data.len() as f32 / t as f32).min(1.0)));
    }
    verify(&data, &platform.signature, version)?;
    Ok(data)
}

/// 下载、验签、运行安装包（Windows 上随后退出，安装完自动重新打开）。
pub async fn install(app: &AppHandle) -> AppResult<()> {
    // 下载、安装中：界面出问题要自动重启时等它做完（见 `webview_env`）
    let _work = crate::webview_env::working(crate::webview_env::Work::Download);
    let svc = &state(app).update;
    if svc.installing.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    let result = install_inner(app).await;
    state(app).update.installing.store(false, Ordering::SeqCst);
    if let Err(err) = &result {
        set(app, |s| {
            s.stage = None;
            s.progress = None;
            s.error = Some(crate::i18n::text(err));
        });
    }
    result
}

async fn install_inner(app: &AppHandle) -> AppResult<()> {
    let (manifest, platform) = state(app)
        .update
        .pending
        .lock()
        .clone()
        .ok_or_else(|| AppError::msg("没有可安装的更新，先检查一下更新"))?;
    let version = manifest.version.trim_start_matches('v').to_string();
    set(app, |s| {
        s.error = None;
        s.stage = Some("downloading".into());
        s.progress = Some(0.0);
    });

    let client = net::client(app, net::Purpose::Download);
    let mut last_emit = Instant::now();
    let data = download_verified(&client, &platform, &version, |progress| {
        if last_emit.elapsed() > Duration::from_millis(150) {
            last_emit = Instant::now();
            set(app, |s| s.progress = progress);
        }
    })
    .await?;
    set(app, |s| {
        s.stage = Some("verifying".into());
        s.progress = Some(1.0);
    });

    let dir = std::env::temp_dir().join("DATO-OCR-update");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(if cfg!(target_os = "macos") {
        format!("DATO-OCR_{version}_macos.app.tar.gz")
    } else if crate::paths::portable_dir().is_some() {
        format!("DATO-OCR_{version}_portable.zip")
    } else {
        format!("DATO-OCR_{version}_setup.exe")
    });
    std::fs::write(&file, &data)?;
    tracing::info!(version, path = %file.display(), "更新包已下载并校验");

    if test_no_install() {
        set(app, |s| s.stage = Some("ready".into()));
        return Ok(());
    }
    set(app, |s| s.stage = Some("installing".into()));
    launch_installer(app, &file, &version)
}

#[cfg(windows)]
fn launch_installer(app: &AppHandle, file: &std::path::Path, version: &str) -> AppResult<()> {
    if let Some(dir) = crate::paths::portable_dir() {
        return portable::update(app, file, &dir, version);
    }
    // 和 Tauri 官方更新插件一样的参数：/P 只显示进度，/UPDATE 走更新流程，/R 装完重新打开
    std::process::Command::new(file)
        .args(["/P", "/UPDATE", "/R"])
        .spawn()
        .map_err(|e| AppError::msg(format!("打不开安装包：{e}")))?;
    // 安装包要替换正在运行的程序文件，这边得马上退出
    crate::quit(app);
    Ok(())
}

/// 绿色版更新：zip 解到临时目录 → 自己退出 → 隐藏的 PowerShell 等进程退出后把新文件盖到程序目录
/// （data 目录不在包里，不会被动）→ 重新打开。程序目录写不进去（比如放在 Program Files）就提示手动下载
#[cfg(windows)]
mod portable {
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use tauri::AppHandle;

    use crate::error::{AppError, AppResult};
    use crate::paths::PORTABLE_MARKER;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// PowerShell 单引号字符串：里面的单引号写两遍
    fn ps_quote(p: &Path) -> String {
        format!("'{}'", p.display().to_string().replace('\'', "''"))
    }

    pub fn update(app: &AppHandle, zip: &Path, dir: &Path, version: &str) -> AppResult<()> {
        let probe = dir.join(".update-write-test");
        std::fs::write(&probe, b"ok").map_err(|e| {
            AppError::msg(format!(
                "程序所在的文件夹 {} 写不进去（{e}），请手动下载新版绿色版解压覆盖",
                dir.display()
            ))
        })?;
        let _ = std::fs::remove_file(probe);

        let work = zip.with_file_name(format!("DATO-OCR_{version}_portable"));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;
        // Windows 10 起自带的 tar（bsdtar）认得 zip
        let tar = std::env::var_os("SystemRoot")
            .map(|r| Path::new(&r).join("System32").join("tar.exe"))
            .filter(|p| p.exists())
            .ok_or_else(|| AppError::msg("系统里找不到 tar.exe，没法解开更新包"))?;
        let out = Command::new(tar)
            .arg("-xf")
            .arg(zip)
            .arg("-C")
            .arg(&work)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| AppError::msg(format!("解不开更新包：{e}")))?;
        if !out.status.success() {
            return Err(AppError::msg(format!(
                "解不开更新包：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        // 包里是一个 DATO-OCR 文件夹；也兼容文件直接放在根上的
        let src = if work.join(PORTABLE_MARKER).is_file() {
            work.clone()
        } else {
            std::fs::read_dir(&work)?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.join(PORTABLE_MARKER).is_file())
                .ok_or_else(|| AppError::msg("更新包里没有绿色版的程序"))?
        };
        let new_exe = std::fs::read_dir(&src)?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
            .ok_or_else(|| AppError::msg("更新包里没有程序文件"))?;
        // 用户给程序改过名：新程序也用原来的名字，开机自启、快捷方式都还指得到
        let exe = std::env::current_exe()?;
        let target_exe = dir.join(exe.file_name().unwrap_or_default());
        if new_exe.file_name() != target_exe.file_name() {
            std::fs::rename(&new_exe, src.join(target_exe.file_name().unwrap_or_default()))?;
        }
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             try {{ Wait-Process -Id {pid} -Timeout 60 }} catch {{}}; \
             for ($i=0; $i -lt 20; $i++) {{ try {{ Copy-Item -Path (Join-Path {src} '*') -Destination {dst} -Recurse -Force; break }} catch {{ Start-Sleep -Milliseconds 500 }} }}; \
             Start-Process -FilePath {exe}; \
             Remove-Item -LiteralPath {work} -Recurse -Force -ErrorAction SilentlyContinue; \
             Remove-Item -LiteralPath {zip} -Force -ErrorAction SilentlyContinue",
            pid = std::process::id(),
            src = ps_quote(&src),
            dst = ps_quote(dir),
            exe = ps_quote(&target_exe),
            work = ps_quote(&work),
            zip = ps_quote(zip),
        );
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| AppError::msg(format!("启动不了更新：{e}")))?;
        tracing::info!(version, dir = %dir.display(), "绿色版新文件已解开，退出后覆盖");
        crate::quit(app);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn launch_installer(app: &AppHandle, file: &std::path::Path, version: &str) -> AppResult<()> {
    let target = mac::running_bundle()?;
    let work = file.with_file_name(format!("DATO-OCR_{version}_unpacked"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let new_app = mac::extract(file, &work)?;
    mac::check_bundle(&new_app, &app.config().identifier, version)?;
    mac::replace(&target, &new_app)?;
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_file(file);
    tracing::info!(version, path = %target.display(), "新版本已替换好，退出后重新打开");
    mac::relaunch_after_exit(&target)?;
    crate::quit(app);
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch_installer(_app: &AppHandle, file: &std::path::Path, _version: &str) -> AppResult<()> {
    Err(AppError::msg(format!(
        "这个系统上还不能自动安装，安装包已下载到 {}",
        file.display()
    )))
}

/// macOS 的更新包是整个 `DATO OCR.app` 打成的 `.app.tar.gz`（和 Tauri updater 一样）：
/// 解开 → 核对包标识、版本号、签名 → 在同一个文件夹里换掉正在运行的那个 .app → 等自己退出后重新打开。
///
/// 系统授权（屏幕录制、辅助功能）记在签名的"指定要求"上，发版时 `scripts/mac-sign.mjs` 把它固定成包标识，
/// 换了 .app 授权也还在。程序自己下载的文件不带隔离标记，新版打开时也不会被 Gatekeeper 拦。
#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use crate::error::{AppError, AppResult};

    /// 正在运行的 .app（`…/DATO OCR.app/Contents/MacOS/chenocr` 往上三层）
    pub fn running_bundle() -> AppResult<PathBuf> {
        let exe = std::env::current_exe()?;
        bundle_of(&exe.canonicalize().unwrap_or(exe))
    }

    pub fn bundle_of(exe: &Path) -> AppResult<PathBuf> {
        let bundle = exe
            .ancestors()
            .nth(3)
            .filter(|p| p.extension().is_some_and(|e| e == "app"))
            .ok_or_else(|| AppError::msg("开发版不能自动更新，请从发行版页面下载"))?;
        // 没拖进「应用程序」就直接打开的，系统会把它挪到一个只读的临时位置运行（App Translocation）
        if bundle.to_string_lossy().contains("/AppTranslocation/") {
            return Err(AppError::msg(
                "先把 DATO OCR 拖进「应用程序」文件夹、从那里打开，再检查更新",
            ));
        }
        Ok(bundle.to_path_buf())
    }

    fn run(cmd: &mut Command, what: &str) -> AppResult<String> {
        let out = cmd
            .output()
            .map_err(|e| AppError::msg(format!("{what}失败：{e}")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(AppError::msg(format!("{what}失败：{}", err.trim())));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// 解开更新包，返回里面唯一的那个 .app
    pub fn extract(archive: &Path, dir: &Path) -> AppResult<PathBuf> {
        run(
            Command::new("/usr/bin/tar")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(dir),
            "解开更新包",
        )?;
        let apps: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
            .collect();
        match apps.as_slice() {
            [one] => Ok(one.clone()),
            _ => Err(AppError::msg("更新包里的内容不对，已停止更新")),
        }
    }

    fn plist_value(app: &Path, key: &str) -> AppResult<String> {
        run(
            Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(app.join("Contents/Info.plist")),
            "读取新版本信息",
        )
    }

    /// 解出来的必须是同一个应用、正是要装的版本、签名完整
    pub fn check_bundle(app: &Path, identifier: &str, version: &str) -> AppResult<()> {
        if plist_value(app, "CFBundleIdentifier")? != identifier {
            return Err(AppError::msg("更新包不是 DATO OCR，已停止更新"));
        }
        if plist_value(app, "CFBundleShortVersionString")? != version {
            return Err(AppError::msg("更新包和版本号对不上，已停止更新"));
        }
        run(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(app),
            "检查新版本的签名",
        )?;
        Ok(())
    }

    /// 在 `target` 所在的文件夹里换成 `new_app`。先完整复制到旁边，再两次改名，
    /// 中途失败就把原来的放回去，不会留下一个装了一半的应用。
    pub fn replace(target: &Path, new_app: &Path) -> AppResult<()> {
        let parent = target
            .parent()
            .ok_or_else(|| AppError::msg("找不到应用所在的文件夹"))?;
        let name = target
            .file_name()
            .ok_or_else(|| AppError::msg("找不到应用所在的文件夹"))?
            .to_string_lossy()
            .to_string();
        let staged = parent.join(format!(".{name}.update"));
        let old = parent.join(format!(".{name}.old"));
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_dir_all(&old);
        if std::fs::create_dir(&staged).is_err() {
            return Err(AppError::msg(format!(
                "没有权限写入 {}，请从发行版页面下载新版本手动安装",
                parent.display()
            )));
        }
        let _ = std::fs::remove_dir(&staged);
        // ditto 原样复制（符号链接、扩展属性、签名都保留）
        if let Err(err) = run(
            Command::new("/usr/bin/ditto").arg(new_app).arg(&staged),
            "复制新版本",
        ) {
            let _ = std::fs::remove_dir_all(&staged);
            return Err(err);
        }
        let _ = Command::new("/usr/bin/xattr")
            .args(["-dr", "com.apple.quarantine"])
            .arg(&staged)
            .output();
        std::fs::rename(target, &old).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staged);
            AppError::msg(format!("替换旧版本失败：{e}"))
        })?;
        if let Err(e) = std::fs::rename(&staged, target) {
            let _ = std::fs::rename(&old, target);
            let _ = std::fs::remove_dir_all(&staged);
            return Err(AppError::msg(format!("替换旧版本失败：{e}")));
        }
        // 正在运行的程序文件删掉了也不影响它跑完
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    }

    /// 等这个进程退出后再 `open` 新的 .app：早了的话单实例会把它转回给还没退出的旧进程
    pub fn relaunch_after_exit(target: &Path) -> AppResult<()> {
        Command::new("/bin/sh")
            .args([
                "-c",
                r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open "$2""#,
                "sh",
            ])
            .arg(std::process::id().to_string())
            .arg(target)
            .spawn()
            .map_err(|e| AppError::msg(format!("没能重新打开 DATO OCR：{e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("0.3.0-beta.1", "0.3.0"));
        assert!(!is_newer("garbage", "0.2.0"));
    }

    #[test]
    fn manifest_parses_tauri_format_with_changes() {
        let json = r#"{
          "version": "0.3.0",
          "notes": "多端同步",
          "pub_date": "2026-10-06T00:00:00Z",
          "changes": { "added": ["多设备同步剪贴板"], "fixed": ["取色保存失败"] },
          "platforms": { "windows-x86_64": { "signature": "c2ln", "url": "https://x/a.exe", "size": 123 } }
        }"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.version, "0.3.0");
        assert_eq!(m.changes.added, vec!["多设备同步剪贴板"]);
        assert!(m.changes.improved.is_empty());
        assert_eq!(m.platforms["windows-x86_64"].size, Some(123));
    }

    #[test]
    fn channel_order_and_fallback() {
        let cn = endpoints("cn");
        assert!(cn[0].contains("gitee.com"));
        assert!(cn[1].contains("github"));
        let global = endpoints("global");
        assert!(global[0].contains("github"));
        assert!(global[1].contains("gitee.com"));
    }

    #[test]
    fn signed_file_name_must_carry_version() {
        assert!(signed_for_version(
            "timestamp:1791270708\tfile:DATO-COR_0.3.0_x64-setup.exe",
            "0.3.0"
        ));
        assert!(!signed_for_version(
            "timestamp:1791270708\tfile:DATO-COR_0.2.0_x64-setup.exe",
            "0.3.0"
        ));
        assert!(!signed_for_version("timestamp:1791270708", "0.3.0"));
    }

    /// 用发版私钥签过的一个小文件（文件名 `DATO-COR_9.9.9_x64-setup.exe`，品牌改名前签的；
    /// 内容和文件名都在签名里，不能跟着改名）：
    /// 证明内置公钥和发版私钥是一对、验签和版本号检查都走得通。
    const FIXTURE: &[u8] = b"DATO COR updater test fixture\n";
    const FIXTURE_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRK3F5ZUpBMEtwdVNEaEhyblhwYkRuZkhRUXNDWGhDQUxXTjJqcVVRNXl3aUVIU0NBWndldlZtOEp5S3NrNTVnV0pDZXdSaERNZmFkanZEdkR5OFh2bHNpcS9YWmgvQndzPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzkxMjcwODE1CWZpbGU6REFUTy1DT1JfOS45LjlfeDY0LXNldHVwLmV4ZQpRYUltcmIvU3NXUllqR0EwTEZMY0EwTlJ6NHc3enJlR2pkYW5ObTN0Z2VRZjgwNFI5OUhFLzEzaldNVmhIVTlvZ3BBeUNlcVluaURLdFJmMEU3NHlCQT09Cg==";

    #[test]
    fn real_signature_verifies() {
        verify(FIXTURE, FIXTURE_SIG, "9.9.9").unwrap();
        // 内容改一个字节、或者拿它冒充别的版本，都不行
        assert!(verify(b"DATO COR updater test fixturE\n", FIXTURE_SIG, "9.9.9").is_err());
        assert!(verify(FIXTURE, FIXTURE_SIG, "9.9.10").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn download_checks_signature() {
        use axum::routing::get;
        let app = axum::Router::new()
            .route("/good.exe", get(|| async { FIXTURE.to_vec() }))
            .route(
                "/bad.exe",
                get(|| async { b"DATO COR updater test fixturE\n".to_vec() }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let platform = |path: &str| Platform {
            url: format!("http://127.0.0.1:{port}{path}"),
            signature: FIXTURE_SIG.into(),
            size: None,
        };
        let mut last = None;
        let data = download_verified(&client, &platform("/good.exe"), "9.9.9", |p| last = p)
            .await
            .unwrap();
        assert_eq!(data, FIXTURE);
        assert_eq!(last, Some(1.0));
        let err = download_verified(&client, &platform("/bad.exe"), "9.9.9", |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("签名校验失败"), "{err}");
        let err = download_verified(&client, &platform("/missing.exe"), "9.9.9", |_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
    }

    #[test]
    fn rejects_bad_signatures() {
        assert!(verify(b"data", "not-base64!!", "0.3.0").is_err());
        // 格式对但不是这把钥匙签的：用一个随便的 minisign 签名
        let foreign = base64::engine::general_purpose::STANDARD.encode(
            "untrusted comment: x\nRUQ+qyeJA0KpuR3a0WbHDYhfWd2aVOhAwq9ZbNt+K8L9Z5DK7Xw4gKbLbuGiY+M+DcJ4G6r1pLzlzJwKHYhaN9cS7WNd1Ql9Ewo=\ntrusted comment: timestamp:1\tfile:DATO-COR_0.3.0_x64-setup.exe\nAAAA\n",
        );
        assert!(verify(b"data", &foreign, "0.3.0").is_err());
    }

    #[test]
    fn mac_update_file_name_carries_version() {
        assert!(signed_for_version(
            "timestamp:1\tfile:DATO-OCR_0.3.4_macos-arm64.app.tar.gz",
            "0.3.4"
        ));
    }

    #[cfg(target_os = "macos")]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dato-update-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_bundle_of_exe() {
        use std::path::Path;
        let b = mac::bundle_of(Path::new(
            "/Applications/DATO OCR.app/Contents/MacOS/chenocr",
        ))
        .unwrap();
        assert_eq!(b, Path::new("/Applications/DATO OCR.app"));
        // 开发版不在 .app 里
        assert!(mac::bundle_of(Path::new("/x/target/debug/chenocr")).is_err());
        let err = mac::bundle_of(Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/DATO OCR.app/Contents/MacOS/chenocr",
        ))
        .unwrap_err();
        assert!(err.to_string().contains("应用程序"), "{err}");
    }

    /// 打包 → 解开 → 换掉旧的：内容换成新的，旁边不留临时文件夹
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_extract_and_replace() {
        let root = scratch("replace");
        let fake_app = |dir: &std::path::Path, marker: &str| {
            let app = dir.join("DATO OCR.app");
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            std::fs::write(app.join("Contents/MacOS/chenocr"), marker).unwrap();
            app
        };
        let installed = fake_app(&root.join("Applications"), "old");
        let src = root.join("src");
        fake_app(&src, "new");
        let archive = root.join("DATO-OCR_9.9.9_macos-arm64.app.tar.gz");
        let ok = std::process::Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&src)
            .arg("DATO OCR.app")
            .status()
            .unwrap();
        assert!(ok.success());

        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let new_app = mac::extract(&archive, &work).unwrap();
        mac::replace(&installed, &new_app).unwrap();
        assert_eq!(
            std::fs::read_to_string(installed.join("Contents/MacOS/chenocr")).unwrap(),
            "new"
        );
        let left: Vec<_> = std::fs::read_dir(root.join("Applications"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(left, vec!["DATO OCR.app"]);

        // 包里不是正好一个 .app 的不认
        let empty = root.join("empty");
        std::fs::create_dir_all(empty.join("x")).unwrap();
        let bad = root.join("bad.tar.gz");
        std::process::Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&bad)
            .arg("-C")
            .arg(&empty)
            .arg("x")
            .status()
            .unwrap();
        let work2 = root.join("work2");
        std::fs::create_dir_all(&work2).unwrap();
        assert!(mac::extract(&bad, &work2).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 文件夹没有写权限时不动原来的应用，报一个能看懂的错
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_replace_without_permission_keeps_old() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("perm");
        let apps = root.join("Applications");
        let installed = apps.join("DATO OCR.app");
        std::fs::create_dir_all(&installed).unwrap();
        let new_app = root.join("new/DATO OCR.app");
        std::fs::create_dir_all(&new_app).unwrap();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let err = mac::replace(&installed, &new_app).unwrap_err();
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.to_string().contains("没有权限"), "{err}");
        assert!(installed.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
