//! 剪贴板历史（规格 05）。
//!
//! 采集链路：平台监听线程（同步取来源应用 + 读全部格式）→ channel → 本模块的入库线程
//! （分类、去重、存图、缩略图、来源图标）→ 数据库 → `clipboard-changed` 事件。
//!
//! 默认**全量记录**（铁律 6）：黑名单默认关闭；应用标了"别记"的（密码管理器）默认也记，
//! 但记成"隐藏内容"（打码、不同步、不给 MCP / AI、不进搜索、到时自动删，见 `privacy_mode`）。

mod app_colors;
pub(crate) mod file_preview;
pub mod ghost;
mod one_by_one;
pub mod panel;
pub mod peek;
pub mod preview;
mod preview_jobs;
pub mod smart;
mod smart_words;
pub mod snippets;
pub mod status;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::error::AppResult;
use crate::paths::thumb_rel;
use crate::platform::{self, AppInfo, ClipboardBackup, ClipboardPayload, ClipboardSnapshot, ReadFor};
use crate::settings::ClipboardSettings;
use crate::state::state;
use crate::storage::{clipboard as repo, clipboard::NewClip};
use crate::{events, imaging};

const PREVIEW_CHARS: usize = 300;
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct ClipboardService {
    started: AtomicBool,
    ignore: Mutex<IgnoreState>,
    inserts: AtomicU32,
}

/// 自己造成的剪贴板变化：序列号区间 `(start, end]` 内的都不进历史。自己写一次剪贴板，
/// 系统序列号可能跳不止 1（延迟渲染、程序分步写入），所以记区间而不是单个号。
///
/// 区间要能**同时存在好几段**：划词翻译是"模拟复制 → 恢复备份"两次连着做，入库线程
/// 处理第一次变化时第二段可能已经开始了，只记一段的话第一次就会漏判。
#[derive(Default)]
struct IgnoreState {
    ranges: VecDeque<IgnoreRange>,
    /// 给每段区间发的编号（收尾时按编号找自己那段）
    next_token: u64,
}

struct IgnoreRange {
    token: u64,
    start: u32,
    /// None：正在写，终点还没拿到，入库线程遇到这段之后的变化要等
    end: Option<u32>,
    /// 这次变化对应哪条历史：让它冒泡到最前，而不是新增一条
    touch: Option<i64>,
    at: Instant,
}

/// 区间保留多久。入库线程最多晚几百毫秒，留足余量。
const IGNORE_TTL: Duration = Duration::from_secs(10);

/// 划词翻译取完字、恢复了原剪贴板之后，有的输入法（实测微信输入法）还会把刚才复制的
/// 文字（换行统一成 `\n`）再写一遍剪贴板，把恢复的原内容顶掉。短时间内再出现同一段文字：
/// 不记历史，并再恢复一次原内容。
struct Echo {
    text: String,
    until: Instant,
    backup: Option<ClipboardBackup>,
}

static ECHO: Mutex<Option<Echo>> = Mutex::new(None);
const ECHO_WINDOW: Duration = Duration::from_millis(1500);

fn normalize_text(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_string()
}

/// 划词翻译恢复剪贴板后调用：接下来一小会儿里出现的同一段文字是"回声"。
pub fn expect_echo(text: &str, backup: Option<ClipboardBackup>) {
    *ECHO.lock() = Some(Echo {
        text: normalize_text(text),
        until: Instant::now() + ECHO_WINDOW,
        backup,
    });
}

/// 只认紧接着的纯文字回声。一旦夹进了别的复制，旧备份也就作废了。
fn take_echo(pending: &mut Option<Echo>, snap: &ClipboardSnapshot) -> Option<Echo> {
    let echo = pending.take()?;
    if Instant::now() > echo.until || snap.image.is_some() || !snap.files.is_empty() || snap.own_secret {
        return None;
    }
    (normalize_text(snap.text.as_deref()?) == echo.text).then_some(echo)
}

/// 入库线程可能晚于系统剪贴板好几次变化，只能覆盖刚才确认过的那份文字。
fn swallow_echo(app: &AppHandle, snap: &ClipboardSnapshot) -> bool {
    let Some(echo) = take_echo(&mut ECHO.lock(), snap) else { return false };
    if let Some(backup) = echo.backup {
        restore_if_unchanged(app, backup, snap.sequence);
    }
    true
}

