//! WebDAV 网盘同步（"账号同步"）：坚果云，或者用 Alist / CloudDrive2 之类挂成 WebDAV 的 115 等网盘。
//!
//! 网盘上的布局（`{文件夹}` 默认 `DATO-OCR`）：
//!
//! ```text
//! {文件夹}/group.json                      盐、Argon2 参数、校验块（盐不是秘密）
//! {文件夹}/items/{发出时间}-{设备}-{记录}.dcr  一条记录，用同步密码派生的密钥加密
//! {文件夹}/devices/{设备ID}.dcr             设备名、平台、最近在线时间（加密）
//! ```
//!
//! 网盘只看得到密文。各设备定时列 `items/`，没处理过的文件下载下来解密入库；
//! 自己发的文件只留最近 24 小时 / 100 个，删掉更早的，免得目录越来越大、列一次越来越慢。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use parking_lot::Mutex;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use crate::error::{AppError, AppResult};
use crate::net;
use crate::storage::now_ms;
use crate::sync::crypto::{self, KdfParams, SecretKey};
use crate::sync::record::SyncRecord;

const AAD_RECORD: &[u8] = b"dato-cor/webdav/record";
const AAD_CHECK: &[u8] = b"dato-cor/webdav/check";
const AAD_DEVICE: &[u8] = b"dato-cor/webdav/device";
/// 自己发的文件保留多久、最多几个
const KEEP_OWN_MS: i64 = 24 * 3600 * 1000;
const KEEP_OWN_MAX: usize = 100;
/// 别的设备不在了，它留下的文件最多留多久
const KEEP_ANY_MS: i64 = 7 * 24 * 3600 * 1000;
/// 新设备第一次同步，最多导入多少条、多久以内的
const FIRST_IMPORT: usize = 10;
const FIRST_IMPORT_MS: i64 = 24 * 3600 * 1000;
/// 发出时间和本机时间差多少以内算"刚复制的"（各设备时钟可能有偏差）
const FRESH_MS: i64 = 5 * 60 * 1000;
/// 下载的上限：一条记录（同步的图片最多 50MB，加密只多几十字节，留点余量）
const MAX_ITEM_BYTES: u64 = 64 * 1024 * 1024;
/// group.json、设备信息这类小文件
const MAX_SMALL_BYTES: u64 = 256 * 1024;
/// 列目录的回应（几百个文件名的 XML）
const MAX_LIST_BYTES: u64 = 8 * 1024 * 1024;
/// 同一条记录发了这么多次都没发出去（不是账号 / 限流这类该等的错），就不要了，免得堵住后面的
const SEND_TRIES: u32 = 5;
/// 同一个文件下载这么多次都失败，就当处理过了，不再每轮去碰它
const FETCH_TRIES: u32 = 5;
/// 连续失败时同步间隔逐次翻倍，最多拉长到这么久
const BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);

/// 网盘连接参数。
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub url: String,
    pub user: String,
    pub password: String,
    pub folder: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct Group {
    v: u32,
    salt: String,
    kdf: KdfParams,
    check: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DavDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub last_seen: i64,
}

pub struct Dav {
    client: reqwest::Client,
    /// 账号的 WebDAV 根地址
    root: url::Url,
    /// 同步文件夹，各级目录名
    folder: Vec<String>,
    base: url::Url,
    user: String,
    password: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

impl Dav {
    pub fn new(client: reqwest::Client, account: &Account) -> AppResult<Self> {
        let mut base = url::Url::parse(account.url.trim()).map_err(|_| {
            AppError::msg("WebDAV 地址格式不对，应该像 https://dav.jianguoyun.com/dav/")
        })?;
        if !matches!(base.scheme(), "http" | "https") {
            return Err(AppError::msg("WebDAV 地址要以 http:// 或 https:// 开头"));
        }
        // 统一成以 / 结尾，后面按路径段往上拼
        if !base.path().ends_with('/') {
            let p = format!("{}/", base.path());
            base.set_path(&p);
        }
        let root = base.clone();
        let folder: Vec<String> = account
            .folder
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if let Ok(mut segs) = base.path_segments_mut() {
            segs.pop_if_empty();
            for s in &folder {
                segs.push(s);
            }
            segs.push("");
        }
        Ok(Self {
            client,
            root,
            folder,
            base,
            user: account.user.clone(),
            password: account.password.clone(),
        })
    }

