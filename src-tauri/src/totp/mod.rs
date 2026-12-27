//! 两步验证：截图扫到网站给的二维码就能加进来，之后在这里看验证码。
//!
//! 最敏感的一块，规矩比别处严：
//! - 密钥、二维码的原文不给页面、不进日志、报错、剪贴板历史、同步、MCP、截图库。页面只拿得到名字，
//!   和用户点了「显示」（或刚加好、要填回网站）的那一个当前验证码
//! - 丢了密钥，用户就登不进自己的账号：解不开的要明说，不删、不覆盖；每次改动都在旁边留一份副本，
//!   另外可以导出带密码的备份文件
//! - 加解密不在主线程上、不在数据库锁里做（见 store.rs）
//!
//! 分工：`uri` 认二维码，`code` 算验证码，`store` 存，`draft` 放扫到还没加的，`images` 从图片文件里认，
//! `backup` 备份，`guard` 管带二维码的图，`sites` 管用在哪些网站。

pub mod backup;
pub mod code;
mod draft;
pub mod guard;
pub mod images;
pub mod sites;
pub mod store;
pub mod uri;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use zeroize::Zeroizing;

use crate::error::{AppError, AppResult};
use crate::events;
use crate::platform::{self, ClipboardPayload, ScannedCode};
use crate::state::state;
use crate::storage::now_ms;
use crate::{clipboard, i18n, wm};

pub use draft::sweep as sweep_drafts;
use code::{Algorithm, Kind, Secret};
use store::{Account, Added, NewAccount, Sealer, System};
use uri::Entry;

/// 删掉的留多久
const TRASH_MS: i64 = 30 * 86_400_000;
/// 复制出去的验证码多久后从剪贴板里清掉
pub const CLEAR_AFTER: Duration = Duration::from_secs(30);

// ───────────────────────── 启动 ─────────────────────────

/// 启动时在后台做：表里少了的从副本补回来、清掉删了太久的、记下有哪些密钥（扫码时认重复用）
pub fn start(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new().name("totp-start".into()).spawn(move || {
        if save_copy(&app) > 0 {
            announce(&app);
        }
        purge_expired(&app);
        // 一个都没有就不解密：macOS 上第一次解密要去钥匙串取主密钥，不该为没用到的功能弹框
        if state(&app).db.with(|c| store::any(c)).unwrap_or(false) {
            if let Err(err) = list(&app) {
                tracing::warn!("读两步验证失败：{err}");
            }
        }
    });
}

/// 清掉「最近删除」里过了 30 天的。启动时一次，之后跟着定时清理跑
pub fn purge_expired(app: &AppHandle) {
    match state(app).db.with(|c| store::purge_before(c, now_ms() - TRASH_MS)) {
        Ok(0) => {}
        Ok(count) => {
            tracing::info!(count, "清掉了删除满 30 天的两步验证");
            changed(app);
        }
        Err(err) => tracing::warn!("清理删除的两步验证失败：{err}"),
    }
}

fn local_copy(app: &AppHandle) -> PathBuf {
    state(app).paths.root().join(backup::LOCAL_COPY)
}

/// 写一份本机副本。返回顺带从副本里补回表里几个。
///
/// 这次启动第一次写之前，一定先把副本里有、表里没有的补回来：直接写的话，表丢了东西时
/// 会把副本也盖成少了的样子，两份就都没了。补不成就不写，留着原来那份
fn save_copy(app: &AppHandle) -> usize {
    // 前后两次写不能交错：后写的要在后面读表。里面记的是这次启动补过没有
    static MERGED: Mutex<bool> = Mutex::new(false);
    let mut merged = MERGED.lock();
    let mut back = 0;
    if !*merged {
        // 副本读不懂时第一次会报错、把它挪到旁边，第二次就过了
        match merge_copies(app).or_else(|err| {
            tracing::error!("从本机副本补两步验证没成，再试一次：{err}");
            merge_copies(app)
        }) {
            Ok(count) => {
                *merged = true;
                back = count;
            }
            Err(err) => {
                tracing::error!("从本机副本补两步验证失败，先不写副本：{err}");
                return 0;
            }
        }
        if back > 0 {
            tracing::warn!(count = back, "两步验证的表里少了，从本机副本补回来了");
        }
    }
    if let Err(err) = backup::write_local(&state(app).db, &local_copy(app)) {
        tracing::error!("写两步验证的本机副本失败：{err}");
    }
    back
}

fn merge_copies(app: &AppHandle) -> AppResult<usize> {
    let st = state(app);
    let mut count = backup::restore_local(&st.db, &local_copy(app))?;
    // 用户把数据放在移动硬盘上、哪次没接上时，程序先用默认位置顶着。那时加的两步验证在默认位置的副本里：
    // 接上之后并进来，不然用户以为存好了、却再也看不到。并过就改名，以后删掉的不会又冒出来
    let stray = st.paths.default_root.join(backup::LOCAL_COPY);
    if st.paths.default_root != st.paths.root() && stray.exists() {
        count += backup::restore_local(&st.db, &stray)?;
        std::fs::rename(&stray, stray.with_extension("bak.merged"))?;
    }
    Ok(count)
}

