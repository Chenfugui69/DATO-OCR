//! 邮箱验证码：用 IMAP 连着邮箱的收件箱，新邮件一到就看里面有没有验证码。Windows、macOS 是同一套。
//!
//! - 只读：收件箱用 EXAMINE 打开、正文用 BODY.PEEK 取，不改"已读"，不删不移。
//! - 只看连上之后新到的邮件（记住当时最大的 UID），不翻以前的。断线重连后补看断开期间到的，
//!   但太旧的（超过 `FRESH`）不要：验证码早过期了。
//! - 邮件内容只在内存里过一遍，认出验证码才把主题和开头一小段存进历史（和短信一样），别的不留、不写日志。
//! - 服务器支持 IDLE 就挂着等推送（几秒内到），不支持的隔一会儿问一次。
//! - 密码（授权码 / 应用专用密码）加密存在密钥表里，不进设置文件，不参与多端同步。

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use native_tls::{TlsConnector, TlsStream};
use parking_lot::Mutex;
use serde::Serialize;
use tauri::AppHandle;

use super::{mail_text, Found};
use crate::error::{AppError, AppResult};
use crate::settings::MailCodeSettings;
use crate::state::state;
use crate::storage::secrets;

/// 密钥表里的键
pub const SECRET: &str = "mail.password";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 平常一问一答等多久
const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// IDLE 最多挂这么久就重新挂一次：路由器会掐掉长时间没动静的连接，隔几分钟动一下才稳
const IDLE_ROUND: Duration = Duration::from_secs(4 * 60);
/// 服务器不支持 IDLE 时多久问一次
const POLL_EVERY: Duration = Duration::from_secs(15);
/// 到了这么久的邮件不看了
const FRESH: Duration = Duration::from_secs(10 * 60);
/// 超过这么大的邮件不取（验证码邮件都很小）
const MAX_MAIL_BYTES: u32 = 400 * 1024;
/// 断线后第一次重连等多久，之后每次翻倍，最长 `RETRY_MAX`
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(5 * 60);

type Session = imap::Session<Wire<TlsStream<TcpStream>>>;

/// 连接外面套的一层：发 ID 命令期间把服务器回的 `* ID (...)` 那一行滤掉。
///
/// 用的 IMAP 库（imap 2.4 / imap-proto 0.10）不认识这种回应：读到它就当出错返回，ID 命令自己的
/// 结束行（`a3 OK`）留在连接里没读走。下一条命令（打开收件箱，`a4`）读到的是这行旧的，标签对不上，
/// 库里的断言直接崩掉（用户在 Gmail 上点"测试连接"报过 `left: [97, 51] right: [97, 52]`）。
/// 那一行本来就用不上，在它进库之前扔掉，ID 命令就能正常收尾。只在发 ID 时打开，
/// 免得误伤邮件正文里恰好以 `* ID ` 开头的行。
pub struct Wire<S> {
    inner: S,
    filter: Arc<AtomicBool>,
    /// 已经从连接上读到、还没凑成整行的字节（只在过滤时用）
    pending: Vec<u8>,
    /// 过滤完、等着交给库的字节
    ready: Vec<u8>,
}

impl<S> Wire<S> {
    fn new(inner: S, filter: Arc<AtomicBool>) -> Self {
        Self {
            inner,
            filter,
            pending: Vec::new(),
            ready: Vec::new(),
        }
    }

    fn hand_out(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.ready.len());
        out[..n].copy_from_slice(&self.ready[..n]);
        self.ready.drain(..n);
        n
    }
}

impl<S: Read> Read for Wire<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.ready.is_empty() {
                return Ok(self.hand_out(out));
            }
            if !self.filter.load(Ordering::SeqCst) {
                if self.pending.is_empty() {
                    return self.inner.read(out);
                }
                self.ready.append(&mut self.pending);
                continue;
            }
            if let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                if !line.starts_with(b"* ID ") {
                    self.ready.extend_from_slice(&line);
                }
                continue;
            }
            let mut chunk = [0u8; 4096];
            let n = self.inner.read(&mut chunk)?;
            if n == 0 {
                // 连接断了：剩下的半行原样交出去，让库自己报错
                self.ready.append(&mut self.pending);
                if self.ready.is_empty() {
                    return Ok(0);
                }
                continue;
            }
            self.pending.extend_from_slice(&chunk[..n]);
        }
    }
}

