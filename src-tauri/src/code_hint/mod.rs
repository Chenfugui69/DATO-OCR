//! 输入框旁边的验证码：光标进到要填验证码的输入框（或者鼠标停在上面）时，旁边出现一个小条，点一下就填进去。
//! 两步验证的、短信和邮件里收到的都从这里走。
//!
//! 几条不能破的规矩：
//! - **填错地方最严重**。填之前重新认一遍：还是那个程序、那个网站、那个输入框，还是空的；每打一个字再看一眼，
//!   不在了马上停。不按回车，不替用户提交。
//! - **网站对不上就不拿出验证码**（见 `rules`）。小条上一直写着现在是哪个网站。
//! - **不用的人零开销**：没有两步验证、手里也没有刚收到的验证码时，盯输入框的线程根本不存在。
//! - 验证码不给页面（用户点了眼睛的那一个除外），网址、标题、标签不进日志。
//! - 问别的程序都在自己的线程上（`code-hint`），主线程不等它；拿着锁的时候不问别人。
//!
//! 分工：`detect` 看像不像验证码框，`rules` 定该提示什么，`place` 定摆在哪，`watch` 是盯着输入框的那条线程，
//! `fill` 填，这里管开关和小条的窗口。

pub mod detect;
mod fill;
mod place;
pub mod rules;
mod watch;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::otp::recent::{self, Kind, Kinds};
use crate::platform::fields::{self, Field, Row};
use crate::platform::{self, FloatingKind, PhysicalRect};
use crate::settings::CodeSettings;
use crate::state::state;
use crate::{events, lifecycle, totp, wm};

use place::Grow;
use rules::{ItemId, Offer, Site};

pub const WINDOW: &str = "codehint";

/// 小条四周留给阴影的边（逻辑像素），跟着事件交给页面
const MARGIN: f64 = 28.0;
/// 小条最大能有多大。窗口一开始就按这个大小开，展开列表时窗口不动，只是里面长开，不会抖一下
const PANEL: (f64, f64) = (320.0, 300.0);
/// 离输入框多远
const GAP: f64 = 8.0;
/// 刚出来的这一会儿点了不算：用户可能正要点它底下的东西
const ARM_AFTER: Duration = Duration::from_millis(350);
/// 小条正好出在鼠标底下、鼠标又一直没动过：要等这么久才算。网页可以哄用户在一个地方连着点，
/// 再把光标放进验证码框，让小条正好弹在那儿替它接住一下。鼠标挪过一点就不用等
const ARM_UNDER: Duration = Duration::from_millis(1500);
/// 挪了这么多（物理像素）算动过
const NUDGE: i32 = 6;
/// 页面的收起动画做完，再真的藏窗口
const LEAVE: Duration = Duration::from_millis(150);
/// 从「选一个…」里挑：最多列几个
const PICKS: usize = 5;

// ───────────────────────── 开关 ─────────────────────────

enum Msg {
    /// 别的程序那边有动静
    Field(fields::Event),
    /// 手里的验证码变了、设置改了：马上重新看一遍
    Recheck,
    /// 用户点了叉
    Closed(u64),
    /// 填完了、没填成：小条收掉。`quiet` 是哪个网站，先安静一会儿；一个字都没打的不给，用户照提示再点一下就得再出来
    Done { token: u64, quiet: Option<String> },
    Stop,
}

/// 开监听时会拿着它等主线程一下，所以主线程上不许碰（`reconfigure` 是另起线程做的）
static RUNNING: Mutex<Option<Sender<Msg>>> = Mutex::new(None);
/// 该开、可是没有「辅助功能」权限。授权之后系统不通知我们，靠 [`tick`] 看
static WAITING_PERMISSION: AtomicBool = AtomicBool::new(false);

/// 条件变了就调：启动、改设置、两步验证加了删了、收到验证码、验证码过期。
/// 要查一次数据库，放在别的线程上做，主线程也能调
pub fn reconfigure(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new().name("code-hint-config".into()).spawn(move || {
        // 前后两次不能交错，不然可能按旧的结果把刚开的又关了
        static APPLYING: Mutex<()> = Mutex::new(());
        let _one = APPLYING.lock();
        apply(&app);
    });
}

/// 收到的验证码提示哪几种。总开关关着就是一种都不提示
fn kinds(codes: &CodeSettings) -> Kinds {
    Kinds { sms: codes.hint_enabled && codes.hint_sms, mail: codes.hint_enabled && codes.hint_mail }
}

