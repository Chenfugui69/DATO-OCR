//! 本机加入了另一台电脑（主机）：配对、保持一条 SSE 长连接收记录、把本机的记录推上去。
//!
//! 主机的地址会变（DHCP），连不上时用 mDNS 按主机的设备 ID 重新找。

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, Notify};

use super::discovery;
use super::host::{auth_header, AAD_MEMBER_KEY, AAD_RECORD};
use crate::error::{AppError, AppResult};
use crate::net;
use crate::sync::crypto::{self, Handshake, SecretKey};
use crate::sync::record::SyncRecord;

/// 本机作为成员保存的凭据。
#[derive(Clone)]
pub struct Credentials {
    pub my_id: String,
    pub host_id: String,
    pub host_name: String,
    pub key: SecretKey,
    pub address: Option<SocketAddr>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberStatus {
    pub online: bool,
    pub address: Option<String>,
    pub error: Option<String>,
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        // 局域网直连，绝不能走代理
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        // 每次读的超时。主机 20 秒发一次保活、配对长轮询最多挂 25 秒，60 秒都没字节就是连接已经死了
        // （电脑睡眠、换了 Wi-Fi、主机异常退出没关连接），不设的话事件流会永远挂着、状态一直显示在线
        .read_timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairResponse {
    id: String,
    host_id: String,
    host_name: String,
    host_public_key: Option<String>,
    sas: Option<String>,
}

#[derive(Deserialize)]
struct RevealResponse {
    sas: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitResponse {
    status: String,
    sealed_key: Option<String>,
}

/// 在局域网里按设备码找主机，返回能连上的地址。`port` 是 mDNS 也找不到时扫网段用的端口。
pub async fn find_host(code: &str, port: u16) -> AppResult<(SocketAddr, String)> {
    let want = code.to_string();
    let found = tokio::task::spawn_blocking(move || {
        discovery::browse(Duration::from_secs(5), |f| f.code == want)
    })
    .await
    .map_err(|e| AppError::msg(e.to_string()))??;
    let client = http_client();
    for f in found.into_iter().filter(|f| f.code == code) {
        if let Some(addr) = reachable(&client, &f).await {
            return Ok((addr, f.device_id));
        }
    }
    // 组播过不去（两边开着代理软件的 TUN 模式、路由器挡组播）但直连是通的：把本机网段挨个问一遍
    if let Some(hit) = scan(port, |i| i.code == code).await {
        return Ok(hit);
    }
    Err(AppError::msg(
        "局域网里没找到这个设备码。确认两台设备连着同一个网络、主机打开了局域网同步；也可以手动填主机地址",
    ))
}

/// 按设备 ID 重新找主机的地址：先 mDNS，找不到（且 `scan`）再按 `port` 扫本机网段。
async fn rediscover(host_id: &str, port: u16, scan_subnet: bool) -> Option<SocketAddr> {
    let id = host_id.to_string();
    let found = tokio::task::spawn_blocking(move || {
        discovery::browse(Duration::from_secs(4), |f| f.device_id == id)
    })
    .await
    .ok()?
    .ok()?;
    let client = http_client();
    for f in found.into_iter().filter(|f| f.device_id == host_id) {
        if let Some(addr) = reachable(&client, &f).await {
            return Some(addr);
        }
    }
    if !scan_subnet {
        return None;
    }
    scan(port, |i| i.device_id == host_id).await.map(|(a, _)| a)
}

async fn reachable(client: &reqwest::Client, found: &discovery::Found) -> Option<SocketAddr> {
    let mine = discovery::own_ips();
    for &addr in &found.addrs {
        if mine.contains(&addr.ip()) {
            continue;
        }
        if probe(client, addr).await.as_deref() == Some(found.device_id.as_str()) {
            return Some(addr);
        }
    }
    None
}

/// 主机 `/api/info` 里用得到的部分
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    device_id: String,
    /// 旧版本的主机没有这一项
    #[serde(default)]
    code: String,
}

async fn info_at(client: &reqwest::Client, addr: SocketAddr, timeout: Duration) -> Option<Info> {
    let resp = client
        .get(format!("http://{addr}/api/info"))
        .timeout(timeout)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Info>().await.ok()
}

/// 问一下这个地址上的 DATO OCR 是哪台设备（设备 ID）；连不上返回 None。
pub async fn probe(client: &reqwest::Client, addr: SocketAddr) -> Option<String> {
    info_at(client, addr, Duration::from_secs(2))
        .await
        .map(|i| i.device_id)
}

/// mDNS 找不到时的退路：本机所在的每个局域网 /24 网段，挨个问 `port` 上的 `/api/info`，
/// 第一个 `want` 认的就是。全部并发，连不上的地址很快就超时，一个网段一两秒扫完。
/// 代理软件的虚拟网段（198.18）、链路本地（169.254）不扫。
async fn scan(port: u16, want: impl Fn(&Info) -> bool) -> Option<(SocketAddr, String)> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_millis(800))
        .build()
        .ok()?;
    let mine = discovery::own_ips();
    let mut targets: Vec<SocketAddr> = Vec::new();
    for ip in discovery::local_ips() {
        let std::net::IpAddr::V4(v4) = ip else { continue };
        if discovery::rank(ip) > 3 || v4.is_link_local() {
            continue;
        }
        let [a, b, c, _] = v4.octets();
        for d in 1..=254u8 {
            let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d));
            let addr = SocketAddr::new(ip, port);
            if !mine.contains(&ip) && !targets.contains(&addr) {
                targets.push(addr);
            }
        }
    }
    let mut tasks = tokio::task::JoinSet::new();
    for addr in targets {
        let client = client.clone();
        tasks.spawn(async move {
            info_at(&client, addr, Duration::from_millis(1500))
                .await
                .map(|i| (addr, i))
        });
    }
    while let Some(done) = tasks.join_next().await {
        if let Ok(Some((addr, info))) = done {
            if want(&info) {
                tasks.abort_all();
                tracing::info!(%addr, "mDNS 没找到，扫网段找到了主机");
                return Some((addr, info.device_id));
            }
        }
    }
    None
}