impl<S: Write> Write for Wire<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl imap::extensions::idle::SetReadTimeout for Wire<TlsStream<TcpStream>> {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> imap::Result<()> {
        // 库在 IDLE 等完之后把读超时清成"不限"，紧接着才发 DONE、读收尾的那一行。服务器那时候
        // 不回（连接半死），这一读就永远卡住，线程连"被叫停"都看不到。所以"不限"一律换成平常的超时
        self.inner
            .get_ref()
            .set_read_timeout(Some(timeout.unwrap_or(IO_TIMEOUT)))
            .map_err(imap::Error::Io)
    }
}

/// 每次重新配置加一；后台线程发现自己的号过期了就退出
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// 当前连接的套接字（另一个句柄）：要它马上停下 / 重连时把它关掉，卡在读上的后台线程立刻返回
static SOCKET: Mutex<Option<TcpStream>> = Mutex::new(None);
/// 设置页「测试连接」的那条，只有切到离线才关它：平常改设置、睡眠唤醒不该打断它
static TEST_SOCKET: Mutex<Option<TcpStream>> = Mutex::new(None);
static STATUS: Mutex<Status> = Mutex::new(Status::Off);

/// 设置页上显示的连接状态
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    /// 没开
    Off,
    /// 开了但邮箱或密码还没填
    Incomplete,
    /// 离线模式下不连
    Offline,
    Connecting,
    Connected,
    /// 连不上 / 登录不了，过一会儿自动再试
    Error {
        message: String,
    },
}

pub fn status() -> Status {
    STATUS.lock().clone()
}

fn set_status(generation: u64, status: Status) {
    if alive(generation) {
        *STATUS.lock() = status;
    }
}

fn alive(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

/// 连哪台服务器
#[derive(Clone, Debug, PartialEq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    /// 先明文连上再升级加密（STARTTLS）；false = 一上来就是加密的
    pub starttls: bool,
}

impl Endpoint {
    /// 本机回环地址：Proton Mail Bridge 这类本机网关用的是自己签的证书，没法按域名验证，只对本机地址放行
    fn loopback(&self) -> bool {
        matches!(self.host.as_str(), "127.0.0.1" | "localhost" | "::1")
    }
}

/// 按设置算出服务器地址。预设的几家是定死的；Proton 走本机的 Proton Mail Bridge。
pub fn endpoint(cfg: &MailCodeSettings) -> AppResult<Endpoint> {
    let tls = |host: &str| Endpoint {
        host: host.into(),
        port: 993,
        starttls: false,
    };
    Ok(match cfg.provider.as_str() {
        "qq" => tls("imap.qq.com"),
        "163" => tls("imap.163.com"),
        "gmail" => tls("imap.gmail.com"),
        "icloud" => tls("imap.mail.me.com"),
        "proton" => Endpoint {
            host: "127.0.0.1".into(),
            port: if cfg.port == 0 { 1143 } else { cfg.port },
            starttls: true,
        },
        _ => {
            if cfg.host.is_empty() {
                return Err(AppError::msg("还没填邮箱服务器地址"));
            }
            let starttls = cfg.security == "starttls";
            Endpoint {
                host: cfg.host.clone(),
                port: match cfg.port {
                    0 if starttls => 143,
                    0 => 993,
                    port => port,
                },
                starttls,
            }
        }
    })
}

/// 微软的个人邮箱（Outlook、Hotmail、Live、MSN，各国的后缀都算）
fn microsoft(address: &str) -> bool {
    let Some((_, domain)) = address.trim().rsplit_once('@') else { return false };
    let domain = domain.to_ascii_lowercase();
    let Some((name, suffix)) = domain.split_once('.') else { return false };
    // 后缀只认 com、fr、co.uk、com.au 这种，免得把别人家的 live.某公司.com 也算进来
    let country = |s: &str| s.len() == 2 && s.bytes().all(|b| b.is_ascii_lowercase());
    let known = match suffix.split_once('.') {
        None => suffix == "com" || country(suffix),
        Some((kind, rest)) => matches!(kind, "com" | "co") && country(rest),
    };
    known && matches!(name, "outlook" | "hotmail" | "live" | "msn")
}