/// 要不要盯着输入框：开着、而且手里有东西可填。都没有就不启动
fn wanted(app: &AppHandle) -> bool {
    let codes = state(app).settings.read().codes.clone();
    needed(&codes, recent::any, || totp::any(app))
}

/// `received`：手里有没有这几种收到的验证码；`totp`：有没有两步验证（要查数据库，用不着就不查）
fn needed(codes: &CodeSettings, received: impl FnOnce(Kinds) -> bool, totp: impl FnOnce() -> bool) -> bool {
    codes.hint_enabled && (received(kinds(codes)) || (codes.hint_totp && totp()))
}

fn apply(app: &AppHandle) {
    let wanted = wanted(app);
    let allowed = fields::allowed();
    WAITING_PERMISSION.store(wanted && !allowed, Ordering::SeqCst);
    let mut running = RUNNING.lock();
    if !(wanted && allowed) {
        // 只说一声就走，不等那条线程：它可能正在问一个卡着的程序
        if let Some(tx) = running.take() {
            let _ = tx.send(Msg::Stop);
            tracing::info!(wanted, allowed, "不盯验证码输入框了");
        }
        return;
    }
    // 已经在跑：重新看一眼（新的验证码到了，光标可能正在框里等着）
    if running.as_ref().is_some_and(|tx| tx.send(Msg::Recheck).is_ok()) {
        return;
    }
    match watch::start(app) {
        Ok(tx) => {
            *running = Some(tx);
            tracing::info!("开始盯验证码输入框");
        }
        Err(err) => tracing::warn!("盯验证码输入框没开成：{err}"),
    }
}

/// 几秒调一次（跟着清理过期验证码的那条线程走，不另开）：手里的过期了、刚给了权限，都要重新看开不开
pub fn tick(app: &AppHandle) {
    let expired = recent::prune();
    let granted = WAITING_PERMISSION.load(Ordering::SeqCst) && fields::allowed();
    if expired || granted {
        reconfigure(app);
    }
}

/// 收到一个验证码（短信、邮件、别的设备同步来的）。`origin` 是原文，只看不留
pub fn received(app: &AppHandle, kind: Kind, code: &str, source: &str, origin: &str) {
    let on = kinds(&state(app).settings.read().codes).has(kind);
    // 这种关着就不留：用不上的验证码没道理在内存里放着
    if on && recent::push(kind, code, source, origin) {
        reconfigure(app);
    }
}

/// 退出前把浏览器的辅助功能树关回去，不然它要一直慢到重启。对方卡着也只等这么一小会儿
pub fn shutdown() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        fields::close_trees();
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(Duration::from_millis(400));
}

fn tell(msg: Msg) {
    if let Some(tx) = RUNNING.lock().as_ref() {
        let _ = tx.send(msg);
    }
}

// ───────────────────────── 小条 ─────────────────────────

/// 亮着的（或者正要亮的）那一条
#[derive(Clone)]
struct Shown {
    token: u64,
    pid: i32,
    field: Field,
    row: Option<Row>,
    site: Site,
    offer: Offer,
    /// 鼠标停在上面才出来的，光标还不在里面
    hover: bool,
    /// 点了「选一个…」
    picking: bool,
    /// 用户点了，正在填：先别因为"输入框变了"收起
    filling: bool,
    /// 什么时候给页面的
    asked: Instant,
    /// 页面量好、摆好了才有
    spot: Option<Spot>,
}

/// 摆在哪了
#[derive(Clone)]
struct Spot {
    at: Instant,
    /// 窗口，和小条本身（屏幕物理像素）
    window: PhysicalRect,
    panel: PhysicalRect,
    grow: Grow,
    scale: f64,
    /// 页面上点得到的几块（逻辑像素，相对窗口）
    areas: Vec<[f64; 4]>,
    /// 出来的时候鼠标就在它底下：那时鼠标在哪
    under: Option<(i32, i32)>,
}

impl Spot {
    /// 这时候的点击算不算数
    fn armed(&self, cursor: Option<(i32, i32)>) -> bool {
        let still = match (self.under, cursor) {
            (Some(then), Some(now)) => (then.0 - now.0).abs() < NUDGE && (then.1 - now.1).abs() < NUDGE,
            _ => false,
        };
        self.at.elapsed() >= if still { ARM_UNDER } else { ARM_AFTER }
    }
}

impl Shown {
    /// 小条要让开的地方：一排小格子要让开整排
    fn anchor(&self) -> PhysicalRect {
        self.row.as_ref().map_or(self.field.rect, |r| r.rect)
    }
}