/// 取字和回声共用。等待打开系统剪贴板时若已有新复制，既不覆盖它，也不忽略它的历史。
pub(crate) fn restore_if_unchanged(app: &AppHandle, backup: ClipboardBackup, expected: u32) -> bool {
    let ignore = IgnoreGuard::begin(app);
    let restored = platform::clipboard_restore_if_unchanged(backup, expected);
    if !restored {
        ignore.finish_at(expected);
    }
    restored
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipChanged {
    pub id: i64,
    pub is_new: bool,
}

/// 监听线程读剪贴板时要问设置（`want_images`），它拿不到 AppHandle，启动时存一份
static APP: OnceLock<AppHandle> = OnceLock::new();

/// 剪贴板图片的像素上限（8000 万像素，解成 RGBA 约 320MB）。超过的不解码、不记：
/// 一张超大图解码、算哈希、编码、缩略图要好几份整图内存，release 下分配失败就是直接崩
pub(crate) const MAX_IMAGE_PIXELS: u64 = 80_000_000;

/// 宽高在像素上限以内
pub(crate) fn image_size_ok(width: u64, height: u64) -> bool {
    let ok = width.saturating_mul(height) <= MAX_IMAGE_PIXELS;
    if !ok {
        tracing::info!(width, height, "剪贴板图片太大，不解码");
    }
    ok
}

/// 编码过的图片（PNG / JPEG / BMP）只读文件头里的宽高，看能不能解。读不出宽高的交给解码器自己判断
pub(crate) fn encoded_image_ok(bytes: &[u8]) -> bool {
    match image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
    {
        Some((w, h)) => image_size_ok(u64::from(w), u64::from(h)),
        None => true,
    }
}

/// 监听线程读到一次变化时先问这里：图片格式要不要读、要不要解码。
/// 剪贴板历史关着、暂停着、或者应用标记了"别记"且设置是"不记"时，反正不会记，不读图片
/// （读图片是监听线程最费内存、最费时的一步）。文字照读：划词翻译的回声判断要用。
pub(crate) fn want_images(privacy_flagged: bool) -> bool {
    if status::is_paused() {
        return false;
    }
    let Some(app) = APP.get() else {
        return true;
    };
    let st = state(app);
    let settings = st.settings.read();
    let c = &settings.clipboard;
    c.enabled && !(privacy_flagged && c.privacy_mode == "skip")
}

/// 监听线程 → 入库线程的快照队列。平台监听给的是无界 channel，入库线程慢下来（等忽略区间、
/// 写盘）时快照会一直堆着，每份可能带一整张解好的图。这里转一道：转发线程只管收，立刻放进
/// 这个有上限的队列；排队的图片超过 `QUEUE_MAX_IMAGES` 张就丢掉最老的那张，总数超过
/// `QUEUE_MAX` 就丢最老的。
static QUEUE: Mutex<VecDeque<ClipboardSnapshot>> = Mutex::new(VecDeque::new());
static QUEUE_READY: parking_lot::Condvar = parking_lot::Condvar::new();
const QUEUE_MAX: usize = 32;
const QUEUE_MAX_IMAGES: usize = 2;

fn enqueue(mut snap: ClipboardSnapshot) {
    let mut q = QUEUE.lock();
    if snap.image.is_some() && q.iter().filter(|s| s.image.is_some()).count() >= QUEUE_MAX_IMAGES {
        // 文件附带的位图只用于预览。队列满时先丢这部分，保留原来的文件记录。
        if let Some(file) = q.iter_mut().chain(std::iter::once(&mut snap))
            .find(|s| s.image.is_some() && !s.files.is_empty())
        {
            file.image = None;
            file.image_png = None;
            file.image_jpeg = None;
        } else if let Some(pos) = q.iter().position(|s| s.image.is_some()) {
            tracing::info!("剪贴板图片来得太快，丢掉排队中最老的一张");
            q.remove(pos);
        }
    }
    if q.len() >= QUEUE_MAX {
        tracing::info!("剪贴板变化来得太快，丢掉排队中最老的一次");
        q.pop_front();
    }
    q.push_back(snap);
    QUEUE_READY.notify_one();
}

fn dequeue() -> ClipboardSnapshot {
    let mut q = QUEUE.lock();
    loop {
        if let Some(snap) = q.pop_front() {
            return snap;
        }
        QUEUE_READY.wait(&mut q);
    }
}

pub fn start(app: &AppHandle) {
    let st = state(app);
    if st.clipboard.started.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = APP.set(app.clone());
    let (tx, rx) = std::sync::mpsc::channel::<ClipboardSnapshot>();
    if let Err(err) = platform::start_clipboard_listener(tx) {
        tracing::error!("剪贴板监听启动失败：{err}");
        return;
    }
    let _ = std::thread::Builder::new()
        .name("clipboard-forward".into())
        .spawn(move || {
            for snapshot in rx {
                enqueue(snapshot);
            }
        });
    // 隐藏内容（密码）到时间自动删：低频地扫一下（走 idx_clip_concealed 部分索引，没有隐藏内容时几乎不花时间）。
    // 一启动先扫一次：上次退出前留下的、已经过期的不等下一轮
    let sweeper = app.clone();
    let _ = std::thread::Builder::new()
        .name("clipboard-conceal-expire".into())
        .spawn(move || loop {
            sweep_concealed(&sweeper);
            std::thread::sleep(CONCEAL_CHECK);
        });
    preview_jobs::start(app);
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("clipboard-ingest".into())
        .spawn(move || {
            let mut last_image = None;
            loop {
                let snapshot = dequeue();
                if let Err(err) = ingest(&app, snapshot, &mut last_image) {
                    tracing::warn!("剪贴板入库失败：{err}");
                }
            }
        });
}

/// 多久扫一次到期的隐藏内容：最短的档是 1 分钟，晚个十几秒删不碍事
const CONCEAL_CHECK: Duration = Duration::from_secs(20);

fn sweep_concealed(app: &AppHandle) {
    let mins = state(app).settings.read().clipboard.privacy_expire_mins;
    if mins == 0 {
        return;
    }
    let before = crate::storage::now_ms() - i64::from(mins) * 60_000;
    match state(app).db.with(|c| repo::expired_concealed_ids(c, before)) {
        Ok(ids) if !ids.is_empty() => {
            tracing::debug!(count = ids.len(), "删除到期的隐藏内容");
            if let Err(err) = delete(app, &ids) {
                tracing::warn!("删除到期的隐藏内容失败：{err}");
            }
        }
        Ok(_) => {}
        Err(err) => tracing::warn!("查到期的隐藏内容失败：{err}"),
    }
}

/// DATO OCR 自己写剪贴板（粘贴回填、划词翻译恢复…）。这次变化不进历史；
/// `touch` 给了的话让那条已有记录冒泡到最前（规格 05 §3.4 决定）。
pub fn write_own(app: &AppHandle, payload: &ClipboardPayload, touch: Option<i64>) -> AppResult<()> {
    let token = begin_range(app);
    let result = platform::clipboard_write(payload);
    finish_ignore(app, token, touch);
    result
}

/// 写收到的验证码（短信、邮件）：自己的历史照常记（`touch` 是已经存好的那条），
/// 但标上让别的剪贴板工具别记、不经系统的云剪贴板传走
pub fn write_code(app: &AppHandle, payload: &ClipboardPayload, touch: Option<i64>) -> AppResult<()> {
    write_secret_tracked(app, payload, touch).map(|_| ())
}

/// 写入时记录本次序号。等到要还原或清空时，不能把后来复制的截图当作自己的内容。
pub(crate) fn write_secret_tracked(app: &AppHandle, payload: &ClipboardPayload, touch: Option<i64>) -> AppResult<u32> {
    let token = begin_range(app);
    let result = platform::clipboard_write_secret(payload);
    finish_ignore_at(app, token, touch, result.as_ref().ok().copied());
    result
}

/// 写两步验证码、框住了两步验证二维码的图：能粘贴，但自己的历史不记，也标上让别的剪贴板工具别记、
/// 不经系统的云剪贴板传走（见 `platform::clipboard_write_secret`）
pub fn write_secret(app: &AppHandle, payload: &ClipboardPayload) -> AppResult<()> {
    write_code(app, payload, None)
}

/// 验证码到期时只清掉当时写进去的那份。还原空备份也会在持有剪贴板时复核序号。
pub fn clear_own(app: &AppHandle, expected: u32) -> bool {
    restore_if_unchanged(app, ClipboardBackup::default(), expected)
}

/// 两步验证的密钥不进历史（不进历史也就不会同步、不会被 MCP 和手机网页读到）：
/// 我们自己标过的、整段文字里夹着密钥的、自己截的图里有两步验证二维码的
fn keep_out(app: &AppHandle, snap: &ClipboardSnapshot) -> bool {
    if snap.own_secret {
        return true;
    }
    // 字面上只是「点这里」、链接里才是密钥的，在 HTML、RTF 里
    if [&snap.text, &snap.html, &snap.rtf].into_iter().flatten().any(|t| crate::totp::uri::contains_secret(t)) {
        tracing::info!("复制的文字里有两步验证的密钥，不记");
        return true;
    }
    // 只查自己写的图：截图时来不及知道的（没扫完就按了复制、关了自动扫码）、从贴图和编辑窗口复制的。
    // 别的程序复制来的图不扫，免得每复制一张照片都要多花力气
    let Some(image) = snap.image.as_ref().filter(|_| platform::is_own_image(snap.sequence)) else {
        return false;
    };
    if !crate::totp::guard::has_secret(image) {
        return false;
    }
    tracing::info!("自己写的图里有两步验证的二维码，不记");
    // 剪贴板里还是这张的话，补上「别记」的标记
    if platform::clipboard_sequence() == snap.sequence {
        let payload = ClipboardPayload::Image {
            image: image.clone(),
            png: snap.image_png.clone(),
            scale: snap.image_scale.max(1.0),
        };
        let ignore = IgnoreGuard::begin(app);
        match platform::clipboard_mark_secret_if_unchanged(&payload, snap.sequence) {
            Ok(true) => {}
            Ok(false) => ignore.finish_at(snap.sequence),
            Err(err) => tracing::warn!("给剪贴板里的图补标记失败：{err}"),
        }
    }
    crate::totp::guard::tell_kept_out(app);
    true
}

/// 模拟 Ctrl+C / 恢复备份这类"拿不到确切写入时机"的操作：开始前 `begin`（入库线程遇到新
/// 变化会等待），操作完成后守卫丢掉时把当前序列号记为这段的终点。
///
/// 用守卫而不是成对的 begin / end：中间 `?` 提前返回（比如模拟按键失败）也一定收尾，
/// 不然这段区间一直开着，之后每次复制入库线程都要白等一秒。每段按自己的编号收尾，
/// 几段同时开着（划词翻译晚到的复制还在盯、又有一次粘贴回填）也不会收错。
pub struct IgnoreGuard {
    app: AppHandle,
    token: u64,
    end: Option<u32>,
}

impl IgnoreGuard {
    pub fn begin(app: &AppHandle) -> Self {
        Self {
            app: app.clone(),
            token: begin_range(app),
            end: None,
        }
    }

    /// 模拟复制只忽略已确认的那一次写入，不能把等待期间的截图一并挡在历史外。
    pub(crate) fn finish_at(mut self, end: u32) {
        self.end = Some(end);
    }
}

impl Drop for IgnoreGuard {
    fn drop(&mut self) {
        finish_ignore_at(&self.app, self.token, None, self.end);
    }
}

fn begin_range(app: &AppHandle) -> u64 {
    let st = state(app);
    let mut ig = st.clipboard.ignore.lock();
    // 开着的区间也按 TTL 过期（兜底）：万一哪条路径没收尾，不至于让入库线程永远对它等待
    ig.ranges.retain(|r| r.at.elapsed() < IGNORE_TTL);
    ig.next_token = ig.next_token.wrapping_add(1);
    let token = ig.next_token;
    ig.ranges.push_back(IgnoreRange {
        token,
        start: platform::clipboard_sequence(),
        end: None,
        touch: None,
        at: Instant::now(),
    });
    token
}

fn finish_ignore(app: &AppHandle, token: u64, touch: Option<i64>) {
    finish_ignore_at(app, token, touch, None);
}

fn finish_ignore_at(app: &AppHandle, token: u64, touch: Option<i64>, end: Option<u32>) {
    let st = state(app);
    let mut ig = st.clipboard.ignore.lock();
    if let Some(range) = ig
        .ranges
        .iter_mut()
        .find(|r| r.token == token && r.end.is_none())
    {
        range.end = Some(end.unwrap_or_else(platform::clipboard_sequence));
        range.touch = touch;
    }
}

/// 这次变化是不是自己造成的；是的话返回要冒泡的那条历史（可能没有）。
fn should_ignore(app: &AppHandle, sequence: u32) -> Option<Option<i64>> {
    let st = state(app);
    // 最多等 ~1 秒：划词翻译的模拟复制要等目标程序响应
    for _ in 0..200 {
        {
            let ig = st.clipboard.ignore.lock();
            // 已经收尾的某一段正好包含它：就是自己造成的，不用再等别的还开着的段
            // （划词翻译盯晚到的复制时会开着一段一秒多，这期间的粘贴回填不该跟着干等）
            let closed = ig.ranges.iter().find(|r| {
                r.end
                    .is_some_and(|end| sequence > r.start && sequence <= end)
            });
            if let Some(r) = closed {
                return Some(r.touch);
            }
            // 有一段还没拿到终点、而这次变化在它起点之后：可能就是它，等它写完再判断。
            // 开了太久的不算（没收尾的兜底，见 begin_range）
            let waiting = ig.ranges.iter().any(|r| {
                r.end.is_none() && sequence > r.start && r.at.elapsed() < IGNORE_TTL
            });
            if !waiting {
                return None;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn sha(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn preview(text: &str) -> String {
    let collapsed: String = text.chars().take(PREVIEW_CHARS * 2).collect();
    let trimmed = collapsed.trim();
    trimmed.chars().take(PREVIEW_CHARS).collect()
}

pub fn is_url(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("http://") || t.starts_with("https://"))
        && t.len() < 4096
        && !t.chars().any(char::is_whitespace)
        && url::Url::parse(t).is_ok()
}

pub fn is_color(text: &str) -> bool {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    let lower = t.to_ascii_lowercase();
    ["rgb(", "rgba(", "hsl(", "hsla("]
        .iter()
        .any(|p| lower.starts_with(p) && lower.ends_with(')') && lower.len() < 40)
}

fn blacklisted(settings: &ClipboardSettings, snapshot: &ClipboardSnapshot) -> bool {
    if !settings.use_blacklist {
        return false;
    }
    let Some(exe) = snapshot
        .source
        .as_ref()
        .and_then(|s| s.exe_path.as_ref())
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_lowercase())
    else {
        return false;
    };
    settings.blacklist.contains(&exe)
}

fn ingest(
    app: &AppHandle,
    mut snap: ClipboardSnapshot,
    last_image: &mut Option<platform::LocalImage>,
) -> AppResult<()> {
    // 只认紧挨着本机截图的那一次变化。任何其他复制（包括不进历史的内容）
    // 都使上一次失效。重复的同一号系统通知不算另一次复制。
    let previous = last_image.take_if(|old| old.sequence != snap.sequence);
    if let Some(touch) = should_ignore(app, snap.sequence) {
        if let Some(id) = touch {
            let st = state(app);
            st.db.with(|c| repo::touch(c, id))?;
            let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
        }
        return Ok(());
    }
    if swallow_echo(app, &snap) {
        return Ok(());
    }
    // 暂停记录中（托盘菜单 / 面板里点的）：这次复制直接丢掉，不入库、不同步
    if status::is_paused() {
        tracing::debug!("剪贴板记录暂停中，跳过");
        return Ok(());
    }
    let st = state(app);
    let settings = st.settings.read().clipboard.clone();
    if !settings.enabled {
        return Ok(());
    }
    if snap.is_empty() {
        // Windows 的远程虚拟文件没有常规图片或路径。Mac 那边新截的图没有本机前一张。
        if !snap.privacy_flagged && !blacklisted(&settings, &snap) {
            platform::check_remote_image(app, previous, snap.sequence);
        }
        return Ok(());
    }
    // 以收到本机截图的时间为准，避免大图扫码和生成缩略图影响时间校验。
    let local_copy = (cfg!(windows) && !snap.privacy_flagged && snap.image.is_some()
        && platform::is_own_image(snap.sequence)).then(std::time::SystemTime::now);
    if keep_out(app, &snap) {
        return Ok(());
    }
    // 应用标了"别记"（密码管理器）：按设置不记 / 记成隐藏内容 / 照常记
    let concealed = snap.privacy_flagged && settings.privacy_mode == "protect";
    if snap.privacy_flagged && settings.privacy_mode == "skip" {
        tracing::debug!("应用标记了不记录，跳过");
        return Ok(());
    }
    if blacklisted(&settings, &snap) {
        tracing::debug!("来源应用在黑名单中，跳过");
        return Ok(());
    }

    let Some(mut item) = classify(app, &mut snap, &settings)? else {
        return Ok(());
    };
    // 复用去重时已经算好的像素指纹。敏感、暂停、黑名单等情况均已在上面排除。
    if let (Some(recorded), Some(image), "image") = (local_copy, &snap.image, item.kind.as_str()) {
        *last_image = Some(platform::LocalImage {
            sequence: snap.sequence,
            recorded,
            dimensions: image.dimensions(),
            hash: item.hash.clone(),
        });
    }
    item.concealed = concealed;
    if concealed {
        // 密码的 HTML / RTF 格式用不上，少存一份明文
        item.content_html = None;
        item.content_rtf = None;
    }
    // 从查重到排上队，查到的那条不能正好被预览线程换成图片，见 `preview_jobs::hold`
    let hold = preview_jobs::hold();
    if let Some(id) = st.db.with(|c| repo::find_duplicate(c, &item.hash))? {
        // 去重：不新增，只让已有那条冒到最前（不改 created_at）。密码管理器又复制了之前普通复制过的
        // 同一段字：那条也改成隐藏内容（打码、从搜索索引里拿掉，之后不再同步）
        st.db.with(|c| {
            if concealed {
                repo::mark_concealed(c, id)?;
            }
            repo::touch(c, id)
        })?;
        // 微信可能反复使用同一个临时路径。去重只看文件路径，预览要跟着这次的图片换。
        if !concealed {
            queue_preview(id, &mut snap);
        }
        drop(hold);
        let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
        cleanup_unused_files(app, &item);
        // 用户又复制了一遍：其他设备的剪贴板也跟上
        crate::sync::on_local(app, id);
        return Ok(());
    }
    drop(hold);
    item.device_kind = Some(
        if snap.from_other_device {
            "apple"
        } else {
            platform::device_kind()
        }
        .to_string(),
    );
    if snap.from_other_device {
        item.source_app = Some(crate::i18n::text("通用剪贴板"));
    }
    if let Some(source) = &snap.source {
        item.source_app = Some(source.name.clone()).filter(|n| !n.is_empty());
        if let Some(path) = &source.exe_path {
            item.source_app_path = Some(path.to_string_lossy().into_owned());
            item.source_icon = app_icon(app, path);
        }
    }
    let id = st.db.with(|c| repo::insert(c, &item))?;
    tracing::debug!(id, kind = %item.kind, chars = item.char_count, "剪贴板新记录");
    if !concealed {
        queue_preview(id, &mut snap);
    }
    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: true });
    crate::sync::on_local(app, id);

    if st.clipboard.inserts.fetch_add(1, Ordering::Relaxed) % 50 == 0 {
        apply_retention(app);
    }
    Ok(())
}

/// 复制的是单个图片文件：记录已经存好了，预览交给 `preview_jobs` 去出。要在发 `clipboard-changed` 之前排上，
/// 界面看到新卡片来要预览时才知道正在出、不会再解一遍
fn queue_preview(id: i64, snap: &mut ClipboardSnapshot) {
    let [one] = snap.files.as_slice() else { return };
    if file_preview::may_have_bitmap(one) {
        preview_jobs::add(preview_jobs::Job {
            id,
            path: one.clone(),
            source: snap.source.clone(),
            bitmap: snap.image.take(),
        });
    }
}

pub(crate) fn image_hash(img: &image::RgbaImage) -> String {
    let mut hasher = Sha256::new();
    hasher.update(img.width().to_le_bytes());
    hasher.update(img.height().to_le_bytes());
    hasher.update(img.as_raw());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn text_kind(text: &str) -> &'static str {
    if is_url(text) {
        "link"
    } else if is_color(text) {
        "color"
    } else {
        "text"
    }
}

/// 收到其他设备的一条记录：入库（按全局 ID、再按内容去重），返回记录 ID 和写剪贴板用的内容。
/// 和本机复制走同一套分类、哈希、存图逻辑，之后本机再复制同样的内容会去重到这条上。
pub(crate) fn store_remote(
    app: &AppHandle,
    record: &crate::sync::record::SyncRecord,
) -> AppResult<(i64, Option<ClipboardPayload>)> {
    let st = state(app);
    let settings = st.settings.read().clipboard.clone();
    let existing = st.db.with(|c| repo::find_by_sync_id(c, &record.id))?;
    let bubble = |id: i64| -> AppResult<i64> {
        st.db.with(|c| {
            repo::touch(c, id)?;
            repo::set_sync_id(c, id, &record.id)
        })?;
        let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
        Ok(id)
    };
    let source = Some(record.origin_name.clone()).filter(|n| !n.is_empty());

    let (mut item, payload) = if record.kind == "image" {
        let bytes = record
            .image
            .as_deref()
            .ok_or_else(|| crate::error::AppError::msg("图片是空的"))?;
        // 先看文件头里的宽高，太大的不解码（解码要整图内存，见 MAX_IMAGE_PIXELS）
        if !encoded_image_ok(bytes) {
            return Err(crate::error::AppError::msg("图片尺寸太大"));
        }
        let img = image::load_from_memory(bytes)?.into_rgba8();
        let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G']);
        let payload = ClipboardPayload::Image {
            png: is_png.then(|| bytes.to_vec()),
            image: img.clone(),
            scale: imaging::png_density(bytes).unwrap_or(1.0),
        };
        let hash = image_hash(&img);
        let dup = match existing {
            Some(id) => Some(id),
            None => st.db.with(|c| repo::find_duplicate(c, &hash))?,
        };
        if let Some(id) = dup {
            return Ok((bubble(id)?, Some(payload)));
        }
        let is_jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
        let (ext, data) = if is_png {
            ("png", bytes.to_vec())
        } else if is_jpeg {
            ("jpg", bytes.to_vec())
        } else {
            ("png", imaging::encode_png(&img)?)
        };
        if data.len() as u64 > u64::from(settings.max_image_mb) * 1024 * 1024 {
            return Err(crate::error::AppError::msg("图片超过剪贴板历史的大小上限"));
        }
        let rel = st.paths.new_rel_file("clipboard", ext)?;
        std::fs::write(st.paths.abs(&rel), &data)?;
        let thumb = thumb_rel(&rel);
        let thumb = imaging::write_card_thumbnail(&img, &st.paths.abs(&thumb))
            .ok()
            .map(|_| thumb);
        (
            NewClip {
                kind: "image".into(),
                file_path: Some(rel),
                thumb_path: thumb,
                hash,
                size_bytes: Some(data.len() as i64),
                width: Some(i64::from(img.width())),
                height: Some(i64::from(img.height())),
                ..Default::default()
            },
            payload,
        )
    } else {
        let mut text = record.text.clone().unwrap_or_default();
        if text.trim().is_empty() {
            return Err(crate::error::AppError::msg("文字是空的"));
        }
        let limit = settings.max_text_mb as usize * 1024 * 1024;
        let truncated = text.len() > limit;
        if truncated {
            let mut cut = limit;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        let payload = ClipboardPayload::Text {
            text: text.clone(),
            html: None,
            rtf: None,
        };
        let item = if record.tag.as_deref() == Some(crate::otp::TAG) {
            otp_clip(text.trim(), record.detail.as_deref())
        } else {
            NewClip {
                kind: text_kind(&text).into(),
                preview: Some(preview(&text)),
                hash: sha(text.replace("\r\n", "\n").as_bytes()),
                char_count: Some(text.chars().count() as i64),
                size_bytes: Some(text.len() as i64),
                content_text: Some(text.clone()),
                truncated,
                ..Default::default()
            }
        };
        let dup = match existing {
            Some(id) => Some(id),
            None => st.db.with(|c| repo::find_duplicate(c, &item.hash))?,
        };
        if let Some(id) = dup {
            return Ok((bubble(id)?, Some(payload)));
        }
        (item, payload)
    };
    item.source_app = source;
    item.sync_id = Some(record.id.clone());
    item.device_id = Some(record.origin.clone());
    item.device_kind = record.device.clone();
    let id = st.db.with(|c| repo::insert(c, &item))?;
    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: true });
    Ok((id, Some(payload)))
}

/// 一条验证码记录：`content_text` 是验证码（粘贴出去的就是它），`origin_text` 是短信原文。
/// 哈希把原文也算进去，和用户自己复制的同一串数字分开。
fn otp_clip(code: &str, sms: Option<&str>) -> NewClip {
    let mut hasher = Sha256::new();
    hasher.update(b"otp\n");
    hasher.update(code.as_bytes());
    hasher.update(b"\n");
    hasher.update(sms.unwrap_or_default().as_bytes());
    NewClip {
        kind: "otp".into(),
        // 同步来的验证码记录里 code 是对方给的整段文字，可能很长：预览照普通文字截断
        preview: Some(preview(code)),
        hash: hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        char_count: Some(code.chars().count() as i64),
        size_bytes: Some(code.len() as i64),
        content_text: Some(code.to_string()),
        origin_text: sms.map(trim_sms),
        ..Default::default()
    }
}

/// 短信原文最多留这么多字
fn trim_sms(text: &str) -> String {
    text.trim().chars().take(2000).collect()
}

/// 别处交给 DATO OCR 的一段文字（AI 工具经 MCP 存进来的）进历史：按内容去重，返回记录 ID。
pub(crate) fn store_external_text(app: &AppHandle, text: &str, source: &str) -> AppResult<i64> {
    if crate::totp::uri::contains_secret(text) {
        return Err(crate::error::AppError::msg("里面有两步验证的密钥，不能存进剪贴板历史"));
    }
    let st = state(app);
    let hash = sha(text.replace("\r\n", "\n").as_bytes());
    if let Some(id) = st.db.with(|c| repo::find_duplicate(c, &hash))? {
        st.db.with(|c| repo::touch(c, id))?;
        let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
        return Ok(id);
    }
    let item = NewClip {
        kind: text_kind(text).into(),
        preview: Some(preview(text)),
        hash,
        char_count: Some(text.chars().count() as i64),
        size_bytes: Some(text.len() as i64),
        content_text: Some(text.to_string()),
        source_app: Some(source.to_string()),
        device_kind: Some(platform::device_kind().to_string()),
        ..Default::default()
    };
    let id = st.db.with(|c| repo::insert(c, &item))?;
    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: true });
    Ok(id)
}

