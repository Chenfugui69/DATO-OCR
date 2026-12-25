//! 换成新版本并重开。
//!
//! **会让程序退出的更新动作全在这个文件里**，入口 [`run`] 要一个 [`UserRestart`]：它只有
//! `commands::update` 造得出来，也就是只有用户点了「重启更新」才有。后台的检查、自动下载拿不到它，
//! 写错了编译不过。下面几件事也是故意不做的：
//! - 退出软件时不顺手装上，下次打开还是旧版，继续显示「重启更新」
//! - 被录屏之类的挡住以后不记"等会儿自动重启"，活干完了要用户再点一次

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tauri::AppHandle;

use super::flow::Target;
use super::{download, KV_APPLYING};
use crate::commands::update::UserRestart;
use crate::error::{AppError, AppResult};
use crate::state::state;
use crate::webview_env::{self, UpdateBlock, Work};

/// 有一轮同步在传时最多等这么久，还没完就不等了（传一半断开，下次会补上）
const SYNC_WAIT: Duration = Duration::from_secs(10);
/// 剪辑窗口里的录制存盘最多等这么久。到时还没存完就不换了，不强退
const SAVE_WAIT: Duration = Duration::from_secs(30);

/// 换新版走到最后的几种结果
enum Outcome {
    /// 换好了（或者安装程序已经接手），程序正在退出
    Leaving,
    /// 动手之前发现用户又忙起来了：什么都没动
    Blocked(UpdateBlock),
    /// 测试开关：走到动手前就停
    Dry,
}

/// 没换成的原因
enum Failure {
    /// 磁盘上的包坏了，得重新下
    Broken(AppError),
    /// 别的问题，包还能用
    Other(AppError),
}

impl From<AppError> for Failure {
    fn from(err: AppError) -> Self {
        Self::Other(err)
    }
}

/// 用户点了「重启更新」。`force` = 已经看过会丢什么、点了「仍然重启」。
/// 返回挡住它的那件事；没被挡住的话程序马上就退出了。
pub async fn run(app: &AppHandle, _by: UserRestart, force: bool) -> AppResult<Option<UpdateBlock>> {
    // 自己换不了的，界面上不给「重启更新」；这里再看一次磁盘，拦最后一道。
    // 尤其是本机编译的测试版：它和正式版共用一个更新目录，不拦就会被那边下好的正式版盖掉
    if let Some(reason) = manual_reason() {
        super::with(app, |f| f.set_manual_reason(Some(reason.clone())));
        return Err(AppError::msg(reason));
    }
    let first = webview_env::update_blocker(app);
    // 用户点头同意丢的就是这几样；后来又多出来的要重新问
    let agreed = match &first {
        Some(UpdateBlock::Unsaved(items)) if force => items.clone(),
        _ => Vec::new(),
    };
    if let Some(block) = still_blocked(first, &agreed) {
        return Ok(Some(block));
    }
    let Some((target, file)) = super::with(app, |f| f.apply_begin()) else {
        // 连点的第二下，或者下好的包刚被新版本顶掉：不当成出错
        return Ok(None);
    };
    let version = target.info.version.clone();
    tracing::info!(version, "用户点了重启更新");
    match replace(app, &target, &file, &agreed).await {
        Ok(Outcome::Leaving) => Ok(None),
        Ok(Outcome::Dry) => {
            super::with(app, |f| f.apply_back(None));
            Ok(None)
        }
        Ok(Outcome::Blocked(block)) => {
            super::with(app, |f| f.apply_back(None));
            Ok(Some(block))
        }
        Err(Failure::Broken(err)) => {
            tracing::warn!(version, "下好的更新包坏了，要重新下载：{err}");
            if let Some(dir) = file.parent() {
                download::clear(dir, None);
            }
            super::with(app, |f| f.apply_broken(err.to_string()));
            Err(err)
        }
        Err(Failure::Other(err)) => {
            tracing::warn!(version, "没换成新版本：{err}");
            super::with(app, |f| f.apply_back(Some(err.to_string())));
            Err(err)
        }
    }
}