static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
static TOKEN: AtomicU64 = AtomicU64::new(0);
/// 窗口每次摆好显示加一。迟到的「藏起来」对一下这个号，不会藏掉刚弹出来的
static PLACED: AtomicU64 = AtomicU64::new(0);

/// 给页面的内容。只有名字、位数、到什么时候，没有验证码
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    token: u64,
    margin: f64,
    /// 现在是哪个网站 / 程序
    place: String,
    /// 是程序，不是网站
    is_app: bool,
    /// 这个输入框嵌在谁家的网页里（和 `place` 不是一家时才有）
    framed: Option<String>,
    kind: &'static str,
    items: Vec<Item>,
    /// 收到的验证码写明了只给这个网站用
    bound: Option<String>,
    /// 先用星号盖住
    mask: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    id: String,
    title: String,
    subtitle: String,
    digits: usize,
    /// 两步验证：多久换一个（秒）
    period_secs: Option<u32>,
    /// 收到的：什么时候收到的、到什么时候（Unix 毫秒）
    at_ms: Option<i64>,
    until_ms: Option<i64>,
    /// 它平时用在哪个网站（和现在这个不是一家时才有）
    usual: Option<String>,
}

fn totp_item(brief: &totp::Brief) -> Item {
    let (title, subtitle) = if brief.issuer.is_empty() {
        (brief.account.clone(), String::new())
    } else {
        (brief.issuer.clone(), brief.account.clone())
    };
    Item {
        id: ItemId::Totp(brief.id).to_string(),
        title,
        subtitle,
        digits: brief.digits as usize,
        period_secs: Some(brief.period),
        at_ms: None,
        until_ms: None,
        usual: None,
    }
}

fn received_item(r: &recent::Received) -> Item {
    Item {
        id: ItemId::Received(r.id).to_string(),
        title: r.from.clone(),
        subtitle: String::new(),
        digits: r.code.len(),
        period_secs: None,
        at_ms: Some(r.at_ms),
        until_ms: Some(r.until_ms),
        usual: None,
    }
}

fn view(app: &AppHandle, shown: &Shown) -> View {
    let (kind, items, bound) = match &shown.offer {
        Offer::Choices { received, totp: ids } => {
            let stock = totp::recent(app, usize::MAX).unwrap_or_default();
            let mut items: Vec<Item> = received.iter().filter_map(|id| recent::get(*id)).map(|r| received_item(&r)).collect();
            items.extend(ids.iter().filter_map(|id| stock.iter().find(|b| b.id == *id)).map(totp_item));
            ("choices", items, None)
        }
        Offer::Bound { site } => ("bound", Vec::new(), Some(site.clone())),
        Offer::Unmatched => ("unmatched", Vec::new(), None),
    };
    View {
        token: shown.token,
        margin: MARGIN,
        place: shown.site.label().to_string(),
        is_app: matches!(shown.site, Site::App { .. }),
        framed: shown.site.embedded_in().map(String::from),
        kind,
        items,
        bound,
        mask: state(app).settings.read().codes.hint_mask,
    }
}

fn create(app: &AppHandle) {
    if app.get_webview_window(WINDOW).is_some() {
        return;
    }
    let builder = wm::builder(app, WINDOW)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .focused(false)
        // 永远拿不到键盘：光标得一直留在用户的输入框里
        .focusable(false)
        .inner_size(PANEL.0 + MARGIN * 2.0, PANEL.1 + MARGIN * 2.0);
    match platform::build_floating(builder, FloatingKind::Panel) {
        Ok(window) => {
            platform::set_no_activate(&window);
            platform::set_click_areas(&window, None, pressed);
            platform::set_exclude_from_capture(&window, true);
        }
        Err(err) => tracing::warn!("创建验证码小条失败：{err}"),
    }
}

/// 多半马上要用：窗口先建好等着
fn warm(app: &AppHandle) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || lifecycle::warm(&ui, WINDOW, create));
}

/// 亮出来。先把内容给页面，页面量好自己多大再来要位置（[`place`]），那时才真的显示
fn present(app: &AppHandle, mut shown: Shown) {
    shown.token = TOKEN.fetch_add(1, Ordering::SeqCst) + 1;
    let view = view(app, &shown);
    let token = shown.token;
    *SHOWN.lock() = Some(shown);
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        lifecycle::when_ready(&ui, WINDOW, create, move |app, _| {
            // 第一次要等窗口建好，这期间可能已经收了、换了
            if SHOWN.lock().as_ref().is_some_and(|s| s.token == token) {
                let _ = app.emit_to(WINDOW, events::CODE_HINT_SHOW, view);
            }
        });
    });
}