/// 增删改之后：写一份本机副本，告诉页面重拉
fn changed(app: &AppHandle) {
    save_copy(app);
    announce(app);
}

/// 告诉页面重拉。输入框旁边的提示也从这里知道「有没有两步验证」变了
fn announce(app: &AppHandle) {
    let _ = app.emit(events::TOTP_CHANGED, ());
    crate::code_hint::reconfigure(app);
}

// ───────────────────────── 给页面看的 ─────────────────────────

/// 一条，不含密钥和验证码
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Brief {
    pub id: i64,
    pub issuer: String,
    pub account: String,
    pub kind: Kind,
    pub digits: u32,
    pub period: u32,
    pub hosts: Vec<String>,
    pub apps: Vec<String>,
    /// 这台电脑打不开它的密钥
    pub locked: bool,
    pub last_used_at: Option<i64>,
    pub deleted_at: Option<i64>,
}

impl Brief {
    fn new(a: &Account, locked: bool) -> Self {
        Self {
            id: a.id,
            issuer: a.issuer.clone(),
            account: a.account.clone(),
            kind: a.kind,
            digits: a.digits,
            period: a.period,
            hosts: a.hosts.clone(),
            apps: a.apps.clone(),
            locked,
            last_used_at: a.last_used_at,
            deleted_at: a.deleted_at,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct List {
    pub items: Vec<Brief>,
    /// 「最近删除」
    pub trash: Vec<Brief>,
    /// 有打不开的时候：是系统这会儿不肯给密钥（钥匙串弹框里点了拒绝，还能再试），还是真的打不开了
    pub refused: bool,
    /// 导出过备份文件没有
    pub backup: BackupState,
}

/// 备份文件是唯一换了电脑还能用的一份，所以没导出过、导出之后又加了新的，都要在页面上说一句
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupState {
    None,
    Stale,
    Ok,
}

/// 上次导出备份的时间记在这里（Unix 毫秒）
const EXPORTED_AT: &str = "totp_exported_at";

pub fn list(app: &AppHandle) -> AppResult<List> {
    let db = &state(app).db;
    let rows = db.with(|c| store::all(c))?;
    let mut list = summarize(&System, &rows);
    let exported = db.kv_get(EXPORTED_AT)?.and_then(|v| v.parse::<i64>().ok());
    list.backup = backup_state(exported, rows.iter().filter(|a| a.deleted_at.is_none()).map(|a| a.created_at).max());
    Ok(list)
}

fn backup_state(exported_at: Option<i64>, newest: Option<i64>) -> BackupState {
    match (exported_at, newest) {
        (None, _) => BackupState::None,
        (Some(at), Some(newest)) if newest > at => BackupState::Stale,
        _ => BackupState::Ok,
    }
}

fn mark_exported(app: &AppHandle) {
    if let Err(err) = state(app).db.kv_set(EXPORTED_AT, &now_ms().to_string()) {
        tracing::warn!("记两步验证的备份时间失败：{err}");
    }
}

/// 上次导出备份时它正在「最近删除」里，没写进那份文件
fn left_out(exported_at: Option<i64>, deleted_at: Option<i64>) -> bool {
    matches!((exported_at, deleted_at), (Some(exported), Some(deleted)) if deleted <= exported)
}

/// 从「最近删除」放回来一个：那份备份文件里没有它的话，要重新提醒备份，不能还说备份好了
fn put_back(app: &AppHandle, deleted_at: Option<i64>) {
    let db = &state(app).db;
    let exported = db.kv_get(EXPORTED_AT).ok().flatten().and_then(|v| v.parse::<i64>().ok());
    if left_out(exported, deleted_at) {
        if let Err(err) = db.kv_set(EXPORTED_AT, "0") {
            tracing::warn!("记两步验证的备份时间失败：{err}");
        }
    }
}

fn summarize(sealer: &dyn Sealer, rows: &[Account]) -> List {
    let mut known = BTreeSet::new();
    let (mut items, mut trash) = (Vec::new(), Vec::new());
    for row in rows {
        let secret = store::unseal(sealer, row);
        let brief = Brief::new(row, secret.is_err());
        if row.deleted_at.is_some() {
            trash.push(brief);
            continue;
        }
        if let Ok(secret) = &secret {
            known.insert(mark(secret));
        }
        items.push(brief);
    }
    // 最近删的在前
    trash.sort_by_key(|b| std::cmp::Reverse(b.deleted_at));
    *KNOWN.lock() = known;
    let refused = items.iter().any(|b| b.locked) && store::refused(sealer);
    List {
        items,
        trash,
        refused,
        backup: BackupState::Ok,
    }
}

/// 已经加过的密钥的记号（只在内存里）。扫码时靠它说「已经添加过了」：那时遮罩还盖着屏幕，
/// 不能去解密，万一弹出钥匙串的框，用户既看不见也点不到
static KNOWN: Mutex<BTreeSet<[u8; 32]>> = Mutex::new(BTreeSet::new());

/// 掺了这次启动随机生成的一截再取哈希：内存里留的不是能拿去比对的东西
fn mark(secret: &Secret) -> [u8; 32] {
    static SALT: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let mut hash = Sha256::new();
    hash.update(SALT.get_or_init(crate::sync::crypto::random_key));
    hash.update(secret.bytes());
    hash.finalize().into()
}

// ───────────────────────── 验证码 ─────────────────────────

/// 这一刻的验证码
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Code {
    pub id: i64,
    pub code: String,
    /// 到这一刻（Unix 毫秒）换下一个。按次数的是 None
    pub valid_until_ms: Option<i64>,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Code({}, …)", self.id)
    }
}

fn timed(sealer: &dyn Sealer, account: &Account, now: i64) -> AppResult<Code> {
    if account.kind != Kind::Totp {
        return Err(AppError::msg("这一个要点「下一个」才有验证码"));
    }
    let secret = store::unseal(sealer, account)?;
    let (code, until) = code::totp(account.algorithm, &secret, account.period, account.digits, now);
    Ok(Code {
        id: account.id,
        code,
        valid_until_ms: Some(until),
    })
}

/// 页面上正显示着的那几条的当前验证码。取不到的（锁着、按次数的、刚删了）不在结果里
pub fn codes(app: &AppHandle, ids: &[i64]) -> AppResult<Vec<Code>> {
    let rows = state(app).db.with(|c| {
        Ok(ids.iter().take(200).filter_map(|id| store::get(c, *id).ok()).collect::<Vec<_>>())
    })?;
    let now = now_ms();
    Ok(rows.iter().filter_map(|row| timed(&System, row, now).ok()).collect())
}

/// 按次数的：下一个
pub fn hotp_next(app: &AppHandle, id: i64) -> AppResult<Code> {
    let code = store::hotp_next(&state(app).db, &System, id)?;
    // 计数变了，副本要跟上：从旧的副本恢复会把用过的码再给一遍
    changed(app);
    Ok(Code {
        id,
        code,
        valid_until_ms: None,
    })
}

/// 复制验证码：不进历史、不同步、带「别记」的标记，过一会儿自己清掉
pub fn copy(app: &AppHandle, id: i64) -> AppResult<()> {
    let row = state(app).db.with(|c| store::get(c, id))?;
    let code = match row.kind {
        Kind::Totp => timed(&System, &row, now_ms())?.code,
        // 复制的是刚给出去的那一个，不再往下走
        Kind::Hotp => {
            let last = row
                .counter
                .checked_sub(1)
                .ok_or_else(|| AppError::msg("这一个要点「下一个」才有验证码"))?;
            code::hotp(row.algorithm, &store::unseal(&System, &row)?, last, row.digits)
        }
    };
    let payload = ClipboardPayload::Text {
        text: code,
        html: None,
        rtf: None,
    };
    let sequence = clipboard::write_secret_tracked(app, &payload, None)?;
    clear_later(app, sequence);
    mark_used(app, id);
    Ok(())
}

/// 过 [`CLEAR_AFTER`] 剪贴板里还是刚才写的那份就清空；这期间又复制了别的就不动
fn clear_later(app: &AppHandle, sequence: u32) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(CLEAR_AFTER);
        if platform::clipboard_sequence() == sequence && clipboard::clear_own(&app, sequence) {
            tracing::debug!("剪贴板里的验证码到时间了，清掉");
        }
    });
}