/// 本机认出的短信验证码进历史（去重），返回记录 ID。`source` / `app_path` 是显示的来源应用。
pub(crate) fn store_otp(
    app: &AppHandle,
    code: &str,
    origin: &str,
    source: &str,
    app_path: Option<&Path>,
    device_kind: Option<&str>,
) -> AppResult<i64> {
    let st = state(app);
    let mut item = otp_clip(code, Some(origin));
    if let Some(id) = st.db.with(|c| repo::find_duplicate(c, &item.hash))? {
        st.db.with(|c| repo::touch(c, id))?;
        let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
        return Ok(id);
    }
    item.source_app = Some(source.to_string());
    item.device_kind = device_kind.map(str::to_string);
    item.source_app_path = app_path.map(|p| p.to_string_lossy().into_owned());
    item.source_icon = app_path.and_then(|p| app_icon(app, p));
    let id = st.db.with(|c| repo::insert(c, &item))?;
    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: true });
    Ok(id)
}

/// 旧记录没有缩略图，实际看到卡片时再补。限制并发，避免首次打开历史同时解码几十张大图。
/// 不是用户要的，所以绝不能因此弹出授权框、触发云端下载（见 [`ReadFor::History`]），读不到的就画文件图标
pub fn ensure_file_preview(app: &AppHandle, id: i64) -> AppResult<Option<String>> {
    // 刚复制的，预览正在出：不用再解一遍，好了会发 clipboard-changed
    if preview_jobs::pending(id) {
        return Ok(None);
    }
    static BACKFILL: Mutex<()> = Mutex::new(());
    let _guard = BACKFILL.lock();
    let st = state(app);
    let detail = st.db.with(|c| repo::get_detail(c, id))?;
    let item = detail.item;
    if item.kind != "files" || item.concealed || item.remote {
        return Ok(None);
    }
    let [one] = item.files.as_slice() else { return Ok(None) };
    // 历史里记录了路径不代表缓存还在，例如用户清理过旧的缩略图。
    if item.thumb_path.as_ref().is_some_and(|rel| {
        st.paths.abs(rel).metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
    }) {
        return Ok(item.thumb_path);
    }
    let max_mb = st.settings.read().clipboard.max_image_mb;
    let source = AppInfo {
        name: item.source_app.clone().unwrap_or_default(),
        exe_path: detail.source_app_path.map(Into::into),
    };
    let made = file_preview::make(&st.paths, Path::new(one), Some(&source), max_mb, None, ReadFor::History);
    let rel = match &made {
        file_preview::Made::Ready(p) => Some(p.rel.clone()),
        _ => None,
    };
    // 解码时可能刚刚又复制过或删了这条：apply 里核对过才写，没写进去的那份也由它删掉
    if !preview_jobs::apply(&st.db, &st.paths, &item, made)? {
        return Ok(None);
    }
    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
    Ok(rel)
}