/// 收起。页面先淡出，过一会儿再藏窗口
fn hide(app: &AppHandle) {
    let Some(shown) = SHOWN.lock().take() else { return };
    let _ = app.emit_to(WINDOW, events::CODE_HINT_HIDE, Token { token: shown.token });
    let placed = PLACED.load(Ordering::SeqCst);
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // 淡出的这一小会儿就已经点不到了，点下去落到底下的网页里
        if let Some(window) = ui.get_webview_window(WINDOW) {
            platform::set_click_areas(&window, None, pressed);
        }
    });
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(LEAVE);
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            // 这中间又弹出来了
            if PLACED.load(Ordering::SeqCst) != placed {
                return;
            }
            if let Some(window) = ui.get_webview_window(WINDOW) {
                wm::conceal_floating(&window);
                platform::hide_window(&window);
                let _ = window.hide();
            }
        });
    });
}

/// 要截图了，别挡着、也别被拍进去。拍不拍得到由 `wm::conceal_all_floating` 管，这里只收起来
pub fn dismiss(app: &AppHandle) {
    hide(app);
}

#[derive(Clone, Serialize)]
struct Token {
    token: u64,
}

#[derive(Clone, Serialize)]
struct Area {
    token: u64,
    area: Option<usize>,
}

/// 点了小条上的第几块，转告页面。只有点击在后端就被拦下的平台（Windows）会调到
fn pressed(app: &AppHandle, area: usize) {
    let token = SHOWN.lock().as_ref().map(|s| s.token);
    if let Some(token) = token {
        let _ = app.emit_to(WINDOW, events::CODE_HINT_PRESS, Area { token, area: Some(area) });
    }
}

// ───────────────────────── 页面来问的 ─────────────────────────

/// 编号对得上才给：页面手里可能还是上一条
fn current(token: u64) -> AppResult<Shown> {
    SHOWN
        .lock()
        .as_ref()
        .filter(|s| s.token == token)
        .cloned()
        .ok_or_else(|| AppError::msg("这个提示已经收起了"))
}

/// 页面刚加载好（或者网页进程崩了重新加载）时来取
pub fn current_view(app: &AppHandle) -> Option<View> {
    let shown = SHOWN.lock().clone()?;
    Some(view(app, &shown))
}

/// 页面量好的大小（逻辑像素）和点得到的几块
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Measured {
    width: f64,
    height: f64,
    /// 每块 [左, 上, 宽, 高]，相对窗口左上角。第一次还不知道从哪头长，按 [`Grow::Down`] 算好给，后端再换
    areas: Vec<[f64; 4]>,
}

#[derive(Serialize)]
pub struct Position {
    /// 从哪头长：页面把小条贴在窗口的上边还是下边
    grow: Grow,
}

/// 页面量好了：第一次摆位置、显示；展开、收回列表时只更新点得到的地方，窗口不动
pub fn place(app: &AppHandle, token: u64, measured: Measured) -> AppResult<Position> {
    let shown = current(token)?;
    let (w, h) = (measured.width.clamp(1.0, PANEL.0), measured.height.clamp(1.0, PANEL.1));
    let areas: Vec<[f64; 4]> = measured.areas.into_iter().filter(|a| a.iter().all(|v| v.is_finite())).take(16).collect();
    let spot = match shown.spot {
        Some(old) => {
            let height = (h * old.scale).round() as u32;
            let y = if old.grow == Grow::Down { old.panel.y } else { old.panel.bottom() - height as i32 };
            Spot { panel: PhysicalRect::new(old.panel.x, y, old.panel.width, height), areas, ..old }
        }
        None => first_spot(&shown, (w, h), areas)?,
    };
    let grow = spot.grow;
    {
        let mut now = SHOWN.lock();
        let Some(now) = now.as_mut().filter(|s| s.token == token) else {
            return Err(AppError::msg("这个提示已经收起了"));
        };
        now.spot = Some(spot.clone());
    }
    let ui = app.clone();
    app.run_on_main_thread(move || {
        // 排队等主线程的工夫里收了、换了：别再亮出来
        if !SHOWN.lock().as_ref().is_some_and(|s| s.token == token) {
            return;
        }
        let Some(window) = ui.get_webview_window(WINDOW) else { return };
        let first = PLACED.fetch_add(1, Ordering::SeqCst);
        let r = spot.window;
        let _ = platform::set_bounds(&window, r.x, r.y, r.width, r.height);
        if let Err(err) = platform::show_without_activate(&window) {
            tracing::debug!(first, "显示验证码小条失败：{err}");
        }
        platform::set_click_areas(&window, Some(&click_areas(&spot)), pressed);
        wm::reveal_floating(&ui, &window);
    })?;
    Ok(Position { grow })
}