/// 记下刚用过（「最近用过的」靠它排）
pub fn mark_used(app: &AppHandle, id: i64) {
    if let Err(err) = state(app).db.with(|c| store::mark_used(c, id)) {
        tracing::warn!("记两步验证的使用时间失败：{err}");
    }
}

// ───────────────────────── 给输入框旁边的提示用的（code_hint）─────────────────────────

/// 有没有能提示的两步验证。一个都没有时，提示那边根本不用盯着焦点。只有按次数的也算没有
pub fn any(app: &AppHandle) -> bool {
    recent(app, 1).is_ok_and(|found| !found.is_empty())
}

/// 能在提示里用的：没删、按时间变的（按次数的点一下少一个，不能自动给）。最近用过的、刚加的在前。不解密
fn usable(rows: Vec<Account>) -> Vec<Brief> {
    let mut rows: Vec<Account> = rows
        .into_iter()
        .filter(|a| a.deleted_at.is_none() && a.kind == Kind::Totp)
        .collect();
    // 刚加的还没用过，可网站马上就要填它：同一家有好几个账号时，它要排在以前那几个前面
    rows.sort_by_key(|a| std::cmp::Reverse(a.last_used_at.unwrap_or(0).max(a.created_at)));
    rows.iter().map(|a| Brief::new(a, false)).collect()
}

