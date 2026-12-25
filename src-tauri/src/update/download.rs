//! 下载更新包：断了接着下，下完验过签名才算数。只下载，不碰正在运行的程序。
//!
//! 更新目录里放的东西：
//! - `<包名>.part`：下了一半的，`<包名>.part.json`：它是哪个版本、从哪下的，续传前核对
//! - `<包名>`：下完、验过签名的，`staged.json`：等着装的是哪一个，重开软件后靠它认出来
//!
//! 磁盘上的东西谁都能改，所以重开软件后、真正要换之前都会重新验签（见 `update::restore`、`apply.rs`）。

use std::fs::File;
use std::future::Future;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::{verify, Platform, UpdateInfo};
use crate::error::{AppError, AppResult};

/// 断线后隔多久再连。一段里收到了 [`GAINED`] 以上就重新数，慢而断断续续的网也能下完
pub const WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];
const GAINED: u64 = 256 * 1024;
const MAX_PACKAGE: u64 = 300 * 1024 * 1024;
const STAGED: &str = "staged.json";

/// 下载为什么停了
#[derive(Debug)]
pub enum Stop {
    /// 用户取消了，或者目标换了
    Cancelled,
    /// 这个地址下不动（断网、服务器出错）：另一个渠道也许行
    Unreachable(AppError),
    /// 换地址也没用：磁盘满了、验签没过
    Failed(AppError),
}

/// 看代次：往前走了就是这个任务不算数了
pub struct Cancel {
    now: watch::Receiver<u64>,
    mine: u64,
}

impl Cancel {
    pub fn new(now: watch::Receiver<u64>, mine: u64) -> Self {
        Self { now, mine }
    }

    pub fn is_set(&self) -> bool {
        *self.now.borrow() > self.mine
    }

    async fn wait(&mut self) {
        let mine = self.mine;
        if self.now.wait_for(|e| *e > mine).await.is_err() {
            // 发的那头没了（程序在退出）：没有人会来取消了
            std::future::pending::<()>().await;
        }
    }
}

/// 要下的那个包
pub struct Request<'a> {
    pub version: &'a str,
    pub package: &'a Platform,
    /// 验签用的公钥
    pub pubkey: &'a str,
    pub waits: &'a [Duration],
}

/// 半截文件的来历
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PartInfo {
    version: String,
    url: String,
    signature: String,
    etag: Option<String>,
    size: Option<u64>,
}

/// 包在磁盘上叫什么。版本号已经按 semver 解析过，里面不会有路径分隔符
pub fn package_name(version: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("DATO-OCR_{version}_macos.app.tar.gz")
    } else if crate::paths::portable_dir().is_some() {
        format!("DATO-OCR_{version}_portable.zip")
    } else {
        format!("DATO-OCR_{version}_setup.exe")
    }
}

/// 下载并验签，返回下好的文件。`on_progress` 拿到 0–1 的进度（不知道总大小时是 None）
pub async fn fetch(
    client: &reqwest::Client,
    dir: &Path,
    req: &Request<'_>,
    cancel: &mut Cancel,
    on_progress: &mut (dyn FnMut(Option<f32>) + Send),
) -> Result<PathBuf, Stop> {
    std::fs::create_dir_all(dir).map_err(disk_stop)?;
    let file = dir.join(package_name(req.version));
    let mut part = Part::open(&file, req);
    let mut again = false;
    loop {
        let pieced = part.fill(client, req, cancel, on_progress).await?;
        let check = {
            let (path, key) = (part.path.clone(), req.pubkey.to_string());
            let (sig, version) = (req.package.signature.clone(), req.version.to_string());
            tauri::async_runtime::spawn_blocking(move || verify(&path, &key, &sig, &version)).await
        };
        match check {
            Ok(Ok(())) => break,
            Ok(Err(err)) => {
                part.reset();
                // 是一段段拼起来的：可能中途服务器上的文件换过，从头完整下一次再说
                if pieced && !again {
                    tracing::warn!(version = req.version, "续传下来的包没通过验签，从头再下一次：{err}");
                    again = true;
                    continue;
                }
                return Err(Stop::Failed(err));
            }
            Err(_) => return Err(Stop::Failed(AppError::msg("检查安装包时出错了，再试一次"))),
        }
    }
    if cancel.is_set() {
        return Err(Stop::Cancelled);
    }
    std::fs::rename(&part.path, &file).map_err(disk_stop)?;
    let _ = std::fs::remove_file(&part.info_path);
    Ok(file)
}