/// 点得到的几块换成屏幕物理像素；第一块是整个小条，别的程序的点击只在它外面才放过去
fn click_areas(spot: &Spot) -> platform::ClickAreas {
    let px = |v: f64| (v * spot.scale).round() as i32;
    platform::ClickAreas {
        window: spot.window,
        panel: spot.panel,
        parts: spot
            .areas
            .iter()
            .map(|a| PhysicalRect::new(spot.window.x + px(a[0]), spot.window.y + px(a[1]), px(a[2]).max(0) as u32, px(a[3]).max(0) as u32))
            .collect(),
    }
}

fn first_spot(shown: &Shown, (w, h): (f64, f64), mut areas: Vec<[f64; 4]>) -> AppResult<Spot> {
    let anchor = shown.anchor();
    let monitor = wm::monitor_at(anchor.x + anchor.width as i32 / 2, anchor.y + anchor.height as i32 / 2)
        .ok_or_else(|| AppError::msg("找不到显示器"))?;
    let scale = monitor.scale_factor.max(0.5);
    let px = |v: f64| (v * scale).round() as i32;
    let size = (px(w) as u32, px(h) as u32);
    let placed = place::place(anchor, size, px(PANEL.1) as u32, px(GAP), monitor.work_area, shown.row.is_some());
    let window = (px(PANEL.0 + MARGIN * 2.0), px(PANEL.1 + MARGIN * 2.0));
    let x = placed.panel.x - px(MARGIN);
    let y = match placed.grow {
        Grow::Down => placed.panel.y - px(MARGIN),
        Grow::Up => {
            // 页面是按贴着上边量的，换成贴着下边
            let shift = PANEL.1 - h;
            areas.iter_mut().for_each(|a| a[1] += shift);
            placed.panel.bottom() + px(MARGIN) - window.1
        }
    };
    Ok(Spot {
        at: Instant::now(),
        window: PhysicalRect::new(x, y, window.0 as u32, window.1 as u32),
        panel: placed.panel,
        grow: placed.grow,
        scale,
        areas,
        under: platform::cursor_position().filter(|(x, y)| placed.panel.contains_point(*x, *y)),
    })
}

/// 用户点了眼睛的那一个码
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Revealed {
    code: String,
    until_ms: Option<i64>,
}

/// 只给列出来的那几个：对不上网站的，点眼睛也不给看
fn offered(shown: &Shown, id: ItemId) -> bool {
    match (&shown.offer, id) {
        (Offer::Choices { received, .. }, ItemId::Received(id)) => received.contains(&id),
        (Offer::Choices { totp, .. }, ItemId::Totp(id)) => totp.contains(&id),
        _ => false,
    }
}

/// 点开看。会解密，不能在主线程上调。明文露着的时候小条不进录屏、不给远程控制的对面看
pub fn reveal(app: &AppHandle, token: u64, item: &str) -> AppResult<Revealed> {
    let shown = current(token)?;
    let id = ItemId::parse(item).filter(|id| offered(&shown, *id)).ok_or_else(|| AppError::msg("这个提示已经收起了"))?;
    let revealed = match id {
        ItemId::Received(id) => {
            let r = recent::get(id).ok_or_else(|| AppError::msg("这个验证码过期了"))?;
            Revealed { code: r.code, until_ms: Some(r.until_ms) }
        }
        ItemId::Totp(id) => {
            // 打不开密钥之类的：小条上没地方写，说在右下角
            let code = totp::code_now(app, id).inspect_err(|err| wm::toast(app, "error", err.to_string()))?;
            Revealed { code: code.code, until_ms: code.valid_until_ms }
        }
    };
    // 先从录屏里排除，再把码交出去
    capturable(app, token, false);
    Ok(revealed)
}

/// 又盖上了
pub fn cover(app: &AppHandle, token: u64) {
    capturable(app, token, true);
}

fn capturable(app: &AppHandle, token: u64, yes: bool) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = ui.get_webview_window(WINDOW) else { return };
        if !SHOWN.lock().as_ref().is_some_and(|s| s.token == token) {
            return;
        }
        if yes {
            wm::reveal_floating(&ui, &window);
        } else {
            wm::conceal_floating(&window);
        }
    });
}