    /// `path` 相对同步文件夹，比如 `items/` 或 `group.json`。
    fn url(&self, path: &str) -> url::Url {
        let mut u = self.base.clone();
        if let Ok(mut segs) = u.path_segments_mut() {
            segs.pop_if_empty();
            for s in path.split('/') {
                segs.push(s);
            }
        }
        u
    }

    fn req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, self.url(path))
            .basic_auth(&self.user, Some(&self.password))
    }

    fn check(status: StatusCode, what: &str) -> AppResult<()> {
        match status {
            s if s.is_success() => Ok(()),
            StatusCode::UNAUTHORIZED => Err(AppError::Network(
                "WebDAV 账号或密码不对（坚果云要用「第三方应用管理」里生成的应用密码）".into(),
            )),
            StatusCode::FORBIDDEN => Err(AppError::Network(format!("{what}：没有权限"))),
            StatusCode::INSUFFICIENT_STORAGE => Err(AppError::Network("网盘空间不够了".into())),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => Err(
                AppError::Network("网盘请求太频繁被限流了，把同步间隔调大一点".into()),
            ),
            s => Err(AppError::Network(format!(
                "{what}失败：HTTP {}",
                s.as_u16()
            ))),
        }
    }

    pub async fn list(&self, path: &str) -> AppResult<Option<Vec<Entry>>> {
        let res = self
            .req(dav_method(b"PROPFIND")?, path)
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(
                r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/></d:prop></d:propfind>"#,
            )
            .send()
            .await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::check(res.status(), "列目录")?;
        let xml = String::from_utf8_lossy(&read_capped(res, MAX_LIST_BYTES).await?).into_owned();
        let own = self.url(path);
        let own = own.path().trim_end_matches('/');
        Ok(Some(
            parse_multistatus(&xml)
                .into_iter()
                .filter(|(href, _)| {
                    let p = href_path(href);
                    p.trim_end_matches('/') != own
                })
                .filter_map(|(href, is_dir)| {
                    let name = last_segment(&href)?;
                    Some(Entry { name, is_dir })
                })
                .collect(),
        ))
    }

    pub async fn mkcol(&self, path: &str) -> AppResult<()> {
        let res = self.req(dav_method(b"MKCOL")?, path).send().await?;
        // 405 = 已经存在
        if res.status() == StatusCode::METHOD_NOT_ALLOWED {
            return Ok(());
        }
        Self::check(res.status(), "建文件夹")
    }

    pub async fn put(&self, path: &str, body: Vec<u8>) -> AppResult<()> {
        Self::check(self.put_status(path, body).await?, "上传")
    }

    /// 上传，返回服务器回的状态码；连不上 / 没回应才是 Err。发记录时要按状态码决定重试还是丢掉
    async fn put_status(&self, path: &str, body: Vec<u8>) -> AppResult<StatusCode> {
        // 整个请求默认 90 秒就算超时；大图片（最大 50 MB）在慢的上行网络上传不完，每次都超时、每次都重传。
        // 按大小多给时间：每 50 KB 多 1 秒
        let timeout = Duration::from_secs(90 + body.len() as u64 / 50_000);
        let res = net::send(self.req(Method::PUT, path).timeout(timeout), body).await?;
        Ok(res.status())
    }

    /// 下载，最多收 `cap` 字节：网盘（或冒充网盘的服务器）回一个无穷大的文件也不会把内存吃光
    pub async fn get(&self, path: &str, cap: u64) -> AppResult<Option<Vec<u8>>> {
        let res = self.req(Method::GET, path).send().await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Self::check(res.status(), "下载")?;
        Ok(Some(read_capped(res, cap).await?))
    }

    pub async fn delete(&self, path: &str) -> AppResult<()> {
        let res = self.req(Method::DELETE, path).send().await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        Self::check(res.status(), "删除")
    }

    /// 连上网盘：检查账号、建好文件夹、用同步密码拿到内容密钥。
    /// 网盘上还没有同步数据就新建一组（第一台设备），有的话校验同步密码。
    pub async fn open_group(&self, sync_password: &str, kdf: KdfParams) -> AppResult<SecretKey> {
        if sync_password.chars().count() < 6 {
            return Err(AppError::msg("同步密码至少 6 位"));
        }
        // 先确认根地址能访问（账号密码对不对）
        let probe = Dav {
            client: self.client.clone(),
            root: self.root.clone(),
            folder: Vec::new(),
            base: self.root.clone(),
            user: self.user.clone(),
            password: self.password.clone(),
        };
        if probe.list("").await?.is_none() {
            return Err(AppError::Network("WebDAV 地址不存在，检查一下地址".into()));
        }
        // 同步文件夹一级一级建（MKCOL 不会自动建上级）
        for depth in 1..=self.folder.len() {
            probe.mkcol(&self.folder[..depth].join("/")).await?;
        }
        self.mkcol("items").await?;
        self.mkcol("devices").await?;
        if let Some(bytes) = self.get("group.json", MAX_SMALL_BYTES).await? {
            let group: Group = serde_json::from_slice(&bytes)
                .map_err(|_| AppError::msg("网盘上的 group.json 格式不对"))?;
            let salt = b64()
                .decode(&group.salt)
                .map_err(|_| AppError::msg("盐格式不对"))?;
            let password = sync_password.to_string();
            let key = tokio::task::spawn_blocking(move || {
                crypto::password_key(&password, &salt, group.kdf)
            })
            .await
            .map_err(|e| AppError::msg(e.to_string()))??;
            let check = b64()
                .decode(&group.check)
                .map_err(|_| AppError::msg("校验块格式不对"))?;
            crypto::open(&key, &check, AAD_CHECK)
                .map_err(|_| AppError::msg("同步密码不对（要和其他设备上设的一样）"))?;
            return Ok(key);
        }
        let salt = crypto::random_bytes(16);
        let password = sync_password.to_string();
        let salt2 = salt.clone();
        let key = tokio::task::spawn_blocking(move || crypto::password_key(&password, &salt2, kdf))
            .await
            .map_err(|e| AppError::msg(e.to_string()))??;
        let group = Group {
            v: 1,
            salt: b64().encode(&salt),
            kdf,
            check: b64().encode(crypto::seal(&key, b"dato-cor", AAD_CHECK)),
        };
        self.put("group.json", serde_json::to_vec_pretty(&group)?)
            .await?;
        Ok(key)
    }
}