/// 配对：申请加入、等主机同意。`on_sas` 拿到核对数字时调用（界面显示出来让用户和主机比对）。
pub async fn pair(
    addr: SocketAddr,
    code: &str,
    my_id: &str,
    my_name: &str,
    platform: &str,
    on_sas: impl Fn(&str),
) -> AppResult<Credentials> {
    let client = http_client();
    let code = super::host::normalize_code(code);
    let hs = Handshake::new();
    let my_pub = hs.public();
    // 先只交公钥的承诺：主机（或冒充主机的人）得先亮出自己的公钥，才看得到本机的。
    // 不交公钥本体、也不退回旧版的直接交公钥：那样冒充主机的人能看着本机公钥在本地反复换密钥凑核对数字
    let res = client
        .post(format!("http://{addr}/api/pair/request"))
        .timeout(Duration::from_secs(10))
        .json(&serde_json::json!({
            "code": code,
            "name": my_name,
            "platform": platform,
            "kind": "desktop",
            "deviceId": my_id,
            "commitment": B64.encode(crypto::pair_commitment(&my_pub)),
        }))
        .send()
        .await?;
    if !res.status().is_success() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        // 旧版主机不认承诺，只会说缺少公钥
        if status == reqwest::StatusCode::BAD_REQUEST && text == "缺少公钥" {
            return Err(AppError::msg(
                "主机上的 DATO OCR 版本太旧，先把主机更新到最新版再加入",
            ));
        }
        return Err(AppError::msg(if text.is_empty() {
            "主机拒绝了申请".to_string()
        } else {
            text
        }));
    }
    let resp: PairResponse = res.json().await?;
    let host_pub = resp
        .host_public_key
        .and_then(|k| B64.decode(k).ok())
        .ok_or_else(|| AppError::msg("主机没有返回公钥"))?;
    // 这一步就给出核对数字的，是不认承诺的主机（或者有人在冒充）
    if resp.sas.is_some() {
        return Err(AppError::msg(
            "主机的配对方式不对，可能有人在冒充主机，已停止",
        ));
    }
    let session = hs.finish(
        &host_pub,
        &crypto::pair_transcript(&my_pub, &host_pub, &code),
        crypto::SAS_DIGITS,
    )?;
    // 拿到了主机公钥，再交出自己的公钥本体
    let res = client
        .post(format!("http://{addr}/api/pair/reveal"))
        .timeout(Duration::from_secs(10))
        .json(&serde_json::json!({
            "id": resp.id,
            "publicKey": B64.encode(my_pub),
        }))
        .send()
        .await?;
    if !res.status().is_success() {
        let text = res.text().await.unwrap_or_default();
        return Err(AppError::msg(if text.is_empty() {
            "主机拒绝了申请".to_string()
        } else {
            text
        }));
    }
    let revealed: RevealResponse = res.json().await?;
    if revealed.sas != session.sas {
        return Err(AppError::msg(
            "两边的核对数字对不上，可能有人在冒充主机，已停止",
        ));
    }
    on_sas(&session.sas);

    for _ in 0..12 {
        let wait: WaitResponse = client
            .get(format!("http://{addr}/api/pair/wait"))
            .query(&[("id", resp.id.as_str())])
            .timeout(Duration::from_secs(40))
            .send()
            .await?
            .json()
            .await?;
        match wait.status.as_str() {
            "pending" => continue,
            "approved" => {
                let sealed = wait
                    .sealed_key
                    .and_then(|k| B64.decode(k).ok())
                    .ok_or_else(|| AppError::msg("主机没有返回密钥"))?;
                let key: SecretKey = crypto::open(&session.key, &sealed, AAD_MEMBER_KEY)?
                    .try_into()
                    .map_err(|_| AppError::msg("密钥长度不对"))?;
                return Ok(Credentials {
                    my_id: my_id.to_string(),
                    host_id: resp.host_id,
                    host_name: resp.host_name,
                    key,
                    address: Some(addr),
                });
            }
            "denied" => return Err(AppError::msg("主机拒绝了加入")),
            _ => return Err(AppError::msg("申请已过期，请重新输入设备码")),
        }
    }
    Err(AppError::msg("等太久了，主机一直没有处理申请"))
}