/// 微软的邮箱连不上时换成这一句：它不收密码（授权码也一样），再怎么检查地址和授权码都没用
const MICROSOFT: &str = "微软已不支持密码登录，Outlook、Hotmail 这类邮箱这里暂时连不了";

fn password(app: &AppHandle) -> Option<String> {
    secrets::get(&state(app).db, SECRET).ok().flatten()
}

/// 存 / 清掉邮箱密码，然后按新的重连。
pub fn set_password(app: &AppHandle, value: Option<&str>) -> AppResult<()> {
    secrets::set(&state(app).db, SECRET, value)?;
    reconfigure(app);
    Ok(())
}

pub fn has_password(app: &AppHandle) -> bool {
    password(app).is_some()
}

/// 按当前设置重新来过：停掉原来的连接，该连的话另起一条。启动时、改了设置 / 密码 / 离线模式时调用。
pub fn reconfigure(app: &AppHandle) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    hang_up(&SOCKET);
    let st = state(app);
    let (cfg, offline) = {
        let s = st.settings.read();
        (s.clipboard.mail_codes.clone(), s.general.offline_mode)
    };
    if offline {
        hang_up(&TEST_SOCKET);
    }
    let start = if !cfg.enabled {
        Err(Status::Off)
    } else if offline {
        Err(Status::Offline)
    } else {
        match (password(app), endpoint(&cfg)) {
            (Some(password), Ok(endpoint)) if !cfg.address.is_empty() => Ok((endpoint, password)),
            _ => Err(Status::Incomplete),
        }
    };
    // 取密码可能在钥匙串的授权框上停了很久，这期间用户又改过设置的话，后来的那次说了算（`set_status`、`run` 都认编号）
    match start {
        Err(status) => set_status(generation, status),
        Ok((endpoint, password)) => {
            set_status(generation, Status::Connecting);
            let app = app.clone();
            let _ = std::thread::Builder::new()
                .name("otp-mail".into())
                // 解析邮件（mailparse 递归拆多段）和 TLS 都吃栈，默认 2MB 不够稳，给足
                .stack_size(8 * 1024 * 1024)
                .spawn(move || run(&app, generation, &endpoint, &cfg.address, &password));
        }
    }
}

/// 睡眠唤醒、换了网络之后：原来的连接多半已经死了，但要等到超时才知道。直接关掉，后台线程马上重连。
pub fn kick() {
    hang_up(&SOCKET);
}

fn hang_up(line: &Mutex<Option<TcpStream>>) {
    if let Some(socket) = line.lock().take() {
        let _ = socket.shutdown(std::net::Shutdown::Both);
    }
}

/// 一次连接怎么从外面停下来
struct Leash<'a> {
    /// 套接字登记在哪：TCP 一连上就放进去，握手、登录卡住的时候也关得掉
    line: &'a Mutex<Option<TcpStream>>,
    /// 还要不要接着连。发账号和授权码之前再问一次
    wanted: &'a dyn Fn() -> AppResult<()>,
}

/// 设置页的"测试连接"：用填的账号连一次、登录、打开收件箱。`password` 没给就用已经存着的。
pub fn test(
    app: &AppHandle,
    cfg: &MailCodeSettings,
    password_input: Option<&str>,
) -> AppResult<()> {
    let result = try_account(app, cfg, password_input);
    *TEST_SOCKET.lock() = None;
    // 测到一半切到离线，连接是我们自己断的：别说成服务器的毛病
    result.map_err(|err| crate::net::require_online(app).err().unwrap_or(err))
}

fn try_account(app: &AppHandle, cfg: &MailCodeSettings, password_input: Option<&str>) -> AppResult<()> {
    crate::net::require_online(app)?;
    if cfg.address.trim().is_empty() {
        return Err(AppError::msg("还没填邮箱地址"));
    }
    // 服务器地址也还没填：别让人去找了，找到也连不上
    if microsoft(&cfg.address) && endpoint(cfg).is_err() {
        return Err(AppError::msg(MICROSOFT));
    }
    let password = password_input
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| password(app))
        .ok_or_else(|| AppError::msg("还没填邮箱密码"))?;
    let endpoint = endpoint(cfg)?;
    let leash = Leash {
        line: &TEST_SOCKET,
        wanted: &|| crate::net::require_online(app),
    };
    let (mut session, _socket) = connect(&endpoint, cfg.address.trim(), &password, &leash)?;
    match session.examine("INBOX") {
        Ok(_) => {
            let _ = session.logout();
            Ok(())
        }
        Err(e) => {
            // 服务器正常回了 NO / BAD：会话还是好的，可以礼貌地登出。别的错（超时、断线、回应读了一半）
            // 之后连接上还留着没读走的旧回应，再发 LOGOUT 会读到旧标签、撞上库里的断言，直接丢掉连接
            if server_refused(&e) {
                let _ = session.logout();
            }
            Err(explain(&e, &endpoint))
        }
    }
}