/// 单个图片文件看大图用的一份（编码好的 JPEG / PNG），见 `file_preview::large`。轮到它时已经不看这张了是错误，
/// 不是「没有更清楚的」：页面会把后一种记住，再看这张时就不来要了
pub fn large_preview(app: &AppHandle, id: i64) -> AppResult<Option<Vec<u8>>> {
    let st = state(app);
    let viewing = || peek::current() == Some(id) || preview::current() == Some(id);
    one_at_a_time(viewing, || {
        let item = st.db.with(|c| repo::get_item(c, id))?;
        let max_mb = st.settings.read().clipboard.max_image_mb;
        Ok(file_preview::large(&item, max_mb))
    })
    .unwrap_or_else(|| Err(crate::error::AppError::msg("已经不看这张图了")))
}

/// 看大图一次只做一张：整张解开很占内存（1200 万像素近 100MB），按住 Shift 从一排照片上扫过去时不能几张一起解。
/// 排队排到的时候已经不要了（`wanted`）就不做
fn one_at_a_time<T>(wanted: impl FnOnce() -> bool, make: impl FnOnce() -> T) -> Option<T> {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock();
    wanted().then(make)
}

/// 去重命中时，classify 里已经写盘的图片要删掉。
fn cleanup_unused_files(app: &AppHandle, item: &NewClip) {
    let st = state(app);
    for f in [&item.file_path, &item.thumb_path].into_iter().flatten() {
        let _ = std::fs::remove_file(st.paths.abs(f));
    }
}