/// 从 `req` 里的地址下；怎么都下不动，再问 `elsewhere` 要别的渠道的同版本地址，一个个试。
/// 返回下好的文件，和它是从哪个包来的（签名各渠道可能不一样，要记对）
pub async fn fetch_first(
    client: &reqwest::Client,
    dir: &Path,
    req: &Request<'_>,
    elsewhere: impl Future<Output = Vec<Platform>>,
    cancel: &mut Cancel,
    on_progress: &mut (dyn FnMut(Option<f32>) + Send),
) -> Result<(PathBuf, Platform), Stop> {
    let mut last = match fetch(client, dir, req, cancel, on_progress).await {
        Ok(file) => return Ok((file, req.package.clone())),
        Err(Stop::Unreachable(err)) => err,
        Err(stop) => return Err(stop),
    };
    let others = tokio::select! {
        biased;
        _ = cancel.wait() => return Err(Stop::Cancelled),
        others = elsewhere => others,
    };
    for package in others {
        tracing::info!(version = req.version, "换另一个渠道的地址下载");
        let again = Request {
            package: &package,
            ..*req
        };
        match fetch(client, dir, &again, cancel, on_progress).await {
            Ok(file) => return Ok((file, package)),
            Err(Stop::Unreachable(err)) => last = err,
            Err(stop) => return Err(stop),
        }
    }
    Err(Stop::Unreachable(last))
}

/// 下了一半的文件
struct Part {
    path: PathBuf,
    info_path: PathBuf,
    info: PartInfo,
}

/// 一次请求的结果
enum Once {
    Done,
    /// 接不上（服务器上的文件换了）：半截的已经清掉，从头来
    Restart,
    /// 断了，等一会儿接着下
    Broken(AppError),
}

impl Part {
    /// 认出上次剩下的半截；对不上这次要的包就清掉
    fn open(file: &Path, req: &Request<'_>) -> Self {
        let named = |ext: &str| {
            let mut name = file.as_os_str().to_owned();
            name.push(ext);
            PathBuf::from(name)
        };
        let (path, info_path) = (named(".part"), named(".part.json"));
        let info = std::fs::read_to_string(&info_path)
            .ok()
            .and_then(|s| serde_json::from_str::<PartInfo>(&s).ok())
            .filter(|i| i.version == req.version && i.signature == req.package.signature);
        let mut part = Self {
            path,
            info_path,
            info: info.clone().unwrap_or_default(),
        };
        if info.is_none() {
            part.reset();
        }
        part
    }

    fn len(&self) -> u64 {
        std::fs::metadata(&self.path).map_or(0, |m| m.len())
    }

    fn reset(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(&self.info_path);
        self.info = PartInfo::default();
    }

    /// 一直下到完整为止，断了就等一等再接着下。返回这份文件是不是几段拼起来的
    async fn fill(
        &mut self,
        client: &reqwest::Client,
        req: &Request<'_>,
        cancel: &mut Cancel,
        on_progress: &mut (dyn FnMut(Option<f32>) + Send),
    ) -> Result<bool, Stop> {
        let mut pieced = self.len() > 0;
        let mut tries = 0;
        let mut restarts = 0;
        // 到过的最远的地方。不支持续传的服务器每次都从零发，不能拿"这次又收到了很多"当有进展，那样会没完没了
        let mut best = self.len();
        loop {
            let err = match self.once(client, req, cancel, &mut pieced, on_progress).await? {
                Once::Done => return Ok(pieced),
                Once::Restart if restarts < 2 => {
                    restarts += 1;
                    pieced = false;
                    continue;
                }
                Once::Restart => AppError::msg("下载服务器给的内容对不上，过一会儿再试"),
                Once::Broken(err) => err,
            };
            let len = self.len();
            if len >= best + GAINED {
                tries = 0;
            }
            best = best.max(len);
            pieced |= len > 0;
            let Some(wait) = req.waits.get(tries) else {
                return Err(Stop::Unreachable(err));
            };
            tries += 1;
            tracing::info!(got = len, tries, "下载更新包断了，等一会儿接着下：{}", err.for_log());
            tokio::select! {
                biased;
                _ = cancel.wait() => return Err(Stop::Cancelled),
                _ = tokio::time::sleep(*wait) => {}
            }
        }
    }