fn run(app: &AppHandle, generation: u64, endpoint: &Endpoint, user: &str, password: &str) {
    // 看过的最大 UID；None = 还没连上过，连上时从当时最新的那封之后算起
    let mut seen: Option<u32> = None;
    let mut retry = RETRY_FIRST;
    while alive(generation) {
        set_status(generation, Status::Connecting);
        let started = Instant::now();
        let err = match watch(app, generation, endpoint, user, password, &mut seen) {
            Ok(()) => return,
            Err(err) => err,
        };
        if !alive(generation) {
            return;
        }
        tracing::warn!(host = %endpoint.host, "邮箱连接断了：{err}");
        set_status(
            generation,
            Status::Error {
                message: crate::i18n::text(&err),
            },
        );
        // 连上好一阵子才断的（睡眠、换网络）：马上重连；一连就失败的越等越久，别一直去撞服务器
        if started.elapsed() > Duration::from_secs(60) {
            retry = RETRY_FIRST;
        }
        let until = Instant::now() + retry;
        while alive(generation) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(500));
        }
        retry = (retry * 2).min(RETRY_MAX);
    }
}

/// 连上、守着收件箱，直到出错（返回 Err）或者被叫停（返回 Ok）。
fn watch(
    app: &AppHandle,
    generation: u64,
    endpoint: &Endpoint,
    user: &str,
    password: &str,
    seen: &mut Option<u32>,
) -> AppResult<()> {
    let leash = Leash {
        line: &SOCKET,
        // 又被重新配置了（切到离线也算），或者离线开关刚打开、还没轮到重新配置
        wanted: &|| {
            crate::net::require_online(app)?;
            // 这句不会显示出来：`run` 看到自己过期了就退出
            if alive(generation) { Ok(()) } else { Err(AppError::Network("和邮箱服务器的连接断了".into())) }
        },
    };
    let (mut session, timeouts) = connect(endpoint, user, password, &leash)?;
    let fail = |e: imap::Error| explain(&e, endpoint);

    let mailbox = session.examine("INBOX").map_err(fail)?;
    let newest = mailbox.uid_next.map_or(0, |next| next.saturating_sub(1));
    match seen {
        // 邮箱被清空 / 重建过，UID 从头排了
        Some(last) if newest < *last => *seen = Some(newest),
        Some(_) => check_new(app, &mut session, seen).map_err(fail)?,
        None => *seen = Some(newest),
    }
    // 服务器回 NO / BAD 就当不支持 IDLE；别的错说明连接已经不可靠（可能有回应没读完），
    // 不能再在这条会话上发命令，交给外面重连
    let idle = match session.capabilities() {
        Ok(caps) => caps.has_str("IDLE"),
        Err(e) if server_refused(&e) => false,
        Err(e) => return Err(fail(e)),
    };
    tracing::info!(host = %endpoint.host, idle, "邮箱已连上，等新邮件");
    set_status(generation, Status::Connected);

    while alive(generation) {
        if idle {
            session
                .idle()
                .and_then(|handle| handle.wait_with_timeout(IDLE_ROUND))
                .map_err(fail)?;
            // IDLE 结束时库会把读超时清掉，设回来
            timeouts.set_read_timeout(Some(IO_TIMEOUT))?;
        } else {
            let until = Instant::now() + POLL_EVERY;
            while alive(generation) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(500));
            }
            session.noop().map_err(fail)?;
        }
        if !alive(generation) {
            break;
        }
        check_new(app, &mut session, seen).map_err(fail)?;
    }
    let _ = session.logout();
    Ok(())
}