fn classify(
    app: &AppHandle,
    snap: &mut ClipboardSnapshot,
    settings: &ClipboardSettings,
) -> AppResult<Option<NewClip>> {
    if !snap.files.is_empty() {
        let files: Vec<String> = snap
            .files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let joined = files.join("\n");
        let names: Vec<String> = snap
            .files
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        // 图片文件的预览入库以后再出，见 queue_preview
        return Ok(Some(NewClip {
            kind: "files".into(),
            content_text: Some(joined.clone()),
            preview: Some(preview(&names.join("\n"))),
            hash: sha(joined.as_bytes()),
            char_count: Some(files.len() as i64),
            files,
            ..Default::default()
        }));
    }

    let text = snap
        .text
        .as_deref()
        .map(str::to_string)
        .filter(|t| !t.trim().is_empty());
    if snap.image.is_some() && text.is_none() {
        return image_clip(app, snap, settings);
    }

    let Some(mut text) = text else {
        return Ok(None);
    };
    let limit = settings.max_text_mb as usize * 1024 * 1024;
    let mut truncated = false;
    if text.len() > limit {
        let mut cut = limit;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        truncated = true;
    }
    let kind = text_kind(&text);
    let html = snap
        .html
        .clone()
        .filter(|h| h.len() <= MAX_HTML_BYTES && kind == "text");
    let rtf = snap
        .rtf
        .clone()
        .filter(|r| r.len() <= MAX_HTML_BYTES && kind == "text");
    Ok(Some(NewClip {
        kind: kind.into(),
        preview: Some(preview(&text)),
        // 换行统一后再算：输入法（如微信输入法）会把刚复制的文字改成 \n 换行重写一遍，
        // 不统一的话同一段文字会出现两条
        hash: sha(text.replace("\r\n", "\n").as_bytes()),
        char_count: Some(text.chars().count() as i64),
        size_bytes: Some(text.len() as i64),
        content_text: Some(text),
        content_html: html,
        content_rtf: rtf,
        truncated,
        ..Default::default()
    }))
}