    async fn once(
        &mut self,
        client: &reqwest::Client,
        req: &Request<'_>,
        cancel: &mut Cancel,
        pieced: &mut bool,
        on_progress: &mut (dyn FnMut(Option<f32>) + Send),
    ) -> Result<Once, Stop> {
        let url = &req.package.url;
        let mut have = self.len();
        if have > 0 && self.info.size == Some(have) {
            // 上次刚好在下完之后、验签之前退出了
            return Ok(Once::Done);
        }
        // 不要压缩：压缩过的内容没法按字节接着要
        let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
        if have > 0 {
            request = request.header(RANGE, format!("bytes={have}-"));
            // 服务器上的文件变了就整个重发，别接在旧的后面。换了地址的标记对不上，不带
            if let Some(etag) = self.info.etag.as_deref().filter(|_| self.info.url == *url) {
                request = request.header(IF_RANGE, etag);
            }
        }
        let sent = tokio::select! {
            biased;
            _ = cancel.wait() => return Err(Stop::Cancelled),
            res = request.send() => res,
        };
        let res = match sent {
            Ok(res) => res,
            Err(err) => return Ok(Once::Broken(net_error(err))),
        };
        let total = match res.status() {
            StatusCode::PARTIAL_CONTENT => match content_range(&res) {
                Some((start, total)) if start == have => total,
                _ => {
                    self.reset();
                    return Ok(Once::Restart);
                }
            },
            StatusCode::OK => {
                let total = res.content_length();
                // 大小和清单上写的不一样：多半是被中途的网页（酒店上网登录那种）顶替了，别拿它盖掉已经下好的半截
                if let (Some(total), Some(size)) = (total, req.package.size) {
                    if total != size {
                        return Err(Stop::Unreachable(AppError::msg("安装包大小不对，已停止")));
                    }
                }
                have = 0;
                *pieced = false;
                total
            }
            StatusCode::RANGE_NOT_SATISFIABLE => {
                self.reset();
                return Ok(Once::Restart);
            }
            status => {
                let err = AppError::msg(format!("下载安装包失败：HTTP {}", status.as_u16()));
                // 服务器忙、临时出错的等等再试；没有这个文件之类的，等也没用
                let busy = matches!(status.as_u16(), 408 | 425 | 429) || status.is_server_error();
                return if busy {
                    Ok(Once::Broken(err))
                } else {
                    Err(Stop::Unreachable(err))
                };
            }
        };
        let total = total.or(req.package.size);
        if total.is_some_and(|t| t > MAX_PACKAGE) {
            return Err(Stop::Failed(AppError::msg("安装包大小不对，已停止")));
        }

        self.info = PartInfo {
            version: req.version.to_string(),
            url: url.clone(),
            signature: req.package.signature.clone(),
            etag: strong_etag(&res),
            size: total,
        };
        write_json(&self.info_path, &self.info).map_err(disk_stop)?;
        let mut file = if have == 0 {
            File::create(&self.path)
        } else {
            std::fs::OpenOptions::new().append(true).open(&self.path)
        }
        .map_err(disk_stop)?;

        let mut body = res.bytes_stream();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.wait() => return Err(Stop::Cancelled),
                chunk = body.next() => chunk,
            };
            match chunk {
                Some(Ok(bytes)) => {
                    file.write_all(&bytes).map_err(disk_stop)?;
                    have += bytes.len() as u64;
                    if have > total.unwrap_or(MAX_PACKAGE) {
                        self.reset();
                        return Err(Stop::Failed(AppError::msg("安装包大小不对，已停止")));
                    }
                    on_progress(total.map(|t| (have as f32 / t.max(1) as f32).min(1.0)));
                }
                Some(Err(err)) => return Ok(Once::Broken(net_error(err))),
                None if total.is_some_and(|t| have < t) => {
                    return Ok(Once::Broken(AppError::msg("下载断了，再点一次会接着下")));
                }
                None => return Ok(Once::Done),
            }
        }
    }
}

/// `Content-Range: bytes 100-199/200` → (100, 200)
fn content_range(res: &reqwest::Response) -> Option<(u64, Option<u64>)> {
    parse_range(res.headers().get(CONTENT_RANGE)?.to_str().ok()?)
}