fn connect(endpoint: &Endpoint, user: &str, password: &str, leash: &Leash<'_>) -> AppResult<(Session, TcpStream)> {
    // 本机的网关除外：有人用它替微软的邮箱登录，那时候连不上是网关的事
    let hopeless = microsoft(user) && !endpoint.loopback();
    sign_in(endpoint, user, password, leash).map_err(|err| {
        if !hopeless {
            return err;
        }
        tracing::debug!("微软的邮箱没连上：{err}");
        AppError::msg(MICROSOFT)
    })
}

fn sign_in(endpoint: &Endpoint, user: &str, password: &str, leash: &Leash<'_>) -> AppResult<(Session, TcpStream)> {
    let unreachable = || {
        AppError::msg(if endpoint.loopback() {
            format!(
                "连不上本机的 {}:{}，请确认 Proton Mail Bridge 开着",
                endpoint.host, endpoint.port
            )
        } else {
            format!("连不上邮箱服务器 {}:{}", endpoint.host, endpoint.port)
        })
    };
    let addrs: Vec<_> = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|_| unreachable())?
        .collect();
    let mut found = None;
    for addr in &addrs {
        // 一个地址最多等 15 秒，几个地址轮下来，中间可能已经不要连了
        (leash.wanted)()?;
        found = TcpStream::connect_timeout(addr, CONNECT_TIMEOUT).ok();
        if found.is_some() {
            break;
        }
    }
    let tcp = found.ok_or_else(unreachable)?;
    tcp.set_read_timeout(Some(IO_TIMEOUT))?;
    tcp.set_write_timeout(Some(IO_TIMEOUT))?;
    let socket = tcp.try_clone()?;
    {
        // 拿着锁问、问完就登记：要停的那边是先改开关、再来拿这把锁关套接字，总有一头拦得住。
        // 过期的那条也不会晚到一步，把新连接的登记顶掉
        let mut line = leash.line.lock();
        (leash.wanted)()?;
        *line = Some(tcp.try_clone()?);
    }

    let insecure = endpoint.loopback();
    let tls = TlsConnector::builder()
        .danger_accept_invalid_certs(insecure)
        .danger_accept_invalid_hostnames(insecure)
        .build()
        .map_err(|e| AppError::Network(e.to_string()))?;
    let fail = |e: imap::Error| explain(&e, endpoint);
    let handshake = |tcp: TcpStream| {
        tls.connect(&endpoint.host, tcp)
            .map_err(|e| AppError::Network(format!("加密连接建立失败：{e}")))
    };
    let filter = Arc::new(AtomicBool::new(false));
    let client = if endpoint.starttls {
        // 明文连上、说 STARTTLS，再在同一个连接上握手。不用库的 `secure()`：那样拿不到底下的连接，套不上 `Wire`
        let mut tcp = tcp;
        starttls(&mut tcp)?;
        imap::Client::new(Wire::new(handshake(tcp)?, filter.clone()))
    } else {
        let mut client = imap::Client::new(Wire::new(handshake(tcp)?, filter.clone()));
        client.read_greeting().map_err(fail)?;
        client
    };
    // 握手可能等了好一阵，这期间不要连了的话，账号和授权码就别发出去
    (leash.wanted)()?;
    let mut session = client.login(user, password).map_err(|(e, _)| match e {
        imap::Error::No(_) | imap::Error::Bad(_) => {
            AppError::msg("邮箱登录失败：请检查邮箱地址和授权码（不是网页登录的密码）")
        }
        other => explain(&other, endpoint),
    })?;
    // 网易的邮箱要求客户端先报上名字（ID 命令），不报的话打开收件箱时会被当成"不安全的登录"拒绝
    // 同 `watch` 里问 IDLE：NO / BAD 之外的错不能接着用这条会话，否则下一条命令读到旧标签会崩
    let wants_id = match session.capabilities() {
        Ok(caps) => caps.has_str("ID"),
        Err(e) if server_refused(&e) => false,
        Err(e) => return Err(explain(&e, endpoint)),
    };
    if wants_id {
        let id = format!(
            "ID (\"name\" \"DATO OCR\" \"version\" \"{}\")",
            env!("CARGO_PKG_VERSION")
        );
        filter.store(true, Ordering::SeqCst);
        let sent = session.run_command_and_read_response(id);
        filter.store(false, Ordering::SeqCst);
        match sent {
            Ok(_) => {}
            Err(err) if server_refused(&err) => {
                tracing::debug!("邮箱 ID 命令没成功（不影响收信）：{err}");
            }
            // 回应没读完就出错了，连接上残留的回应会让下一条命令对不上标签：这条会话不要了
            Err(err) => return Err(explain(&err, endpoint)),
        }
    }
    Ok((session, socket))
}