/// 一张图 → 图片记录：原图、缩略图写进数据目录。历史里已经有同样的一张就不写盘，只给哈希（`file_path` 是空的）；
/// 太大存不下的返回 None
fn image_clip(
    app: &AppHandle,
    snap: &mut ClipboardSnapshot,
    settings: &ClipboardSettings,
) -> AppResult<Option<NewClip>> {
    let st = state(app);
    let Some(img) = &snap.image else {
        return Ok(None);
    };
    let hash = image_hash(img);
    // 去重先查，命中就不必编码写盘
    if st.db.with(|c| repo::find_duplicate(c, &hash))?.is_some() {
        return Ok(Some(NewClip {
            kind: "image".into(),
            hash,
            ..Default::default()
        }));
    }
    let limit = u64::from(settings.max_image_mb) * 1024 * 1024;
    // 原样的 PNG / JPEG 字节直接拿走，不再整块拷一份（快照之后用不到它们）
    let (mut bytes, mut ext) = match (snap.image_png.take(), snap.image_jpeg.take()) {
        (Some(png), _) => (png, "png"),
        (None, Some(jpeg)) => (jpeg, "jpg"),
        (None, None) => (imaging::encode_png_scaled(img, snap.image_scale)?, "png"),
    };
    // 我们自己截的图一直存无损的 PNG，不受大小上限管：网页里照片多的大截图 PNG 动不动就过 10MB，
    // 以前会被悄悄压成 JPEG，再从面板里粘贴出去就糊了
    let own = crate::platform::is_own_image(snap.sequence);
    if bytes.len() as u64 > limit && ext == "png" {
        // 先换压得更狠的 PNG，画质不变
        let smaller = imaging::with_density(
            imaging::encode_png_small(img)?,
            imaging::png_density(&bytes).unwrap_or(1.0),
        );
        if smaller.len() < bytes.len() {
            bytes = smaller;
        }
        // 还是超了：别的程序复制的照片转成 PNG 会大好几倍（1200 万像素 60MB 以上），没有透明的改存 JPEG
        if bytes.len() as u64 > limit && !own && !imaging::has_alpha(img) {
            bytes = imaging::encode_jpeg(img, 92)?;
            ext = "jpg";
        }
    }
    if bytes.len() as u64 > limit && !own {
        tracing::info!(bytes = bytes.len(), "剪贴板图片超过大小上限，不保存");
        return Ok(None);
    }
    let rel = st.paths.new_rel_file("clipboard", ext)?;
    std::fs::write(st.paths.abs(&rel), &bytes)?;
    let thumb = thumb_rel(&rel);
    let thumb = imaging::write_card_thumbnail(img, &st.paths.abs(&thumb))
        .ok()
        .map(|_| thumb);
    Ok(Some(NewClip {
        kind: "image".into(),
        file_path: Some(rel),
        thumb_path: thumb,
        hash,
        size_bytes: Some(bytes.len() as i64),
        width: Some(i64::from(img.width())),
        height: Some(i64::from(img.height())),
        ..Default::default()
    }))
}

/// 来源应用图标缓存在 `app-icons/{路径哈希}-hd.png`，每个应用只提取一次。
/// （更早按 48 / 64 / 96 提取的旧文件，已有记录还指着它们，启动后的维护任务会换成新的，见 `maintenance`。）
pub(crate) fn app_icon(app: &AppHandle, exe: &Path) -> Option<String> {
    let st = state(app);
    let rel = app_icon_rel(exe);
    let abs = st.paths.abs(&rel);
    if abs.exists() {
        return Some(rel);
    }
    let icon = platform::extract_app_icon(exe)?;
    let bytes = imaging::encode_png(&icon).ok()?;
    std::fs::write(&abs, bytes).ok()?;
    ensure_card_icon(app, &rel);
    Some(rel)
}