/// 还挡不挡着：会丢的都是用户已经点头的，就不挡
fn still_blocked(block: Option<UpdateBlock>, agreed: &[&'static str]) -> Option<UpdateBlock> {
    match block {
        Some(UpdateBlock::Unsaved(items)) if items.iter().all(|i| agreed.contains(i)) => None,
        other => other,
    }
}

async fn replace(
    app: &AppHandle,
    target: &Target,
    file: &Path,
    agreed: &[&'static str],
) -> Result<Outcome, Failure> {
    wait_until(SYNC_WAIT, || !webview_env::is_syncing()).await;

    // 文件在磁盘上放过一阵，不能信上次验的结果。解包、复制要一两秒，都在动手之前做完
    let version = target.info.version.clone();
    let prepared = {
        let (file, signature, version) = (file.to_path_buf(), target.package.signature.clone(), version.clone());
        let identifier = app.config().identifier.clone();
        blocking(move || {
            super::verify(&file, &super::pubkey(), &signature, &version).map_err(Failure::Broken)?;
            if super::test_no_install() {
                return Ok(None);
            }
            prepare(&file, &version, &identifier).map(Some)
        })
        .await?
    };
    let Some(prepared) = prepared else {
        tracing::info!(version, "测试开关：更新包验过了，不安装");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        return Ok(Outcome::Dry);
    };

    // 用户同意丢下窗口：后台有一份的先存下来，存完才走
    if !agreed.is_empty() {
        let ui = app.clone();
        blocking(move || {
            webview_env::save_before_restart(&ui);
            Ok(())
        })
        .await?;
        if !wait_until(SAVE_WAIT, || !webview_env::is_encoding()).await {
            prepared.abort();
            return Err(AppError::msg("录制还没存完，等它存好再点一次「重启更新」").into());
        }
    }

    // 真正动手前再看一次：上面花了一两秒，用户可能又按了截图、开始了录屏
    if let Some(block) = still_blocked(webview_env::update_blocker(app), agreed) {
        prepared.abort();
        return Ok(Outcome::Blocked(block));
    }
    // 从这里到退出之间，界面坏了的自救重启别来插一脚
    let _work = webview_env::working(Work::Download);
    let st = state(app);
    // 下次启动靠它知道换成了没有
    if let Err(err) = st.db.kv_set(KV_APPLYING, &version) {
        tracing::warn!("记不下正在换的版本：{err}");
    }
    let done = blocking(move || prepared.commit().map_err(Failure::Other)).await;
    if let Err(err) = done {
        let _ = st.db.kv_set(KV_APPLYING, "");
        return Err(err);
    }
    tracing::info!(version, "新版本已就位，退出后重新打开");
    crate::quit(app);
    Ok(Outcome::Leaving)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| Failure::Other(e.into()))?
}

/// 等到 `done` 成立，最多等 `max`。返回等到了没有
async fn wait_until(max: Duration, done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    while !done() {
        if started.elapsed() >= max {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    true
}

// ───────────────────────── 能不能自己换 ─────────────────────────

/// 这份程序不能自己换成新版本的原因；能换就是 None。检查到更新时算一次
pub fn manual_reason() -> Option<String> {
    // 测试时要让调试版也走得了界面
    if super::test_no_install() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    install_mode(&exe.canonicalize().unwrap_or(exe)).err().map(|e| e.to_string())
}

const LOCAL_BUILD: &str = "这是本机编译的测试版，不会自动换成正式版";

/// 路径里有没有连着的这几层目录
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn has_dirs(path: &Path, want: &[&str]) -> bool {
    let names: Vec<_> = path.components().map(|c| c.as_os_str()).collect();
    names.windows(want.len()).any(|w| w.iter().zip(want).all(|(a, b)| **a == **b))
}

#[cfg(target_os = "macos")]
fn install_mode(exe: &Path) -> AppResult<()> {
    let bundle = mac::bundle_of(exe)?;
    // 自己编译的包：不挡的话会被线上的正式版盖掉。不能只看是不是在外接盘上，有人真的把软件装在那儿
    if has_dirs(&bundle, &["bundle", "macos"]) && bundle.components().any(|c| c.as_os_str() == "target") {
        return Err(AppError::msg(LOCAL_BUILD));
    }
    // 在 DMG 里直接打开的、不是管理员的账号：换的时候要在旁边写新文件
    if !bundle.parent().is_some_and(mac::is_writable) {
        return Err(AppError::msg("先把 DATO OCR 拖进「应用程序」文件夹，从那里打开，才能自动更新"));
    }
    Ok(())
}

#[cfg(windows)]
fn install_mode(exe: &Path) -> AppResult<()> {
    if has_dirs(exe, &["target", "release"]) || has_dirs(exe, &["target", "debug"]) {
        return Err(AppError::msg(LOCAL_BUILD));
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_mode(_exe: &Path) -> AppResult<()> {
    Err(AppError::msg("这个系统上还不能自动更新，请从发行版页面下载"))
}

// ───────────────────────── 各平台怎么换 ─────────────────────────
//
// 分两步：`prepare` 做完所有慢的、可能失败的事，不碰正在用的程序；`commit` 才动手，动完就退出。
// 中间要能停下来（`abort`），把准备好的东西收干净。

#[cfg(target_os = "macos")]
struct Prepared {
    target: PathBuf,
    staged: PathBuf,
}

#[cfg(target_os = "macos")]
fn prepare(file: &Path, version: &str, identifier: &str) -> Result<Prepared, Failure> {
    Ok(prepare_at(mac::running_bundle()?, file, version, identifier)?)
}

/// 解包、核对、复制到 `target` 旁边
#[cfg(target_os = "macos")]
fn prepare_at(target: PathBuf, file: &Path, version: &str, identifier: &str) -> AppResult<Prepared> {
    let work = file.with_file_name(format!("DATO-OCR_{version}_unpacked"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let staged = mac::extract(file, &work).and_then(|new_app| {
        mac::check_bundle(&new_app, identifier, version)?;
        mac::stage(&target, &new_app)
    });
    let _ = std::fs::remove_dir_all(&work);
    Ok(Prepared {
        target,
        staged: staged?,
    })
}

#[cfg(target_os = "macos")]
impl Prepared {
    fn abort(self) {
        let _ = std::fs::remove_dir_all(&self.staged);
    }

    fn commit(self) -> AppResult<()> {
        mac::swap(&self.target, &self.staged)?;
        // 磁盘上已经是新版了，内存里还是旧的：从这里到退出之间不能再停下来问用户
        mac::relaunch_after_exit(&self.target).map_err(|err| {
            tracing::warn!("新版本换好了，但起不了重新打开的脚本：{err}");
            AppError::msg("新版本已经装好，退出后重新打开就是新版")
        })
    }
}

/// 安装版：安装程序自己换文件、自己重开；绿色版：先解到旁边，退出后由脚本盖过去
#[cfg(windows)]
enum Prepared {
    Installer(PathBuf),
    Portable(portable::Unpacked),
}

#[cfg(windows)]
fn prepare(file: &Path, version: &str, _identifier: &str) -> Result<Prepared, Failure> {
    Ok(match crate::paths::portable_dir() {
        Some(dir) => Prepared::Portable(portable::unpack(file, &dir, version)?),
        None => Prepared::Installer(file.to_path_buf()),
    })
}

#[cfg(windows)]
impl Prepared {
    fn abort(self) {
        if let Self::Portable(unpacked) = self {
            unpacked.remove();
        }
    }

    fn commit(self) -> AppResult<()> {
        match self {
            // 和 Tauri 官方更新插件一样的参数：/P 只显示进度，/UPDATE 走更新流程，/R 装完重新打开。
            // 它要替换正在运行的程序文件，所以起来之后这边马上退出。退出后才装失败的，下次启动会发现（`KV_APPLYING`）
            Self::Installer(file) => std::process::Command::new(file)
                .args(["/P", "/UPDATE", "/R"])
                .spawn()
                .map(|_| ())
                .map_err(|e| AppError::msg(format!("打不开安装包：{e}"))),
            Self::Portable(unpacked) => unpacked.replace_after_exit(),
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
struct Prepared;

#[cfg(not(any(windows, target_os = "macos")))]
fn prepare(_file: &Path, _version: &str, _identifier: &str) -> Result<Prepared, Failure> {
    Err(AppError::msg("这个系统上还不能自动更新，请从发行版页面下载").into())
}

#[cfg(not(any(windows, target_os = "macos")))]
impl Prepared {
    fn abort(self) {}

    fn commit(self) -> AppResult<()> {
        Ok(())
    }
}

/// 绿色版更新：zip 解到旁边 → 自己退出 → 隐藏的 PowerShell 等进程退出后把新文件盖到程序目录
/// （data 目录不在包里，不会被动）→ 重新打开。程序目录写不进去（比如放在 Program Files）就提示手动下载
#[cfg(windows)]
mod portable {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use crate::error::{AppError, AppResult};
    use crate::paths::PORTABLE_MARKER;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// PowerShell 单引号字符串：里面的单引号写两遍
    fn ps_quote(p: &Path) -> String {
        format!("'{}'", p.display().to_string().replace('\'', "''"))
    }

    /// 解开的新文件，等着盖过去
    pub struct Unpacked {
        /// 解压用的文件夹（用完整个删掉）
        work: PathBuf,
        /// 新文件在哪一层
        src: PathBuf,
        dst: PathBuf,
        exe: PathBuf,
        zip: PathBuf,
    }

    pub fn unpack(zip: &Path, dir: &Path, version: &str) -> AppResult<Unpacked> {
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
        let unpacked = unpack_into(zip, dir, work.clone());
        if unpacked.is_err() {
            let _ = std::fs::remove_dir_all(&work);
        }
        unpacked
    }

    fn unpack_into(zip: &Path, dir: &Path, work: PathBuf) -> AppResult<Unpacked> {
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
        let running = std::env::current_exe()?;
        let exe = dir.join(running.file_name().unwrap_or_default());
        if new_exe.file_name() != exe.file_name() {
            std::fs::rename(&new_exe, src.join(exe.file_name().unwrap_or_default()))?;
        }
        Ok(Unpacked {
            work,
            src,
            dst: dir.to_path_buf(),
            exe,
            zip: zip.to_path_buf(),
        })
    }

    impl Unpacked {
        pub fn remove(&self) {
            let _ = std::fs::remove_dir_all(&self.work);
        }

        pub fn replace_after_exit(&self) -> AppResult<()> {
            // 取文件用 -LiteralPath：程序文件夹名带方括号（D:\[工具]）时，-Path 会把它当通配符，什么都没拷也不报错，重开后还是旧版
            let script = format!(
                "$ErrorActionPreference='Stop'; \
                 try {{ Wait-Process -Id {pid} -Timeout 60 }} catch {{}}; \
                 for ($i=0; $i -lt 20; $i++) {{ try {{ Get-ChildItem -LiteralPath {src} -Force | Copy-Item -Destination {dst} -Recurse -Force; break }} catch {{ Start-Sleep -Milliseconds 500 }} }}; \
                 Start-Process -FilePath {exe}; \
                 Remove-Item -LiteralPath {work} -Recurse -Force -ErrorAction SilentlyContinue; \
                 Remove-Item -LiteralPath {zip} -Force -ErrorAction SilentlyContinue",
                pid = std::process::id(),
                src = ps_quote(&self.src),
                dst = ps_quote(&self.dst),
                exe = ps_quote(&self.exe),
                work = ps_quote(&self.work),
                zip = ps_quote(&self.zip),
            );
            Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map(|_| ())
                .map_err(|e| AppError::msg(format!("启动不了更新：{e}")))
        }
    }
}

/// macOS 的更新包是整个 `DATO OCR.app` 打成的 `.app.tar.gz`（和 Tauri updater 一样）：
/// 解开 → 核对包标识、版本号、签名 → 复制到正在运行的那个 .app 旁边 → 两次改名换过去 → 等自己退出后重新打开。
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
                "先把 DATO OCR 拖进「应用程序」文件夹，从那里打开，才能自动更新",
            ));
        }
        Ok(bundle.to_path_buf())
    }

    pub fn is_writable(dir: &Path) -> bool {
        use objc2_foundation::{NSFileManager, NSString};
        NSFileManager::defaultManager().isWritableFileAtPath(&NSString::from_str(&dir.to_string_lossy()))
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

    /// 解出来的必须是同一个应用、正是要装的版本、签名完整，而且签名的身份固定成了包标识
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
        // 哪次发版忘了跑 mac-sign.mjs，签名的身份就是整个程序的哈希：换过去之后屏幕录制、辅助功能的授权
        // 全部失效，而系统设置里还显示开着。宁可不更新
        let requirement = run(
            Command::new("/usr/bin/codesign").args(["-d", "-r-"]).arg(app),
            "检查新版本的签名",
        )?;
        if !requirement.contains(&format!("designated => identifier \"{identifier}\"")) {
            return Err(AppError::msg(
                "更新包的签名不对，换过去会丢掉系统授权，已停止更新",
            ));
        }
        Ok(())
    }

    /// 换的时候用的两个临时名字：新的先放成一个，旧的挪到另一个
    fn beside(target: &Path) -> AppResult<(PathBuf, PathBuf)> {
        let parent = target.parent();
        let name = target.file_name().map(|n| n.to_string_lossy());
        match (parent, name) {
            (Some(parent), Some(name)) => Ok((
                parent.join(format!(".{name}.update")),
                parent.join(format!(".{name}.old")),
            )),
            _ => Err(AppError::msg("找不到应用所在的文件夹")),
        }
    }

    /// 把 `new_app` 完整复制到 `target` 旁边，等着换。正在用的那个不动
    pub fn stage(target: &Path, new_app: &Path) -> AppResult<PathBuf> {
        let (staged, old) = beside(target)?;
        let _ = std::fs::remove_dir_all(&staged);
        let _ = std::fs::remove_dir_all(&old);
        if std::fs::create_dir(&staged).is_err() {
            return Err(AppError::msg(format!(
                "没有权限写入 {}，请从发行版页面下载新版本手动安装",
                target.parent().unwrap_or(target).display()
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
        Ok(staged)
    }

    /// 两次改名换过去，中途失败就把原来的放回去，不会留下一个装了一半的应用
    pub fn swap(target: &Path, staged: &Path) -> AppResult<()> {
        let (_, old) = beside(target)?;
        std::fs::rename(target, &old).map_err(|e| {
            let _ = std::fs::remove_dir_all(staged);
            AppError::msg(format!("替换旧版本失败：{e}"))
        })?;
        if let Err(e) = std::fs::rename(staged, target) {
            let _ = std::fs::rename(&old, target);
            let _ = std::fs::remove_dir_all(staged);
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
#[path = "apply_tests.rs"]
mod tests;