/// 收完回应体，超过 `cap` 字节就放弃：先看 Content-Length，没写或写少了的边收边数
async fn read_capped(mut res: reqwest::Response, cap: u64) -> AppResult<Vec<u8>> {
    let too_big = || AppError::Network("网盘上的文件大得不正常，跳过".into());
    if res.content_length().is_some_and(|n| n > cap) {
        return Err(too_big());
    }
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if out.len() as u64 + chunk.len() as u64 > cap {
            return Err(too_big());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// 发记录时服务器回的错：这条记录本身不受欢迎（4xx 里除了账号、权限、限流这类过会儿可能就好的；
/// 507 空间不够也算——塞不进去的记录留着只会一直堵在队首）。这类直接丢掉，别的留着重试
fn drop_on(status: StatusCode) -> bool {
    status == StatusCode::INSUFFICIENT_STORAGE
        || status.is_client_error()
            && !matches!(
                status,
                StatusCode::UNAUTHORIZED
                    | StatusCode::FORBIDDEN
                    | StatusCode::REQUEST_TIMEOUT
                    | StatusCode::TOO_MANY_REQUESTS
            )
}

/// 连续失败 `fails` 次后，下一轮等多久：平常就是设定的间隔，失败一次翻一倍，最多 `BACKOFF_MAX`
/// （设定的间隔本来就更长的照旧）
fn backoff(interval: Duration, fails: u32) -> Duration {
    let grown = interval.saturating_mul(1u32 << fails.min(16));
    grown.min(BACKOFF_MAX).max(interval)
}

fn dav_method(name: &'static [u8]) -> AppResult<Method> {
    Method::from_bytes(name).map_err(|e| AppError::msg(e.to_string()))
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// 从 PROPFIND 的 multistatus 里取出 (href, 是不是文件夹)。不同服务器的命名空间前缀各不相同
/// （`d:` `D:` `lp1:` 或者没有前缀），这里只认标签的本地名。
pub fn parse_multistatus(xml: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = find_open(rest, "response") {
        let after = &rest[start..];
        let end = find_close(after, "response").unwrap_or(after.len());
        let block = &after[..end];
        if let Some(href) = tag_text(block, "href") {
            let is_dir = find_open(block, "collection").is_some();
            out.push((href, is_dir));
        }
        rest = &after[end.max(1)..];
    }
    out
}

fn tag_name(s: &str) -> &str {
    let end = s
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(s.len());
    &s[..end]
}

fn local_is(name: &str, local: &str) -> bool {
    name == local || name.rsplit(':').next() == Some(local) && name.contains(':')
}

fn find_open(s: &str, local: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find('<') {
        let at = from + i;
        let name = tag_name(&s[at + 1..]);
        if !name.starts_with('/') && local_is(name, local) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

fn find_close(s: &str, local: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find("</") {
        let at = from + i;
        let name = tag_name(&s[at + 2..]);
        if local_is(name, local) {
            return s[at..].find('>').map(|e| at + e + 1);
        }
        from = at + 2;
    }
    None
}

fn tag_text(block: &str, local: &str) -> Option<String> {
    let start = find_open(block, local)?;
    let open_end = start + block[start..].find('>')? + 1;
    let close = open_end + block[open_end..].find('<')?;
    Some(
        block[open_end..close]
            .trim()
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

fn href_path(href: &str) -> String {
    // href 可能是完整 URL，也可能只是路径
    url::Url::parse(href)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| href.to_string())
}

fn last_segment(href: &str) -> Option<String> {
    let path = href_path(href);
    let seg = path.trim_end_matches('/').rsplit('/').next()?;
    if seg.is_empty() {
        return None;
    }
    Some(percent_decode(seg))
}

fn percent_decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|v| v as u8);
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 文件名：`{发出时间 13 位}-{设备前 12 位}-{记录前 12 位}.dcr`
pub fn item_name(record: &SyncRecord, sender: &str) -> String {
    let short = |s: &str| -> String {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .take(12)
            .collect()
    };
    format!(
        "{:013}-{}-{}.dcr",
        record.sent_at.max(0),
        short(sender),
        short(&record.id)
    )
}

pub fn parse_item_name(name: &str) -> Option<(i64, String)> {
    let stem = name.strip_suffix(".dcr")?;
    let mut parts = stem.splitn(3, '-');
    let ts = parts.next()?.parse().ok()?;
    let sender = parts.next()?.to_string();
    parts.next()?;
    Some((ts, sender))
}

fn short_id(id: &str) -> String {
    id.chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect()
}

/// 一轮轮询要做的事：哪些文件是新的（按时间排好），哪些自己的旧文件该删。
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub fetch: Vec<String>,
    pub delete: Vec<String>,
}

pub fn plan(names: &[String], seen: &HashSet<String>, my_id: &str, now: i64, first: bool) -> Plan {
    let me = short_id(my_id);
    let mut items: Vec<(i64, String, &String)> = names
        .iter()
        .filter_map(|n| parse_item_name(n).map(|(ts, sender)| (ts, sender, n)))
        .collect();
    items.sort();
    let mut plan = Plan::default();
    let own: Vec<&(i64, String, &String)> = items.iter().filter(|(_, s, _)| *s == me).collect();
    let own_overflow = own.len().saturating_sub(KEEP_OWN_MAX);
    for (i, (ts, _, name)) in own.iter().enumerate() {
        if i < own_overflow || now - ts > KEEP_OWN_MS {
            plan.delete.push((*name).clone());
        }
    }
    for (ts, sender, name) in &items {
        if *sender != me && now - ts > KEEP_ANY_MS {
            plan.delete.push((*name).clone());
        }
    }
    let fresh: Vec<&String> = items
        .iter()
        .filter(|(ts, sender, name)| {
            *sender != me && !seen.contains(*name) && now - ts <= KEEP_ANY_MS
        })
        .map(|(_, _, n)| *n)
        .collect();
    plan.fetch = if first {
        // 新设备：只要最近一天里的最后几条，别把一周的历史全倒进来
        items
            .iter()
            .filter(|(ts, sender, _)| *sender != me && now - ts <= FIRST_IMPORT_MS)
            .map(|(_, _, n)| (*n).clone())
            .rev()
            .take(FIRST_IMPORT)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    } else {
        fresh.into_iter().cloned().collect()
    };
    plan
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebdavStatus {
    pub running: bool,
    pub last_sync: Option<i64>,
    pub error: Option<String>,
}

/// 收到的记录交给应用：`live` = 这是刚复制的，可以直接放进剪贴板。
/// 返回 false = 这次没收（正好切到离线了）：不能记成处理过，不然联网以后再也收不到
pub type OnRecord = Arc<dyn Fn(SyncRecord, bool) -> bool + Send + Sync>;
/// 已处理文件名的读写（存在数据库 kv 里，重启后不重复处理）
pub type SeenStore = Arc<dyn Fn(Option<&HashSet<String>>) -> Option<HashSet<String>> + Send + Sync>;

pub struct Config {
    pub account: Account,
    pub key: SecretKey,
    pub my_id: String,
    pub my_name: String,
    pub platform: String,
    pub interval: Duration,
}

/// 跑着的网盘同步。drop 时停。
pub struct Runner {
    outbox: Arc<Mutex<VecDeque<SyncRecord>>>,
    wake: Arc<Notify>,
    stop: watch::Sender<bool>,
    pub status: Arc<Mutex<WebdavStatus>>,
}

impl Runner {
    pub fn start(
        client: reqwest::Client,
        config: Config,
        on_record: OnRecord,
        seen: SeenStore,
    ) -> AppResult<Self> {
        let dav = Dav::new(client, &config.account)?;
        let outbox = Arc::new(Mutex::new(VecDeque::new()));
        let wake = Arc::new(Notify::new());
        let (stop, stop_rx) = watch::channel(false);
        let status = Arc::new(Mutex::new(WebdavStatus {
            running: true,
            ..Default::default()
        }));
        let worker = Worker {
            dav,
            config,
            outbox: outbox.clone(),
            wake: wake.clone(),
            status: status.clone(),
            on_record,
            seen_store: seen,
        };
        tauri::async_runtime::spawn(worker.run(stop_rx));
        Ok(Self {
            outbox,
            wake,
            stop,
            status,
        })
    }

    pub fn push(&self, record: SyncRecord) {
        let mut q = self.outbox.lock();
        if q.len() >= 50 {
            q.pop_front();
        }
        q.push_back(record);
        drop(q);
        self.wake.notify_one();
    }

    /// 马上同步一次
    pub fn poke(&self) {
        self.wake.notify_one();
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

/// 跨轮次记着的东西
#[derive(Default)]
struct Progress {
    /// 已处理过的文件名；None = 这台设备还没同步过
    seen: Option<HashSet<String>>,
    last_note: i64,
    /// 队首那条记录（按记录 ID）已经发失败了几次
    send_fail: Option<(String, u32)>,
    /// 下载失败过的文件各失败了几次（只记还在网盘上的）
    fetch_fail: HashMap<String, u32>,
}

struct Worker {
    dav: Dav,
    config: Config,
    outbox: Arc<Mutex<VecDeque<SyncRecord>>>,
    wake: Arc<Notify>,
    status: Arc<Mutex<WebdavStatus>>,
    on_record: OnRecord,
    seen_store: SeenStore,
}

impl Worker {
    async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut progress = Progress {
            seen: (self.seen_store)(None),
            ..Default::default()
        };
        // 连续失败了几轮：网盘出问题时别还按原来的频率去撞（坚果云之类会因此限流）
        let mut fails = 0u32;
        loop {
            if *stop.borrow() {
                break;
            }
            let result = tokio::select! {
                biased;
                _ = stop.changed() => break,
                result = self.tick(&mut progress) => result,
            };
            {
                let mut s = self.status.lock();
                match result {
                    Ok(()) => {
                        s.last_sync = Some(now_ms());
                        s.error = None;
                        fails = 0;
                    }
                    Err(err) => {
                        tracing::warn!("WebDAV 同步失败：{err}");
                        s.error = Some(crate::i18n::text(&err));
                        fails = fails.saturating_add(1);
                    }
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(backoff(self.config.interval, fails)) => {}
                _ = self.wake.notified() => {}
                _ = stop.changed() => {}
            }
        }
        self.status.lock().running = false;
    }

    async fn tick(&self, p: &mut Progress) -> AppResult<()> {
        // 同步传输中：界面出问题要自动重启时等这一轮传完（见 `webview_env`）
        let _work = crate::webview_env::working(crate::webview_env::Work::Sync);
        // 先把本机的发出去。发不出去也接着收：别因为一条记录卡住，别的设备发来的也收不到
        let mut send_err = self.send_outbox(p).await.err();

        let now = now_ms();
        if now - p.last_note > 3600 * 1000 {
            let note = DavDevice {
                device_id: self.config.my_id.clone(),
                name: self.config.my_name.clone(),
                platform: self.config.platform.clone(),
                last_seen: now,
            };
            let body = crypto::seal(&self.config.key, &serde_json::to_vec(&note)?, AAD_DEVICE);
            // 登记失败也不耽误收：下一轮再登记
            match self
                .dav
                .put(
                    &format!("devices/{}.dcr", short_id(&self.config.my_id)),
                    body,
                )
                .await
            {
                Ok(()) => p.last_note = now,
                Err(err) => {
                    send_err.get_or_insert(err);
                }
            }
        }

        let names: Vec<String> = self
            .dav
            .list("items")
            .await?
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.name)
            .collect();
        let first = p.seen.is_none();
        let known = p.seen.clone().unwrap_or_default();
        let plan = plan(&names, &known, &self.config.my_id, now, first);
        let mut next: HashSet<String> = known;
        if first {
            // 新设备只收最近几条，别的一开始就算处理过：不然下一轮不算「第一次」了，会把一周的历史全倒进来
            next.extend(names.iter().filter(|n| !plan.fetch.contains(n)).cloned());
        }
        let last = plan.fetch.last().cloned();
        let mut fetch_err = None;
        for name in &plan.fetch {
            let bytes = match self.dav.get(&format!("items/{name}"), MAX_ITEM_BYTES).await {
                Ok(Some(bytes)) => bytes,
                // 已经被删了（发的那台清理了旧文件）：当处理过
                Ok(None) => {
                    next.insert(name.clone());
                    continue;
                }
                // 这一个没下下来：跳过它接着处理后面的，下一轮再试；老是失败的（太大、坏文件）几次后就不管了
                Err(err) => {
                    tracing::warn!(name, "下载网盘上的记录失败：{err}");
                    let tries = p.fetch_fail.entry(name.clone()).or_insert(0);
                    *tries += 1;
                    if *tries >= FETCH_TRIES {
                        next.insert(name.clone());
                    }
                    fetch_err.get_or_insert(err);
                    continue;
                }
            };
            p.fetch_fail.remove(name);
            let record = match crypto::open(&self.config.key, &bytes, AAD_RECORD)
                .and_then(|b| SyncRecord::decode(&b))
            {
                Ok(r) => r,
                Err(err) => {
                    tracing::warn!(name, "网盘上的记录解不开：{err}");
                    next.insert(name.clone());
                    continue;
                }
            };
            let live =
                !first && Some(name) == last.as_ref() && (now - record.sent_at).abs() <= FRESH_MS;
            let mut done = next.clone();
            done.insert(name.clone());
            let (cb, store) = (self.on_record.clone(), self.seen_store.clone());
            // 收一条记一条，和收放在同一步里做：这一轮随时可能因为离线、退出被掐断，等到最后才记的话，
            // 收过的下次又收一遍，旧记录跳到历史最前面
            let taken = tokio::task::spawn_blocking(move || {
                let taken = cb(record, live);
                if taken {
                    store(Some(&done));
                }
                taken
            })
            .await;
            // 处理到一半崩了的也算处理过：留着的话每一轮都要崩一次
            if !taken.unwrap_or(true) {
                return Ok(());
            }
            next.insert(name.clone());
            p.seen = Some(next.clone());
        }
        for name in &plan.delete {
            if let Err(err) = self.dav.delete(&format!("items/{name}")).await {
                tracing::debug!(name, "删旧文件失败：{err}");
            }
        }
        // 只记还在网盘上的，集合不会越长越大
        let present: HashSet<&String> = names.iter().collect();
        next.retain(|n| present.contains(n));
        p.fetch_fail.retain(|n, _| present.contains(n) && !next.contains(n));
        if first || next != *p.seen.as_ref().unwrap_or(&HashSet::new()) {
            (self.seen_store)(Some(&next));
        }
        p.seen = Some(next);
        match send_err.or(fetch_err) {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// 把发件箱里的记录按顺序发出去，遇到发不出去的就停下（Err），留着下一轮再发。
    async fn send_outbox(&self, p: &mut Progress) -> AppResult<()> {
        loop {
            let Some(record) = self.outbox.lock().front().cloned() else {
                return Ok(());
            };
            let name = item_name(&record, &self.config.my_id);
            let body = crypto::seal(&self.config.key, &record.encode(), AAD_RECORD);
            let sent = self
                .dav
                .put_status(&format!("items/{name}"), body)
                .await
                .and_then(|status| {
                    if drop_on(status) {
                        Ok(Some(status))
                    } else {
                        Dav::check(status, "上传").map(|()| None)
                    }
                });
            match sent {
                // 发出去了
                Ok(None) => {
                    // 还没同步过的不记：记了就不算第一次同步，网盘上一周的历史会全倒进来。自己发的本来就不会再下
                    if let Some(seen) = &mut p.seen {
                        seen.insert(name);
                    }
                    p.send_fail = None;
                    self.pop_front(&record.id);
                }
                // 服务器明确不收这一条：丢掉，后面的接着发
                Ok(Some(status)) => {
                    tracing::warn!(
                        status = status.as_u16(),
                        "网盘不收这条记录，丢掉不再重发"
                    );
                    p.send_fail = None;
                    self.pop_front(&record.id);
                }
                Err(err) => {
                    let tries = match &mut p.send_fail {
                        Some((id, n)) if *id == record.id => {
                            *n += 1;
                            *n
                        }
                        other => {
                            *other = Some((record.id.clone(), 1));
                            1
                        }
                    };
                    if tries >= SEND_TRIES {
                        tracing::warn!("一条记录连发 {tries} 次都没发出去，丢掉：{err}");
                        p.send_fail = None;
                        self.pop_front(&record.id);
                    }
                    return Err(err);
                }
            }
        }
    }

    /// 发完（或放弃）队首那条：上传期间队列满了可能已经把它挤掉，所以按 ID 认，不是它就不动
    fn pop_front(&self, id: &str) {
        let mut q = self.outbox.lock();
        if q.front().is_some_and(|r| r.id == id) {
            q.pop_front();
        }
    }
}

/// 网盘上登记过的设备（设置页显示用）。
pub async fn devices(
    client: reqwest::Client,
    account: &Account,
    key: &SecretKey,
) -> AppResult<Vec<DavDevice>> {
    let dav = Dav::new(client, account)?;
    let mut out = Vec::new();
    for entry in dav.list("devices").await?.unwrap_or_default() {
        if entry.is_dir || !entry.name.ends_with(".dcr") {
            continue;
        }
        let Some(bytes) = dav
            .get(&format!("devices/{}", entry.name), MAX_SMALL_BYTES)
            .await?
        else {
            continue;
        };
        if let Ok(plain) = crypto::open(key, &bytes, AAD_DEVICE) {
            if let Ok(d) = serde_json::from_slice::<DavDevice>(&plain) {
                out.push(d);
            }
        }
    }
    out.sort_by_key(|d| -d.last_seen);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multistatus_with_various_prefixes() {
        let jianguo = r#"<?xml version="1.0" encoding="UTF-8"?>
<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/DATO-COR/items/</d:href>
<d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
<d:response><d:href>/dav/DATO-COR/items/0001700000000000-abc-def.dcr</d:href>
<d:propstat><d:prop><d:resourcetype/></d:prop></d:propstat></d:response></d:multistatus>"#;
        let r = parse_multistatus(jianguo);
        assert_eq!(r.len(), 2);
        assert!(r[0].1);
        assert!(!r[1].1);
        assert_eq!(
            last_segment(&r[1].0).as_deref(),
            Some("0001700000000000-abc-def.dcr")
        );

        let apache = r#"<?xml version="1.0"?><D:multistatus xmlns:D="DAV:" xmlns:lp1="DAV:">
<D:response><D:href>http://nas.local/dav/%E5%89%AA%E8%B4%B4/</D:href><D:propstat><D:prop>
<lp1:resourcetype><D:collection/></lp1:resourcetype></D:prop></D:propstat></D:response></D:multistatus>"#;
        let r = parse_multistatus(apache);
        assert_eq!(r.len(), 1);
        assert!(r[0].1);
        assert_eq!(last_segment(&r[0].0).as_deref(), Some("剪贴"));

        let bare = r#"<multistatus xmlns="DAV:"><response><href>/a/b.dcr</href><propstat><prop><resourcetype/></prop></propstat></response></multistatus>"#;
        assert_eq!(
            parse_multistatus(bare),
            vec![("/a/b.dcr".to_string(), false)]
        );
    }

    #[test]
    fn item_names_roundtrip() {
        let r = SyncRecord {
            id: "1b2c3d4e-5f60-7182-93a4-b5c6d7e8f900".into(),
            sent_at: 1_760_000_000_123,
            ..Default::default()
        };
        let name = item_name(&r, "0123456789abcdef0123");
        assert_eq!(name, "1760000000123-0123456789ab-1b2c3d4e5f60.dcr");
        assert_eq!(
            parse_item_name(&name),
            Some((1_760_000_000_123, "0123456789ab".to_string()))
        );
        assert_eq!(parse_item_name("group.json"), None);
    }

    #[test]
    fn plan_fetches_new_others_and_prunes_own() {
        let me = "aaaaaaaaaaaa";
        let now = 10 * 24 * 3600 * 1000;
        let n = |ts: i64, who: &str, id: &str| format!("{ts:013}-{who}-{id}.dcr");
        let names = vec![
            n(now - 1000, "bbbbbbbbbbbb", "x1"),
            n(now - 2000, "bbbbbbbbbbbb", "x0"),
            n(now - 500, me, "m1"),
            n(now - KEEP_OWN_MS - 1, me, "m0"),
            n(now - KEEP_ANY_MS - 1, "cccccccccccc", "old"),
        ];
        let seen: HashSet<String> = [names[1].clone()].into_iter().collect();
        let p = plan(&names, &seen, me, now, false);
        assert_eq!(p.fetch, vec![names[0].clone()]);
        assert!(p.delete.contains(&names[3]));
        assert!(p.delete.contains(&names[4]));
        assert!(!p.delete.contains(&names[2]));

        // 第一次：只拿最近一天里别人的，按时间顺序
        let p = plan(&names, &HashSet::new(), me, now, true);
        assert_eq!(p.fetch, vec![names[1].clone(), names[0].clone()]);
    }

    #[test]
    fn own_files_capped() {
        let me = "aaaaaaaaaaaa";
        let now = 1_000_000_000;
        let names: Vec<String> = (0..KEEP_OWN_MAX + 3)
            .map(|i| format!("{:013}-{me}-{i}.dcr", now - 1000 + i as i64))
            .collect();
        let p = plan(&names, &HashSet::new(), me, now, false);
        assert_eq!(p.delete.len(), 3);
        assert_eq!(p.delete[0], names[0]);
        assert!(p.fetch.is_empty());
    }
}