fn app_icon_rel(exe: &Path) -> String {
    let key = sha(exe.to_string_lossy().to_lowercase().as_bytes());
    format!("app-icons/{}-hd.png", &key[..16])
}

/// Mac 卡片标题栏的图标显示 77pt（Retina 上 154 像素）。256 的原图交给网页缩，WebKit 缩小用的是
/// 双线性，边缘发虚（量过比 Paste 糊一成左右）；这里预先按显示大小用 Lanczos 缩好一份
/// `…-card.png`，网页一比一画（前端 `cardIconUrl`，取不到退回原图）。旧图标在列卡片时补上（`icon_colors`）。
pub(crate) const CARD_ICON_PX: u32 = 154;

/// 已有的来源图标都补一份 `…-card.png`（启动时，见 `maintenance::spawn`）
pub fn ensure_card_icons(app: &AppHandle) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(dir) = std::fs::read_dir(state(app).paths.app_icons()) else {
        return;
    };
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with("-hd.png") {
            ensure_card_icon(app, &format!("app-icons/{name}"));
        }
    }
}

fn ensure_card_icon(app: &AppHandle, rel: &str) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(base) = rel.strip_suffix("-hd.png") else {
        return;
    };
    let st = state(app);
    let card = st.paths.abs(&format!("{base}-card.png"));
    if card.exists() {
        return;
    }
    let Ok(img) = imaging::load(&st.paths.abs(rel)) else {
        return;
    };
    let small = imaging::resize_sharp(&img, CARD_ICON_PX, CARD_ICON_PX);
    if let Ok(bytes) = imaging::encode_png(&small) {
        let _ = std::fs::write(card, bytes);
    }
}

/// 卡片标题栏的颜色（`#rrggbb`），按来源应用图标查：常见应用用固定颜色（`app_colors`），
/// 其余按图标底色算（`imaging::header_color`，照 Paste）。按图标路径缓存，算不出的不返回（卡片用类型的颜色）。
pub fn icon_colors(app: &AppHandle, icons: &[String]) -> std::collections::HashMap<String, String> {
    static CACHE: Mutex<Option<std::collections::HashMap<String, Option<String>>>> =
        Mutex::new(None);
    let st = state(app);
    let mut cache = CACHE.lock();
    let cache = cache.get_or_insert_with(Default::default);
    let mut out = std::collections::HashMap::new();
    for icon in icons {
        if !icon.starts_with("app-icons/") {
            continue;
        }
        ensure_card_icon(app, icon);
        let color = cache.entry(icon.clone()).or_insert_with(|| {
            let app_path = st
                .db
                .with(|c| repo::app_path_of_icon(c, icon))
                .ok()
                .flatten();
            if let Some(known) = app_path.as_deref().and_then(app_colors::known) {
                return Some(known.to_string());
            }
            let img = imaging::load(&st.paths.abs(icon)).ok()?;
            let [r, g, b] = imaging::header_color(&img)?;
            Some(format!("#{r:02x}{g:02x}{b:02x}"))
        });
        if let Some(c) = color {
            out.insert(icon.clone(), c.clone());
        }
    }
    out
}

/// "文件"卡片上的大图标：系统给这个文件的图标（macOS 访达里看到的那个）。同一种扩展名只取一次，
/// 存成 `app-icons/file-{扩展名}-hd.png`；应用、可执行文件、快捷方式各有各的图标，按路径存。
/// 取不到（Windows 上普通文档取不到）返回 None，卡片用线条图标。
pub fn file_icon(app: &AppHandle, path: &str) -> Option<String> {
    let path = Path::new(path);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| e.len() <= 12 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    let st = state(app);
    let cached = |rel: &str| st.paths.abs(rel).exists();
    // 网络盘不去碰：断开的会卡很久，Windows 上还会拿本机账号去登录对方。取过的、按扩展名就知道的照样给
    let local = platform::may_ask_icon(path);
    if matches!(ext.as_deref(), Some("app" | "exe" | "lnk" | "ico")) {
        return (local || cached(&app_icon_rel(path))).then(|| app_icon(app, path)).flatten();
    }
    let folder = local && path.is_dir();
    let key = if folder { "folder" } else { ext.as_deref().unwrap_or("file") };
    let rel = format!("app-icons/file-{key}-hd.png");
    if cached(&rel) {
        return Some(rel);
    }
    // 先按扩展名问：文件已经删了的话，拿路径去问得到的是一张空白纸，存下来以后这种文件就都是白纸了
    let by_ext = ext.as_deref().filter(|_| !folder).and_then(platform::extension_icon);
    let icon = by_ext.or_else(|| local.then(|| platform::extract_app_icon(path)).flatten())?;
    let bytes = imaging::encode_png(&icon).ok()?;
    std::fs::write(st.paths.abs(&rel), bytes).ok()?;
    Some(rel)
}

pub fn delete(app: &AppHandle, ids: &[i64]) -> AppResult<()> {
    let st = state(app);
    let files = st.db.with(|c| repo::delete(c, ids))?;
    for f in files {
        let _ = std::fs::remove_file(st.paths.abs(&f));
    }
    let _ = app.emit(
        events::CLIPBOARD_CHANGED,
        ClipChanged {
            id: 0,
            is_new: false,
        },
    );
    Ok(())
}

fn apply_retention(app: &AppHandle) {
    let st = state(app);
    let s = st.settings.read().clipboard.clone();
    if s.retention_days == 0 && s.retention_max_items == 0 {
        return;
    }
    match st
        .db
        .with(|c| repo::ids_for_retention(c, s.retention_days, s.retention_max_items))
    {
        Ok(ids) if !ids.is_empty() => {
            tracing::info!(count = ids.len(), "按保留策略清理剪贴板历史");
            let _ = delete(app, &ids);
        }
        Ok(_) => {}
        Err(err) => tracing::warn!("保留策略清理失败：{err}"),
    }
}

/// 把一条历史转成可写入剪贴板的内容。
pub fn payload_of(app: &AppHandle, id: i64, plain: bool) -> AppResult<ClipboardPayload> {
    let st = state(app);
    let detail = st.db.with(|c| repo::get_detail(c, id))?;
    Ok(match detail.item.kind.as_str() {
        "image" => {
            let rel = detail
                .item
                .file_path
                .ok_or_else(|| crate::error::AppError::msg("图片文件丢失"))?;
            let bytes = std::fs::read(st.paths.abs(&rel))?;
            let image = imaging::decode(&bytes)?;
            let scale = imaging::png_density(&bytes).unwrap_or(1.0);
            // Windows 直接复用历史里的无损文件，和刚截图时提供相同格式。勿把 JPEG 当 PNG。
            let png = if cfg!(windows) {
                bytes.starts_with(b"\x89PNG\r\n\x1a\n").then_some(bytes)
            } else {
                imaging::has_alpha(&image).then_some(bytes)
            };
            ClipboardPayload::Image { image, png, scale }
        }
        "files" => ClipboardPayload::Files(detail.item.files.iter().map(Into::into).collect()),
        _ => ClipboardPayload::Text {
            text: detail.content_text.unwrap_or_default(),
            html: if plain { None } else { detail.content_html },
            rtf: if plain { None } else { detail.content_rtf },
        },
    })
}