/// 服务器正常拒绝（回了带标签的 NO / BAD）：这条命令的回应已经完整读走，会话还能接着用。
/// 其余的错（超时、断线、解析失败）都可能把回应留了一半在连接里
fn server_refused(err: &imap::Error) -> bool {
    matches!(err, imap::Error::No(_) | imap::Error::Bad(_))
}

/// STARTTLS 明文的那一小段自己说：读问候、发 STARTTLS、等它回 OK。一个字节一个字节地读，
/// 握手之前不能从连接上多读走任何东西。
fn starttls(tcp: &mut TcpStream) -> AppResult<()> {
    fn line(tcp: &mut TcpStream) -> io::Result<String> {
        let mut bytes = Vec::new();
        let mut b = [0u8];
        while bytes.last() != Some(&b'\n') {
            if tcp.read(&mut b)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            bytes.push(b[0]);
        }
        Ok(String::from_utf8_lossy(&bytes).trim_end().to_string())
    }
    let greeting = line(tcp)?;
    if !greeting.starts_with("* OK") {
        return Err(AppError::Network(format!("邮箱服务器没有正常应答：{greeting}")));
    }
    tcp.write_all(b"a0 STARTTLS\r\n")?;
    loop {
        let reply = line(tcp)?;
        if let Some(rest) = reply.strip_prefix("a0 ") {
            return if rest.starts_with("OK") {
                Ok(())
            } else {
                Err(AppError::Network(format!("邮箱服务器不肯切换到加密连接：{rest}")))
            };
        }
    }
}

/// 把库的报错换成用户看得懂的一句。
fn explain(err: &imap::Error, endpoint: &Endpoint) -> AppError {
    match err {
        imap::Error::Io(io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            AppError::Network(format!("邮箱服务器 {} 没有回应", endpoint.host))
        }
        imap::Error::Io(_) | imap::Error::ConnectionLost => {
            AppError::Network("和邮箱服务器的连接断了".into())
        }
        imap::Error::No(text) | imap::Error::Bad(text) => {
            AppError::msg(format!("邮箱服务器拒绝了请求：{text}"))
        }
        other => AppError::Network(other.to_string()),
    }
}