/// 能提示的，最近用过的在前，最多 `limit` 个。哪一条用在哪个网站、哪个程序由 `code_hint::rules` 比对
pub fn recent(app: &AppHandle, limit: usize) -> AppResult<Vec<Brief>> {
    let mut found = usable(state(app).db.with(|c| store::all(c))?);
    found.truncate(limit);
    Ok(found)
}

/// 按 id 取当前验证码（点开看、填入用）。会解密，别在主线程上调
pub fn code_now(app: &AppHandle, id: i64) -> AppResult<Code> {
    let row = state(app).db.with(|c| store::get(c, id))?;
    timed(&System, &row, now_ms())
}

/// 记住这一条用在这个网站 / 程序（用户点了「填入并记住」）
pub fn remember_site(app: &AppHandle, id: i64, host: Option<&str>, app_id: Option<&str>) -> AppResult<()> {
    let row = state(app).db.with(|c| store::get(c, id))?;
    let hosts: Vec<String> = row.hosts.iter().cloned().chain(host.map(String::from)).collect();
    let apps: Vec<String> = row.apps.iter().cloned().chain(app_id.map(String::from)).collect();
    update(app, id, &row.issuer, &row.account, &hosts, Some(&apps))
}

// ───────────────────────── 扫码 ─────────────────────────

/// 扫出来的一个码，给页面的样子。两步验证的 `text` 一定是空的，内容在 `otp` 里
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeView {
    #[serde(flatten)]
    pub code: ScannedCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otp: Option<OtpView>,
}