/// 多选的几条合成一份剪贴板内容（多选复制、拖几张卡片粘贴）：
/// - 只有一条：和单条一样；
/// - 都是文字类（文字、链接、颜色、验证码）：按顺序一条一行拼起来；
/// - 有图片或文件：合成一个文件列表（图片用数据目录里存的那份），文字类的这时放不进去，略过
pub fn payload_of_many(app: &AppHandle, ids: &[i64], plain: bool) -> AppResult<ClipboardPayload> {
    match ids {
        [] => return Err(crate::error::AppError::msg("没有选中的记录")),
        [id] => return payload_of(app, *id, plain),
        _ => {}
    }
    let st = state(app);
    let details = st
        .db
        .with(|c| ids.iter().map(|id| repo::get_detail(c, *id)).collect::<AppResult<Vec<_>>>())?;
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for d in details {
        match d.item.kind.as_str() {
            "image" => files.extend(d.item.file_path.as_deref().map(|rel| st.paths.abs(rel))),
            "files" => files.extend(d.item.files.iter().map(Into::into)),
            _ => texts.extend(d.content_text.filter(|t| !t.is_empty())),
        }
    }
    Ok(if files.is_empty() {
        ClipboardPayload::Text {
            text: texts.join("\n"),
            html: None,
            rtf: None,
        }
    } else {
        ClipboardPayload::Files(files)
    })
}

/// 多选粘贴：几条按勾选顺序分成几段，一段一段粘。文字和图片 / 文件混在一起时一份剪贴板装不下
/// （合成文件列表的话文字就丢了，多数程序也只认一种格式），所以挨着的文字合成一段、图片和文件各自一段。
/// 只有文字、或者只有图片文件时还是合成一份（`payload_of_many`），一次粘完。
/// 对方一次只收一个文件的不走这里，见 `one_by_one`
pub fn paste_runs(app: &AppHandle, ids: &[i64], plain: bool) -> AppResult<Vec<ClipboardPayload>> {
    let st = state(app);
    let kinds = st.db.with(|c| {
        ids.iter()
            .map(|id| repo::get_detail(c, *id).map(|d| d.item.kind))
            .collect::<AppResult<Vec<_>>>()
    })?;
    let is_text = |k: &str| k != "image" && k != "files";
    let mixed = kinds.iter().any(|k| is_text(k)) && kinds.iter().any(|k| !is_text(k));
    if !mixed {
        return Ok(vec![payload_of_many(app, ids, plain)?]);
    }
    let mut runs: Vec<ClipboardPayload> = Vec::new();
    for (id, kind) in ids.iter().zip(&kinds) {
        let payload = payload_of(app, *id, plain)?;
        if is_text(kind) {
            if let (Some(ClipboardPayload::Text { text: prev, html, rtf }), ClipboardPayload::Text { text, .. }) =
                (runs.last_mut(), &payload)
            {
                // 挨着的几段文字拼成一段（格式只留纯文字，几段的格式拼不到一起）
                prev.push('\n');
                prev.push_str(text);
                *html = None;
                *rtf = None;
                continue;
            }
        }
        runs.push(payload);
    }
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervening_copy_cancels_old_selection_echo() {
        let pending = || Some(Echo {
            text: "one\ntwo".into(),
            until: Instant::now() + ECHO_WINDOW,
            backup: None,
        });
        let text = || ClipboardSnapshot {
            text: Some(" one\r\ntwo ".into()),
            ..Default::default()
        };
        let mut next = pending();
        assert!(take_echo(&mut next, &text()).is_some());
        assert!(next.is_none());
        for other in [
            ClipboardSnapshot { image: Some(image::RgbaImage::new(2, 2)), ..text() },
            ClipboardSnapshot { files: vec!["new.png".into()], ..text() },
            ClipboardSnapshot { text: Some("new".into()), ..Default::default() },
        ] {
            let mut next = pending();
            assert!(take_echo(&mut next, &other).is_none());
            assert!(take_echo(&mut next, &text()).is_none());
        }
    }

    #[test]
    fn detects_links_and_colors() {
        assert!(is_url("https://example.com/a?b=1"));
        assert!(!is_url("see https://example.com"));
        assert!(!is_url("ftp://x"));
        assert!(is_color("#FF5733"));
        assert!(is_color("#fff"));
        assert!(is_color("rgb(1, 2, 3)"));
        assert!(!is_color("#GGGGGG"));
        assert!(!is_color("FF5733"));
    }

    /// 旧配置的 respectPrivacyFlag：true → 不记，false / 没有 → 隐藏保护（新默认）；换完旧键不再留着
    #[test]
    fn old_privacy_flag_maps_to_mode() {
        let parse = |json: &str| {
            serde_json::from_str::<crate::settings::Settings>(json)
                .unwrap()
                .sanitized()
                .clipboard
        };
        let on = parse(r#"{"clipboard":{"respectPrivacyFlag":true}}"#);
        assert_eq!(on.privacy_mode, "skip");
        assert!(!on.extra.contains_key("respectPrivacyFlag"));
        assert_eq!(parse(r#"{"clipboard":{"respectPrivacyFlag":false}}"#).privacy_mode, "protect");
        assert_eq!(parse("{}").privacy_mode, "protect");
        assert_eq!(parse(r#"{"clipboard":{"privacyMode":"record"}}"#).privacy_mode, "record");
        assert_eq!(parse(r#"{"clipboard":{"privacyMode":"bogus"}}"#).privacy_mode, "protect");
        assert_eq!(parse("{}").privacy_expire_mins, 10);
    }

    /// 一排照片扫过去：同时只做一张，排到时已经不看的不做
    #[test]
    fn large_pictures_are_made_one_at_a_time() {
        let (busy, most, made) = (AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0));
        std::thread::scope(|s| {
            for i in 0..6 {
                let (busy, most, made) = (&busy, &most, &made);
                s.spawn(move || {
                    let got = one_at_a_time(|| i % 2 == 0, || {
                        most.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(5));
                        busy.fetch_sub(1, Ordering::SeqCst);
                        made.fetch_add(1, Ordering::SeqCst);
                    });
                    assert_eq!(got.is_some(), i % 2 == 0);
                });
            }
        });
        assert_eq!((most.into_inner(), made.into_inner()), (1, 3));
    }

    #[test]
    fn preview_is_bounded() {
        let long = "字".repeat(1000);
        assert_eq!(preview(&long).chars().count(), PREVIEW_CHARS);
        assert_eq!(preview("  hi  "), "hi");
    }
}