type OnRecord = Arc<dyn Fn(SyncRecord) + Send + Sync>;
type OnAddress = Arc<dyn Fn(SocketAddr) + Send + Sync>;

/// 跑着的成员连接。drop 时断开。
pub struct Member {
    status: Arc<Mutex<MemberStatus>>,
    outbox: Arc<Mutex<VecDeque<SyncRecord>>>,
    wake: Arc<Notify>,
    kick: Arc<Notify>,
    stop: watch::Sender<bool>,
}

const OUTBOX_MAX: usize = 20;
/// 主机推来的一个 SSE 事件最大多少：同步的图片最多 50MB，base64 之后大约 ×1.37，再留点余量。
/// 超过这个还没凑出一个完整事件，说明对面不对劲，断开重连，别让缓冲无限涨
const MAX_EVENT_BYTES: usize = 50 * 1024 * 1024 * 14 / 10 + 1024 * 1024;
/// 主机不在线时，第一次重新找之前等多久；之后每次没找到翻倍，最多 `DISCOVER_MAX`
const DISCOVER_FIRST: Duration = Duration::from_secs(40);
const DISCOVER_MAX: Duration = Duration::from_secs(20 * 60);
/// 前几轮重新找时连本机网段一起扫（254 个地址的并发请求），之后只用 mDNS，除非被叫醒（唤醒 / 用户重连）
const SCAN_ROUNDS: u32 = 3;

impl Member {
    pub fn start(creds: Credentials, on_record: OnRecord, on_address: OnAddress) -> Self {
        let status = Arc::new(Mutex::new(MemberStatus::default()));
        let outbox = Arc::new(Mutex::new(VecDeque::new()));
        let wake = Arc::new(Notify::new());
        let kick = Arc::new(Notify::new());
        let (stop, stop_rx) = watch::channel(false);
        let ctx = Ctx {
            creds,
            status: status.clone(),
            outbox: outbox.clone(),
            wake: wake.clone(),
            kick: kick.clone(),
            on_record,
            on_address,
            client: http_client(),
        };
        // 离线或停用同步时，发现主机、连接和发送也要能立刻取消。
        let mut stopped = stop_rx.clone();
        tauri::async_runtime::spawn(async move {
            tokio::select! {
                biased;
                _ = stopped.changed() => {},
                _ = run(ctx, stop_rx) => {},
            }
        });
        Self {
            status,
            outbox,
            wake,
            kick,
            stop,
        }
    }

    /// 睡眠唤醒、用户手动重连：别等退避了，马上重新找主机（连网段一起扫）
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    pub fn status(&self) -> MemberStatus {
        self.status.lock().clone()
    }