/// 看 `seen` 之后有没有新邮件，有验证码就送出去。
fn check_new(
    app: &AppHandle,
    session: &mut Session,
    seen: &mut Option<u32>,
) -> imap::error::Result<()> {
    let last = seen.unwrap_or(0);
    // 先只问大小和到达时间，挑出要看的再取内容。"n:*" 在没有更新的邮件时会把最后一封也带回来，按 UID 再筛一遍
    let listed = session.uid_fetch(format!("{}:*", last + 1), "(UID INTERNALDATE RFC822.SIZE)")?;
    let oldest = chrono::Utc::now() - chrono::Duration::from_std(FRESH).unwrap_or_default();
    let mut wanted = Vec::new();
    let mut newest = last;
    for item in listed.iter() {
        let Some(uid) = item.uid.filter(|uid| *uid > last) else {
            continue;
        };
        newest = newest.max(uid);
        let fresh = item.internal_date().is_none_or(|at| at >= oldest);
        let small = item.size.is_none_or(|size| size <= MAX_MAIL_BYTES);
        if fresh && small {
            wanted.push(uid);
        }
    }
    drop(listed);
    *seen = Some(newest);
    // 一下子来了一大堆（断开了很久）：只看最新的几封
    wanted.sort_unstable();
    for uid in wanted.into_iter().rev().take(5).rev() {
        let fetched = session.uid_fetch(uid.to_string(), "BODY.PEEK[]")?;
        let Some(raw) = fetched.iter().find_map(imap::types::Fetch::body) else {
            continue;
        };
        if let Some(found) = mail_text::extract(raw) {
            tracing::info!("邮件里认出验证码");
            super::deliver(
                app,
                &found.code,
                &Found {
                    kind: super::Kind::Mail,
                    origin: &found.origin,
                    source: &found.sender,
                    app_path: None,
                    device_kind: Some(crate::platform::device_kind()),
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一问一答的假服务器：收到一条完整的命令才放出对应的那段回应（和真服务器一样，不会提前到）
    struct Script {
        replies: Vec<&'static str>,
        out: Vec<u8>,
    }
    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // 一次只给几个字节，测半行的情况
            let n = buf.len().min(5).min(self.out.len());
            buf[..n].copy_from_slice(&self.out[..n]);
            self.out.drain(..n);
            Ok(n)
        }
    }
    impl Write for Script {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.ends_with(b"\r\n") && !self.replies.is_empty() {
                self.out.extend_from_slice(self.replies.remove(0).as_bytes());
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn id_reply_is_dropped_so_the_next_command_stays_in_step() {
        let script = Script {
            replies: vec![
                "a1 OK LOGIN done\r\n",
                "* ID (\"name\" \"GImap\" \"vendor\" \"Google, Inc.\")\r\na2 OK Success\r\n",
                "* 3 EXISTS\r\n* OK [UIDNEXT 9] next\r\na3 OK [READ-ONLY] INBOX selected\r\n",
            ],
            out: Vec::new(),
        };
        let filter = Arc::new(AtomicBool::new(false));
        let wire = Wire::new(script, filter.clone());
        let mut session = imap::Client::new(wire).login("u", "p").map_err(|(e, _)| e).unwrap();
        filter.store(true, Ordering::SeqCst);
        session.run_command_and_read_response("ID NIL").unwrap();
        filter.store(false, Ordering::SeqCst);
        let mailbox = session.examine("INBOX").unwrap();
        assert_eq!(mailbox.exists, 3);
        assert_eq!(mailbox.uid_next, Some(9));
    }

    fn cfg(provider: &str) -> MailCodeSettings {
        MailCodeSettings {
            provider: provider.into(),
            ..Default::default()
        }
    }

    #[test]
    fn preset_endpoints() {
        let qq = endpoint(&cfg("qq")).unwrap();
        assert_eq!(
            (qq.host.as_str(), qq.port, qq.starttls),
            ("imap.qq.com", 993, false)
        );
        assert!(!qq.loopback());
        let proton = endpoint(&cfg("proton")).unwrap();
        assert_eq!(
            (proton.host.as_str(), proton.port, proton.starttls),
            ("127.0.0.1", 1143, true)
        );
        assert!(proton.loopback());
        let moved = endpoint(&MailCodeSettings {
            port: 2143,
            ..cfg("proton")
        })
        .unwrap();
        assert_eq!(moved.port, 2143);
    }

    #[test]
    fn microsoft_addresses() {
        for yes in ["a@outlook.com", "A.B@Hotmail.com", "a@live.com", "a@msn.com", "a@hotmail.co.uk", "a@live.cn", "a@outlook.com.br", " a@outlook.fr "] {
            assert!(microsoft(yes), "{yes}");
        }
        for no in ["a@gmail.com", "a@qq.com", "outlook.com", "a@outlook", "a@live.example.com", "outlook.com@gmail.com", "a@myoutlook.com", "a@outlook.com.evil.com", ""] {
            assert!(!microsoft(no), "{no}");
        }
    }

    /// 微软的邮箱连不上时直接说连不了，不叫人去检查授权码；别的邮箱照旧
    #[test]
    fn microsoft_failures_say_so() {
        // 这个地址马上就连不上，不用联网
        let nowhere = Endpoint { host: "0.0.0.0".into(), port: 1, starttls: false };
        let leash = Leash { line: &Mutex::new(None), wanted: &|| Ok(()) };
        let why = |user: &str, at: &Endpoint| connect(at, user, "x", &leash).err().unwrap().to_string();
        assert_eq!(why("a@outlook.com", &nowhere), MICROSOFT);
        assert_eq!(why("a@example.com", &nowhere), "连不上邮箱服务器 0.0.0.0:1");
        // 本机的网关：连不上是网关没开（端口 1 上没有东西）
        let gateway = Endpoint { host: "127.0.0.1".into(), port: 1, starttls: true };
        assert!(why("a@outlook.com", &gateway).starts_with("连不上本机的"));
    }

    /// 握手、登录卡住的时候也能马上断开，账号和授权码没发出去
    #[test]
    fn hanging_up_stops_a_connection_that_is_still_signing_in() {
        use std::sync::mpsc;
        // 本机的网关先走明文的 STARTTLS：答一句问候、答应加密，然后握手时什么都不回
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (ready, handshaking) = mpsc::channel();
        let heard = std::thread::spawn(move || {
            let (mut conn, _) = server.accept().unwrap();
            conn.write_all(b"* OK ready\r\n").unwrap();
            let mut all = Vec::new();
            let mut buf = [0u8; 1024];
            while let Ok(n @ 1..) = conn.read(&mut buf) {
                all.extend_from_slice(&buf[..n]);
                if all == b"a0 STARTTLS\r\n" {
                    conn.write_all(b"a0 OK go\r\n").unwrap();
                } else {
                    let _ = ready.send(());
                }
            }
            all
        });
        let gateway = Endpoint { host: "127.0.0.1".into(), port, starttls: true };
        let line = Arc::new(Mutex::new(None));
        let client = std::thread::spawn({
            let (line, gateway) = (line.clone(), gateway.clone());
            move || {
                let leash = Leash { line: &line, wanted: &|| Ok(()) };
                connect(&gateway, "me@example.com", "app-pass", &leash).err().map(|e| e.to_string())
            }
        });
        handshaking.recv_timeout(Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        hang_up(&line);
        assert!(client.join().unwrap().is_some());
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        let heard = String::from_utf8_lossy(&heard.join().unwrap()).into_owned();
        assert!(!heard.contains("LOGIN") && !heard.contains("app-pass"));

        // 连上之后、发账号之前切到离线：不发
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = Endpoint { port: server.local_addr().unwrap().port(), ..gateway };
        let asked = std::cell::Cell::new(0);
        let wanted = || {
            asked.set(asked.get() + 1);
            if asked.get() > 1 { Err(AppError::Offline("离线")) } else { Ok(()) }
        };
        let line = Mutex::new(None);
        let refused = connect(&at, "me@example.com", "x", &Leash { line: &line, wanted: &wanted });
        assert!(matches!(refused.err(), Some(AppError::Offline(_))));
    }

    /// 真连一次各家的服务器（要联网，默认忽略）：`cargo test -- --ignored smoke_connect --nocapture`。
    /// 不带环境变量时用假账号，只看能不能连上、握手、得到"登录失败"；
    /// 带 `CHENOCR_MAIL=服务商,邮箱,密码` 时用真账号登录并打开收件箱。
    #[test]
    #[ignore]
    fn smoke_connect() {
        if let Ok(spec) = std::env::var("CHENOCR_MAIL") {
            let mut parts = spec.splitn(3, ',');
            let (provider, user, pass) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            );
            let (mut session, _socket) = connect(
                &endpoint(&cfg(provider)).unwrap(),
                user,
                pass,
                &Leash { line: &Mutex::new(None), wanted: &|| Ok(()) },
            )
            .unwrap();
            let mailbox = session.examine("INBOX").unwrap();
            let idle = session.capabilities().unwrap().has_str("IDLE");
            println!(
                "{provider}: 已登录，收件箱 {} 封，下一个 UID {:?}，IDLE {idle}",
                mailbox.exists, mailbox.uid_next
            );
            return;
        }
        for provider in ["qq", "163", "gmail", "icloud"] {
            let started = Instant::now();
            let result = connect(
                &endpoint(&cfg(provider)).unwrap(),
                "nobody@example.invalid",
                "wrong-password",
                &Leash { line: &Mutex::new(None), wanted: &|| Ok(()) },
            );
            println!(
                "{provider}: {:?} -> {}",
                started.elapsed(),
                result
                    .err()
                    .map_or("居然登录上了".into(), |e| e.to_string())
            );
        }
    }

    #[test]
    fn custom_endpoint() {
        assert!(endpoint(&cfg("custom")).is_err());
        let base = MailCodeSettings {
            host: "mail.example.com".into(),
            ..cfg("custom")
        };
        assert_eq!(endpoint(&base).unwrap().port, 993);
        let starttls = MailCodeSettings {
            security: "starttls".into(),
            ..base.clone()
        };
        let e = endpoint(&starttls).unwrap();
        assert_eq!((e.port, e.starttls), (143, true));
        assert_eq!(
            endpoint(&MailCodeSettings { port: 1993, ..base })
                .unwrap()
                .port,
            1993
        );
    }
}