/// 点了「选一个…」：最近用过的几个，只有名字
pub fn expand(app: &AppHandle, token: u64) -> AppResult<Vec<Item>> {
    let shown = current(token)?;
    if shown.offer != Offer::Unmatched {
        return Err(AppError::msg("这个提示已经收起了"));
    }
    if let Some(s) = SHOWN.lock().as_mut().filter(|s| s.token == token) {
        s.picking = true;
    }
    let picks = totp::recent(app, PICKS)?;
    Ok(picks
        .iter()
        .map(|b| Item { usual: rules::usual_place(b, &shown.site), ..totp_item(b) })
        .collect())
}

/// 点了叉
pub fn close(token: u64) {
    tell(Msg::Closed(token));
}

/// 点了要填的那一个。`remember`：以后这个网站（程序）直接推荐它
pub fn fill(app: &AppHandle, token: u64, item: &str, remember: bool) -> AppResult<()> {
    let gone = || AppError::msg("这个提示已经收起了");
    let id = ItemId::parse(item).ok_or_else(gone)?;
    let cursor = platform::cursor_position();
    let shown = {
        let mut now = SHOWN.lock();
        let s = now.as_mut().filter(|s| s.token == token).ok_or_else(gone)?;
        // 自己挑的只能从「选一个…」的列表里来，而且那几步确认都走过了
        if !(offered(s, id) || (s.picking && matches!(id, ItemId::Totp(_)))) {
            return Err(gone());
        }
        // 看和占要在同一次锁里：连着来两次的话，只能有一次去填，不然两串数字会交错着打进去
        if s.filling {
            return Ok(());
        }
        // 报错只是让页面知道这一下没算，不会显示出来
        if !s.spot.as_ref().is_some_and(|spot| spot.armed(cursor)) {
            return Err(gone());
        }
        s.filling = true;
        s.clone()
    };
    fill::start(app, shown, id, remember);
    Ok(())
}

// ───────────────────────── 不在这儿提示 ─────────────────────────

/// 提示条上那个「以后不提示」问的是哪个网站。名字只留在后端，不从页面传
static ASK_BLOCK: Mutex<Option<String>> = Mutex::new(None);

/// 点了「以后不提示」
pub fn block_asked_site(app: &AppHandle) -> AppResult<()> {
    let Some(site) = ASK_BLOCK.lock().take() else { return Ok(()) };
    crate::commands::system::update_settings_with(app, |s| s.codes.blocked_sites.push(site))?;
    reconfigure(app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 短信、邮件、两步验证各管各的；都关着、或者开着的那几种手里没有，就不盯输入框
    #[test]
    fn watching_needs_something_to_offer() {
        let codes = |hint_sms, hint_mail, hint_totp| CodeSettings { hint_sms, hint_mail, hint_totp, ..Default::default() };
        let (sms, mail, none) = (Kinds::from(Kind::Sms), Kinds::from(Kind::Mail), Kinds::default());
        for (codes, have, totp, want) in [
            (codes(true, false, false), sms, true, true),
            (codes(true, false, false), mail, true, false),
            (codes(false, true, false), mail, true, true),
            (codes(false, true, false), sms, true, false),
            (codes(false, false, true), sms, true, true),
            (codes(false, false, true), sms, false, false),
            (codes(true, true, true), none, false, false),
            (codes(false, false, false), sms, true, false),
            (CodeSettings { hint_enabled: false, ..codes(true, true, true) }, sms, true, false),
        ] {
            assert_eq!(needed(&codes, |on| have.meets(on), || totp), want, "{codes:?} {have:?} {totp}");
        }
        let off = CodeSettings { hint_enabled: false, ..codes(true, true, true) };
        assert_eq!(kinds(&off), none, "总开关关着，收到了也不留");
        assert_eq!(kinds(&codes(false, true, true)), mail);
    }

    /// 页面里的留边和这里给的窗口大小要对得上，窄了阴影会被窗口的边切断
    #[test]
    fn the_page_fits_the_window() {
        let css = include_str!("../../../src/views/code-hint/codeHint.css");
        assert!(css.contains(&format!("width: {}px;", PANEL.0)), "小条的宽要和 PANEL 一样");
        assert!(css.contains(&format!("max-height: {}px;", PANEL.1)), "小条最高多少要和 PANEL 一样");
    }
}