    /// 推一条记录给主机（连着就马上发，断着就攒着，连上再发）。
    pub fn push(&self, record: SyncRecord) {
        let mut q = self.outbox.lock();
        if q.len() >= OUTBOX_MAX {
            q.pop_front();
        }
        q.push_back(record);
        drop(q);
        self.wake.notify_one();
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

struct Ctx {
    creds: Credentials,
    status: Arc<Mutex<MemberStatus>>,
    outbox: Arc<Mutex<VecDeque<SyncRecord>>>,
    wake: Arc<Notify>,
    kick: Arc<Notify>,
    on_record: OnRecord,
    on_address: OnAddress,
    client: reqwest::Client,
}

impl Ctx {
    fn set_status(&self, online: bool, address: Option<SocketAddr>, error: Option<String>) {
        *self.status.lock() = MemberStatus {
            online,
            address: address.map(|a| a.to_string()),
            error,
        };
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        req.header("x-dato-device", &self.creds.my_id).header(
            "x-dato-auth",
            auth_header(&self.creds.my_id, &self.creds.key),
        )
    }

    async fn send(&self, addr: SocketAddr, record: &SyncRecord) -> AppResult<()> {
        let body = crypto::seal(&self.creds.key, &record.encode(), AAD_RECORD);
        let request = self
            .auth(self.client.post(format!("http://{addr}/api/m/push")))
            .timeout(Duration::from_secs(30));
        let res = net::send(request, body).await?;
        if !res.status().is_success() {
            return Err(AppError::Network(format!("主机返回 {}", res.status())));
        }
        Ok(())
    }

    async fn flush(&self, addr: SocketAddr) -> AppResult<()> {
        // 同步传输中：界面出问题要自动重启时等这一轮传完（见 `webview_env`）
        let _work = crate::webview_env::working(crate::webview_env::Work::Sync);
        loop {
            let Some(record) = self.outbox.lock().front().cloned() else {
                return Ok(());
            };
            self.send(addr, &record).await?;
            self.outbox.lock().pop_front();
        }
    }

    fn handle_event(&self, event: &str, data: &str) {
        if event != "record" {
            return;
        }
        let record = B64
            .decode(data.trim())
            .map_err(|e| AppError::msg(e.to_string()))
            .and_then(|b| crypto::open(&self.creds.key, &b, AAD_RECORD))
            .and_then(|b| SyncRecord::decode(&b));
        match record {
            Ok(r) => {
                let cb = self.on_record.clone();
                tauri::async_runtime::spawn_blocking(move || cb(r));
            }
            Err(err) => tracing::warn!("主机推来的记录解不开：{err}"),
        }
    }
}

async fn run(ctx: Ctx, mut stop: watch::Receiver<bool>) {
    let mut addr = ctx.creds.address;
    let mut failures = 0u32;
    // 重新找主机的退避：主机关机 / 不在这个网络时，别每半分钟就 mDNS + 扫一遍网段，一直扫下去
    let mut lost_rounds = 0u32;
    let mut next_discover = tokio::time::Instant::now();
    // 这一轮找的时候要不要扫网段（刚启动、被叫醒时要）
    let mut thorough = true;
    loop {
        if *stop.borrow() {
            break;
        }
        if (addr.is_none() || failures >= 2) && tokio::time::Instant::now() >= next_discover {
            let scan_subnet = thorough || lost_rounds < SCAN_ROUNDS;
            thorough = false;
            match rediscover(
                &ctx.creds.host_id,
                ctx.creds.address.map_or(discovery::DEFAULT_PORT, |a| a.port()),
                scan_subnet,
            )
            .await
            {
                Some(found) => {
                    if addr != Some(found) {
                        (ctx.on_address)(found);
                    }
                    addr = Some(found);
                    failures = 0;
                    lost_rounds = 0;
                }
                None => {
                    lost_rounds = lost_rounds.saturating_add(1);
                    let delay = DISCOVER_FIRST
                        .saturating_mul(1u32 << (lost_rounds - 1).min(10))
                        .min(DISCOVER_MAX);
                    next_discover = tokio::time::Instant::now() + delay;
                }
            }
        }
        let result = match addr {
            Some(a) => session(&ctx, a, &mut stop).await,
            None => Err(AppError::msg("局域网里找不到主机")),
        };
        if *stop.borrow() {
            break;
        }
        // 这一轮连上过（后来断了、出错了也算）：主机在，退避都复位，下次找不到时照常马上找、连网段一起扫
        if ctx.status.lock().online {
            failures = 0;
            lost_rounds = 0;
            next_discover = tokio::time::Instant::now();
        }
        let (error, wait) = match result {
            Ok(()) => (None, 1),
            Err(AppError::Msg(m)) if m == "unauthorized" => {
                (Some("主机已经移除了本机，请重新加入".to_string()), 60)
            }
            Err(err) => {
                failures += 1;
                (Some(err.to_string()), (2u64 << failures.min(4)).min(30))
            }
        };
        ctx.set_status(false, addr, error);
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            _ = stop.changed() => {}
            _ = ctx.kick.notified() => {
                // 唤醒 / 手动重连：马上重新找，连网段一起扫
                lost_rounds = 0;
                next_discover = tokio::time::Instant::now();
                thorough = true;
                failures = failures.max(2);
            }
        }
    }
    ctx.set_status(false, None, None);
}

/// 一次连接：开 SSE，边收边把攒着的记录推上去，断了就返回。
async fn session(ctx: &Ctx, addr: SocketAddr, stop: &mut watch::Receiver<bool>) -> AppResult<()> {
    let res = ctx
        .auth(ctx.client.get(format!("http://{addr}/api/m/events")))
        .send()
        .await?;
    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AppError::msg("unauthorized"));
    }
    if !res.status().is_success() {
        return Err(AppError::Network(format!("主机返回 {}", res.status())));
    }
    ctx.set_status(true, Some(addr), None);
    tracing::info!(%addr, "已连上同步主机");
    if let Err(err) = ctx.flush(addr).await {
        tracing::warn!("推送攒着的记录失败：{err}");
    }
    let mut stream = res.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    // `buf` 前面这么多字节已经找过、里面没有事件分隔：大图一块块来时不用每块都从头扫
    let mut scanned = 0usize;
    loop {
        tokio::select! {
            chunk = stream.next() => {
                let Some(chunk) = chunk else { return Ok(()) };
                buf.extend_from_slice(&chunk?);
                loop {
                    // 往回让 3 个字节：分隔符（最长 \r\n\r\n）可能被切在两块中间
                    let from = scanned.saturating_sub(3);
                    let Some(end) = find_event_end(&buf[from..]).map(|e| from + e) else {
                        scanned = buf.len();
                        break;
                    };
                    let raw: Vec<u8> = buf.drain(..end).collect();
                    scanned = 0;
                    let text = String::from_utf8_lossy(&raw);
                    let (event, data) = parse_event(&text);
                    ctx.handle_event(&event, &data);
                }
                if buf.len() > MAX_EVENT_BYTES {
                    return Err(AppError::Network("主机推来的数据大得不正常，断开重连".into()));
                }
            }
            _ = ctx.wake.notified() => {
                if let Err(err) = ctx.flush(addr).await {
                    tracing::warn!("推送记录失败：{err}");
                    return Err(err);
                }
            }
            _ = stop.changed() => return Ok(()),
        }
    }
}

/// SSE 事件之间是一个空行。返回这个事件（含分隔）结束的位置。
fn find_event_end(buf: &[u8]) -> Option<usize> {
    let lf = buf.windows(2).position(|w| w == b"\n\n").map(|i| i + 2);
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn parse_event(text: &str) -> (String, String) {
    let mut event = "message".to_string();
    let mut data = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("event:") {
            event = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(v.strip_prefix(' ').unwrap_or(v));
        }
    }
    (event, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_framing() {
        let buf = b"event: record\ndata: abc\n\n: keep-alive\n\nevent: x".to_vec();
        let end = find_event_end(&buf).unwrap();
        let (e, d) = parse_event(std::str::from_utf8(&buf[..end]).unwrap());
        assert_eq!((e.as_str(), d.as_str()), ("record", "abc"));
        let rest = &buf[end..];
        let end2 = find_event_end(rest).unwrap();
        assert_eq!(
            parse_event(std::str::from_utf8(&rest[..end2]).unwrap()).1,
            ""
        );
        assert!(find_event_end(&rest[end2..]).is_none());
    }
}