/// 二维码里的两步验证：名字给页面看，密钥留在后端，页面拿 `token` 来加
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtpView {
    pub token: String,
    pub entries: Vec<OtpEntry>,
    pub skipped: Vec<OtpSkipped>,
    /// 谷歌验证器导出的，分了好几张：（第几张，共几张），从 1 数
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch: Option<(u32, u32)>,
    /// 几张里少了哪几张
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<uri::Missing>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OtpEntry {
    pub issuer: String,
    pub account: String,
    pub kind: Kind,
    pub digits: u32,
    pub period: u32,
    /// 已经加过了
    pub duplicate: bool,
    /// 猜它用在哪些网站，加的时候可以改
    pub hosts: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OtpSkipped {
    pub name: String,
    pub reason: String,
}

/// 扫码结果交给页面之前必须过这里：两步验证的原文（里面就是密钥）换成名字和编号。
/// 只对 `otpauth` 开头的做事，普通二维码原样过
pub fn shield(codes: Vec<ScannedCode>) -> Vec<CodeView> {
    codes
        .into_iter()
        .map(|mut code| {
            let otp = uri::parse(&code.text).map(|parsed| {
                zeroize::Zeroize::zeroize(&mut code.text);
                view(draft::put(parsed.clone()), &parsed)
            });
            CodeView { code, otp }
        })
        .collect()
}

fn view(token: String, parsed: &uri::Parsed) -> OtpView {
    let known = KNOWN.lock();
    OtpView {
        token,
        entries: parsed
            .entries
            .iter()
            .map(|e| OtpEntry {
                issuer: e.issuer.clone(),
                account: e.account.clone(),
                kind: e.kind,
                digits: e.digits,
                period: e.period,
                duplicate: known.contains(&mark(&e.secret)),
                hosts: sites::suggest(&e.issuer),
            })
            .collect(),
        skipped: parsed
            .skipped
            .iter()
            .map(|s| OtpSkipped {
                name: s.name.clone(),
                reason: i18n::text(s.reason),
            })
            .collect(),
        // 只有一张时才说得清「第几张，共几张」
        batch: match parsed.batches.as_slice() {
            [one] => Some((one.index + 1, one.size)),
            _ => None,
        },
        missing: parsed.missing(),
    }
}

/// 确认框要的内容。放太久过期了是 `NotFound`
pub fn draft_view(token: &str) -> AppResult<OtpView> {
    let parsed = draft::get(token).ok_or_else(expired)?;
    Ok(view(token.to_string(), &parsed))
}

fn expired() -> AppError {
    AppError::msg("放太久了，重新扫一次二维码")
}

pub fn draft_forget(token: &str) {
    draft::forget(token);
}

/// 这个编号还在不在（没给也算在：只打开页面）
pub fn check_token(token: Option<&str>) -> AppResult<()> {
    match token {
        Some(token) if draft::get(token).is_none() => Err(expired()),
        _ => Ok(()),
    }
}

/// 打开主窗口的两步验证页；给了编号就在那里弹确认框
pub fn open_page(app: &AppHandle, token: Option<&str>) {
    // 编号查过了，只会是我们自己发的十六进制串，直接拼进页面名里没有问题
    let page = token.map_or_else(|| "totp".to_string(), |token| format!("totp:{token}"));
    wm::show_main(app, Some(&page));
}

/// 主窗口里点了「扫屏幕上的二维码」：主窗口让开，每块屏抓一张来扫。扫到的合成一份草稿
pub fn scan_screen(app: &AppHandle) -> AppResult<Option<OtpView>> {
    let shots = crate::capture::grab_without_main(app).inspect_err(|_| {
        // 没有录屏权限：和截图开不了时一样，停在设置里能授权的那一组上
        if platform::permissions().screen_capture == Some(false) {
            wm::show_main(app, Some("settings:permissions"));
        }
    })?;
    let mut found = uri::Parsed::default();
    let mut seen = 0;
    for (_, image) in &shots {
        for code in platform::scan_codes(image)? {
            let text = Zeroizing::new(code.text);
            let Some(parsed) = uri::parse(&text) else { continue };
            // 屏幕上同时有两张不同的：都列出来。同一张（两块屏镜像）只算一次
            if found.merge(parsed) {
                seen += 1;
            }
        }
    }
    tracing::info!(screens = shots.len(), codes = seen, "扫屏幕上的两步验证二维码");
    if seen == 0 {
        return Ok(None);
    }
    Ok(Some(view(draft::put(found.clone()), &found)))
}

// ───────────────────────── 加、改、删 ─────────────────────────

/// 确认框里留下的一个：草稿里的第几个，名字和网站用户可能改过
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pick {
    pub index: usize,
    pub issuer: String,
    pub account: String,
    pub hosts: Vec<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AddResult {
    pub ids: Vec<i64>,
    /// 真的加进来（或从「最近删除」放回来）几个
    pub added: usize,
    /// 本来就有的几个
    pub existing: usize,
}

impl From<&[Added]> for AddResult {
    fn from(added: &[Added]) -> Self {
        let changed = added.iter().filter(|a| a.is_change()).count();
        Self {
            ids: added.iter().map(|a| a.id()).collect(),
            added: changed,
            existing: added.len() - changed,
        }
    }
}

pub fn add(app: &AppHandle, token: &str, picks: Vec<Pick>) -> AppResult<AddResult> {
    let parsed = draft::get(token).ok_or_else(expired)?;
    let items = picks
        .into_iter()
        .map(|p| {
            let entry = parsed.entries.get(p.index).cloned().ok_or_else(expired)?;
            let entry = Entry {
                issuer: uri::tidy(&p.issuer),
                account: uri::tidy(&p.account),
                ..entry
            };
            Ok(NewAccount::new(entry, sites::normalize_hosts(&p.hosts)))
        })
        .collect::<AppResult<Vec<_>>>()?;
    let result = store_new(app, items)?;
    draft::forget(token);
    Ok(result)
}

fn store_new(app: &AppHandle, items: Vec<NewAccount>) -> AppResult<AddResult> {
    let db = &state(app).db;
    let before = db.with(|c| store::all(c))?;
    let added = store::add(db, &System, items)?;
    for one in added.iter().filter(|a| matches!(a, Added::Restored(_))) {
        put_back(app, before.iter().find(|a| a.id == one.id()).and_then(|a| a.deleted_at));
    }
    let result = AddResult::from(added.as_slice());
    // 只记条数，名字也不写
    tracing::info!(added = result.added, existing = result.existing, "加了两步验证");
    if result.added > 0 {
        changed(app);
    }
    // 顺带把「哪些加过了」更新一遍，马上再扫同一张码就认得
    let _ = list(app);
    Ok(result)
}

/// 手动输入的。没有 `Debug`：里面有密钥
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manual {
    pub issuer: String,
    pub account: String,
    pub secret: String,
    pub kind: Kind,
    pub algorithm: Algorithm,
    pub digits: u32,
    pub period: u32,
    pub counter: u64,
    pub hosts: Vec<String>,
}

pub fn add_manual(app: &AppHandle, manual: Manual) -> AppResult<AddResult> {
    let hosts = sites::normalize_hosts(&manual.hosts);
    store_new(app, vec![NewAccount::new(manual_entry(manual)?, hosts)])
}

fn manual_entry(manual: Manual) -> AppResult<Entry> {
    let text = Zeroizing::new(manual.secret);
    let (issuer, account) = (uri::tidy(&manual.issuer), uri::tidy(&manual.account));
    // 有的人会把整个 otpauth:// 网址粘进密钥框：里面什么都有，直接用它的
    if let Some(mut parsed) = uri::parse(&text) {
        if parsed.entries.len() > 1 {
            return Err(AppError::msg("这里面有好几个账号，把它显示成二维码再扫"));
        }
        let Some(entry) = parsed.entries.pop() else {
            return Err(AppError::msg(parsed.skipped.first().map_or("密钥里有不该出现的字符", |s| s.reason)));
        };
        return Ok(Entry {
            issuer: if issuer.is_empty() { entry.issuer.clone() } else { issuer },
            account: if account.is_empty() { entry.account.clone() } else { account },
            ..entry
        });
    }
    if !code::digits_ok(manual.digits) {
        return Err(AppError::msg("验证码的位数不支持（只支持 6、7、8 位）"));
    }
    if !code::period_ok(manual.period) {
        return Err(AppError::msg("更换时间不支持（只支持 1 到 300 秒）"));
    }
    Ok(Entry {
        issuer,
        account,
        kind: manual.kind,
        algorithm: manual.algorithm,
        digits: manual.digits,
        period: manual.period,
        counter: manual.counter,
        secret: uri::decode_secret(&text).map_err(|reason| {
            AppError::msg(if text.trim().is_empty() { "还没填密钥" } else { reason })
        })?,
    })
}

pub fn update(app: &AppHandle, id: i64, issuer: &str, account: &str, hosts: &[String], apps: Option<&[String]>) -> AppResult<()> {
    let hosts = sites::normalize_hosts(hosts);
    let apps = apps.map(sites::normalize_apps);
    state(app)
        .db
        .with(|c| store::update(c, id, &uri::tidy(issuer), &uri::tidy(account), &hosts, apps.as_deref()))?;
    changed(app);
    Ok(())
}

pub fn reorder(app: &AppHandle, ids: &[i64]) -> AppResult<()> {
    state(app).db.with(|c| store::reorder(c, ids))?;
    changed(app);
    Ok(())
}

pub fn remove(app: &AppHandle, id: i64) -> AppResult<()> {
    state(app).db.with(|c| store::remove(c, id))?;
    after_removal(app);
    Ok(())
}

pub fn restore(app: &AppHandle, id: i64) -> AppResult<()> {
    let deleted_at = state(app).db.with(|c| {
        let deleted_at = store::get(c, id)?.deleted_at;
        store::restore(c, id)?;
        Ok(deleted_at)
    })?;
    put_back(app, deleted_at);
    after_removal(app);
    Ok(())
}

pub fn purge(app: &AppHandle, id: i64) -> AppResult<()> {
    state(app).db.with(|c| store::purge(c, id))?;
    changed(app);
    Ok(())
}

fn after_removal(app: &AppHandle) {
    changed(app);
    // 删掉的再扫到要能重新加，放回来的要认得出：把「哪些加过了」更新一遍
    let _ = list(app);
}

// ───────────────────────── 备份文件 ─────────────────────────

/// 挑好了、还在等用户输密码的备份文件（名字，内容）。内容是加密的
static PICKED: Mutex<Option<(String, String)>> = Mutex::new(None);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub path: String,
    pub count: usize,
    /// 打不开、没能写进去的有几个
    pub locked: usize,
}

/// 导出备份文件：先算好内容（密码太短、没东西可导出，先说），再问存到哪。取消了是 None
pub fn export(app: &AppHandle, password: &str) -> AppResult<Option<ExportResult>> {
    use tauri_plugin_dialog::DialogExt;
    let file = backup::export(&state(app).db, &System, password)?;
    let date = chrono::Local::now().format("%Y-%m-%d");
    let picked = app
        .dialog()
        .file()
        .set_title(i18n::text("导出两步验证的备份"))
        .set_file_name(format!("{}-{date}.{}", i18n::text("DATO-OCR-两步验证"), backup::EXTENSION))
        .add_filter(i18n::text("两步验证备份"), &[backup::EXTENSION])
        .blocking_save_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    backup::write_atomic(&path, file.text.as_bytes())?;
    tracing::info!(count = file.count, locked = file.locked, "导出了两步验证的备份");
    mark_exported(app);
    let _ = app.emit(events::TOTP_CHANGED, ());
    Ok(Some(ExportResult {
        path: path.to_string_lossy().into_owned(),
        count: file.count,
        locked: file.locked,
    }))
}

/// 挑一个备份文件，返回文件名。取消了是 None。密码单独问：输错了不用重新挑文件
pub fn pick_backup(app: &AppHandle) -> AppResult<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let picked = app
        .dialog()
        .file()
        .set_title(i18n::text("选两步验证的备份文件"))
        .add_filter(i18n::text("两步验证备份"), &[backup::EXTENSION])
        .blocking_pick_file();
    let Some(path) = picked.and_then(|p| p.into_path().ok()) else {
        return Ok(None);
    };
    let text = backup::read_file(&path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    *PICKED.lock() = Some((name.clone(), text));
    Ok(Some(name))
}

pub fn import_backup(app: &AppHandle, password: &str) -> AppResult<AddResult> {
    let (_, text) = PICKED
        .lock()
        .clone()
        .ok_or_else(|| AppError::msg("先选一个备份文件"))?;
    let was_empty = !state(app).db.with(|c| store::any(c))?;
    let added = backup::import(&state(app).db, &System, &text, password)?;
    *PICKED.lock() = None;
    if was_empty {
        // 现在有的全在这份文件里：不用再催着备份
        mark_exported(app);
    }
    let result = AddResult::from(added.as_slice());
    tracing::info!(added = result.added, existing = result.existing, "从备份恢复了两步验证");
    if result.added > 0 {
        changed(app);
    }
    let _ = list(app);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::store::tests::{entry, ELSEWHERE, HERE, KEY_A, KEY_B, KEY_C};
    use super::*;
    use crate::storage::Db;

    /// `KNOWN` 是全局的，动它的测试不能同时跑
    static SERIAL: Mutex<()> = Mutex::new(());

    fn scanned(text: &str) -> ScannedCode {
        ScannedCode {
            kind: "QR".into(),
            text: text.into(),
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        }
    }

    #[test]
    fn the_page_never_gets_the_secret() {
        let _serial = SERIAL.lock();
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let views = shield(vec![
            scanned(&format!("otpauth://totp/GitHub:octocat?secret={secret}&issuer=GitHub")),
            scanned("https://example.com"),
            scanned(&format!("otpauth://totp/Old:me?secret={secret}&algorithm=MD5")),
        ]);
        let json = serde_json::to_string(&views).unwrap();
        assert!(!json.contains(secret) && !json.contains("otpauth"), "{json}");
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json[0]["text"], "");
        assert_eq!(json[0]["otp"]["entries"][0]["issuer"], "GitHub");
        assert_eq!(json[0]["otp"]["entries"][0]["hosts"][0], "github.com");
        assert_eq!(json[0]["otp"]["entries"][0]["duplicate"], false);
        assert_eq!(json[0]["x"], 1.0);
        // 普通的二维码一个字不变
        assert_eq!(json[1]["text"], "https://example.com");
        assert!(json[1].get("otp").is_none());
        // 加不进来的也要把原文收掉
        assert_eq!(json[2]["text"], "");
        assert_eq!(json[2]["otp"]["skipped"][0]["name"], "Old");
        assert!(!format!("{views:?}").contains(secret));
        // 编号能换回名字
        let token = json[0]["otp"]["token"].as_str().unwrap();
        assert_eq!(draft_view(token).unwrap().entries[0].account, "octocat");
        draft_forget(token);
        assert!(draft_view(token).is_err());
    }

    fn db_with(rows: &[(&str, &str, &dyn Sealer)]) -> Vec<Account> {
        let db = Db::open_in_memory().unwrap();
        for (name, key, sealer) in rows {
            store::add(&db, *sealer, vec![NewAccount::new(entry(name, key), vec![])]).unwrap();
        }
        db.with(|c| store::all(c)).unwrap()
    }

    #[test]
    fn locked_rows_are_listed_as_locked() {
        let _serial = SERIAL.lock();
        let rows = db_with(&[("GitHub", KEY_A, &HERE), ("Google", KEY_B, &ELSEWHERE)]);
        let list = summarize(&HERE, &rows);
        assert_eq!(list.items.iter().map(|b| b.locked).collect::<Vec<_>>(), [false, true]);
        assert_eq!(list.items[1].issuer, "Google");
        assert!(!list.refused);
        // 扫到加过的那个：认得出来
        let token = shield(vec![scanned(&format!("otpauth://totp/x?secret={KEY_A}"))])[0].otp.clone().unwrap();
        assert!(token.entries[0].duplicate);
        // 给页面的内容里没有密钥，也没有密文
        let json = serde_json::to_string(&list).unwrap();
        assert!(!json.contains(KEY_A) && !json.contains("secret") && !json.contains("sealed"));
        *KNOWN.lock() = BTreeSet::new();
    }

    #[test]
    fn asks_for_a_backup_only_when_one_is_missing() {
        assert_eq!(backup_state(None, Some(5)), BackupState::None);
        assert_eq!(backup_state(Some(9), Some(5)), BackupState::Ok);
        assert_eq!(backup_state(Some(9), Some(10)), BackupState::Stale);
        assert_eq!(backup_state(Some(9), None), BackupState::Ok);
        // 导出时正在「最近删除」里的，放回来以后要重新提醒；导出之后才删的，文件里有它
        assert!(left_out(Some(9), Some(5)));
        assert!(!left_out(Some(9), Some(10)));
        assert!(!left_out(None, Some(5)) && !left_out(Some(9), None));
        assert_eq!(backup_state(Some(0), Some(5)), BackupState::Stale);
    }

    #[test]
    fn hints_use_the_right_ones() {
        let _serial = SERIAL.lock();
        let mut rows = db_with(&[("A", KEY_A, &HERE), ("B", KEY_B, &HERE), ("C", KEY_C, &HERE)]);
        rows.iter_mut().for_each(|a| a.created_at = 1);
        rows[0].last_used_at = Some(5);
        rows[1].last_used_at = Some(9);
        rows[2].kind = Kind::Hotp;
        let names: Vec<_> = usable(rows.clone()).into_iter().map(|b| b.issuer).collect();
        assert_eq!(names, ["B", "A"]);
        rows[1].deleted_at = Some(1);
        assert_eq!(usable(rows).len(), 1);
    }

    /// 同一家存了两个账号：刚扫进来的排前面；用过旧的那个之后，旧的回到前面
    #[test]
    fn the_newest_account_is_offered_first() {
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let mut rows = db_with(&[("旧", secret, &HERE), ("新", "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP", &HERE)]);
        rows.sort_by_key(|a| a.id);
        let names = |rows: &[Account]| usable(rows.to_vec()).into_iter().map(|b| b.issuer).collect::<Vec<_>>();
        (rows[0].created_at, rows[0].last_used_at) = (1000, Some(2000));
        (rows[1].created_at, rows[1].last_used_at) = (3000, None);
        assert_eq!(names(&rows), ["新", "旧"]);
        rows[0].last_used_at = Some(4000);
        assert_eq!(names(&rows), ["旧", "新"]);
    }

    #[test]
    fn a_code_and_when_it_ends() {
        let rows = db_with(&[("RFC", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", &HERE)]);
        let code = timed(&HERE, &rows[0], 59_000).unwrap();
        assert_eq!((code.code.as_str(), code.valid_until_ms), ("287082", Some(60_000)));
        assert!(!format!("{code:?}").contains("287082"));
        assert!(timed(&ELSEWHERE, &rows[0], 59_000).is_err());
    }

    /// 把日志开到最细，正着走一遍、再把能出错的都错一遍：日志、报错、Debug 里都没有密钥、验证码、密码
    #[test]
    fn nothing_secret_reaches_the_log_or_the_errors() {
        use std::io::Write;
        #[derive(Clone, Default)]
        struct Sink(std::sync::Arc<Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let _serial = SERIAL.lock();
        let sink = Sink::default();
        let writer = sink.clone();
        let log = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        let password = "correct horse battery";
        let mut said = String::new();
        let mut code = String::new();
        tracing::subscriber::with_default(log, || {
            let mut say = |what: &dyn std::fmt::Debug| said.push_str(&format!("{what:?}\n"));
            say(&shield(vec![
                scanned(&format!("otpauth://totp/A:b?secret={secret}")),
                scanned(&format!("otpauth://totp/A:b?secret={secret}&digits=99")),
                scanned("otpauth-migration://offline?data=R0VaREdOQlZHWTNUUU9KUQ"),
            ]));
            let db = Db::open_in_memory().unwrap();
            say(&store::add(&db, &HERE, vec![NewAccount::new(entry("A", secret), vec![])]));
            let rows = db.with(|c| store::all(c)).unwrap();
            let now = timed(&HERE, &rows[0], 59_000).unwrap();
            say(&now);
            code = now.code;
            say(&timed(&ELSEWHERE, &rows[0], 59_000).map_err(|e| e.to_string()));
            say(&summarize(&ELSEWHERE, &rows));
            let file = backup::export(&db, &HERE, password).unwrap();
            say(&file);
            say(&backup::import(&db, &HERE, &file.text, "wrong password").map_err(|e| e.to_string()));
            say(&backup::import(&db, &HERE, &file.text, password));
            // 密文解开了，里面却不是我们的内容
            let mut odd = rows[0].clone();
            odd.sealed = HERE.seal(format!("{{\"v\":1,\"secret\":\"{secret}\"}}").as_bytes()).unwrap();
            say(&store::unseal(&HERE, &odd));
        });
        let log = String::from_utf8(sink.0.lock().clone()).unwrap();
        assert!(log.contains("解不开"), "日志真的收到了：{log}");
        let secret_b64 = "MTIzNDU2Nzg5MDEyMzQ1Njc4OTA";
        for leak in [secret, secret_b64, "12345678901234567890", "otpauth", password, "wrong password", code.as_str()] {
            assert!(!log.contains(leak), "日志里有 {leak}");
            assert!(!said.contains(leak), "报错或 Debug 里有 {leak}：{said}");
        }
        *KNOWN.lock() = BTreeSet::new();
    }

    #[test]
    fn typed_in_by_hand() {
        let manual = |secret: &str| Manual {
            issuer: " GitHub ".into(),
            account: String::new(),
            secret: secret.into(),
            kind: Kind::Totp,
            algorithm: Algorithm::Sha1,
            digits: 6,
            period: 30,
            counter: 0,
            hosts: vec![],
        };
        let e = manual_entry(manual("jbsw y3dp ehpk 3pxp")).unwrap();
        assert_eq!((e.issuer.as_str(), &e.secret), ("GitHub", &uri::decode_secret(KEY_A).unwrap()));
        // 粘的是整个网址：参数用它的，名字填了的用填的
        let e = manual_entry(manual(&format!("otpauth://totp/X:me?secret={KEY_A}&digits=8&period=60"))).unwrap();
        assert_eq!((e.issuer.as_str(), e.account.as_str(), e.digits, e.period), ("GitHub", "me", 8, 60));
        let fails = |m: Manual| manual_entry(m).unwrap_err().to_string();
        assert_eq!(fails(manual("  ")), "还没填密钥");
        // 报错里不带填的内容
        assert!(!fails(manual("WRONG-SECRET-018")).contains("018"));
        assert!(!fails(manual("otpauth://totp/a?secret=WRONG018")).contains("WRONG"));
        assert!(manual_entry(Manual { digits: 5, ..manual(KEY_A) }).is_err());
        assert!(manual_entry(Manual { period: 0, ..manual(KEY_A) }).is_err());
    }
}