fn parse_range(text: &str) -> Option<(u64, Option<u64>)> {
    let (range, total) = text.trim().strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

/// 弱标记（`W/"…"`）只说明内容差不多，不能用来续传
fn strong_etag(res: &reqwest::Response) -> Option<String> {
    let tag = res.headers().get(ETAG)?.to_str().ok()?;
    (!tag.starts_with("W/")).then(|| tag.to_string())
}

/// 下载时断了：连不上和下到一半断了分开说，都不带网址
fn net_error(err: reqwest::Error) -> AppError {
    if err.is_connect() {
        AppError::msg("连不上下载服务器，检查一下网络或代理")
    } else {
        AppError::msg("下载断了，再点一次会接着下")
    }
}

fn is_disk_full(err: &std::io::Error) -> bool {
    let full: &[i32] = if cfg!(windows) {
        // ERROR_DISK_FULL、ERROR_HANDLE_DISK_FULL
        &[112, 39]
    } else {
        // ENOSPC
        &[28]
    };
    err.raw_os_error().is_some_and(|code| full.contains(&code))
}

fn disk_stop(err: std::io::Error) -> Stop {
    Stop::Failed(if is_disk_full(&err) {
        // 半截的留着，腾出空间后接着下
        AppError::msg("磁盘空间不够，腾出一些空间后再试")
    } else {
        err.into()
    })
}

/// 先写到旁边再改名：写到一半断电也不会留下半个 JSON
fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, serde_json::to_vec(value)?)?;
    std::fs::rename(&tmp, path)
}

// ── 下好了、等着装的 ──

/// 下好的那个包是什么，重开软件后靠它接着显示「重启更新」
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Staged {
    pub version: String,
    /// 文件名（就在同一个目录里）
    pub file: String,
    pub url: String,
    pub signature: String,
    pub size: u64,
    pub info: UpdateInfo,
    /// 哪份清单说的
    pub source: String,
}

pub fn save_staged(dir: &Path, staged: &Staged) -> std::io::Result<()> {
    write_json(&dir.join(STAGED), staged)
}

/// 上次下好的包还能不能用：比现在新、文件在、大小对、重新验签通过
pub fn load_staged(dir: &Path, current: &str, pubkey: &str) -> Option<(Staged, PathBuf)> {
    let text = std::fs::read_to_string(dir.join(STAGED)).ok()?;
    let staged: Staged = serde_json::from_str(&text).ok()?;
    // 文件名只认自己会取的那个，不跟着 JSON 里写的跑到别的目录去
    if !super::is_newer(&staged.version, current) || staged.file != package_name(&staged.version) {
        return None;
    }
    let file = dir.join(&staged.file);
    if std::fs::metadata(&file).ok()?.len() != staged.size {
        return None;
    }
    if let Err(err) = verify(&file, pubkey, &staged.signature, &staged.version) {
        tracing::warn!("上次下好的更新包没通过验签，不要了：{err}");
        return None;
    }
    Some((staged, file))
}

/// 清掉更新目录里的东西，`keep` 那个版本的留着（下了一半的、下好的都算）。
/// 解开的临时文件夹一律清掉
pub fn clear(dir: &Path, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let name = keep.map(package_name);
    let staged_kept = keep.is_some_and(|v| {
        std::fs::read_to_string(dir.join(STAGED))
            .ok()
            .and_then(|s| serde_json::from_str::<Staged>(&s).ok())
            .is_some_and(|s| s.version == v)
    });
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        }
        let kept = match &name {
            Some(name) if file == *name || file == STAGED => staged_kept,
            Some(name) => file == format!("{name}.part") || file == format!("{name}.part.json"),
            None => false,
        };
        if !kept {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// 下了一半、还比现在新的版本（重开软件后留着接着下）
pub fn unfinished(dir: &Path, current: &str) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part.json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|s| serde_json::from_str::<PartInfo>(&s).ok())
        .map(|p| p.version)
        .filter(|v| super::is_newer(v, current))
        .reduce(|a, b| if super::is_newer(&b, &a) { b } else { a })
}

/// 分块读，不把整个包放进内存
pub fn read_chunks(path: &Path, mut each: impl FnMut(&[u8])) -> AppResult<()> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match file.read(&mut buf)? {
            0 => return Ok(()),
            n => each(&buf[..n]),
        }
    }
}

#[cfg(test)]
#[path = "download_tests.rs"]
mod tests;
