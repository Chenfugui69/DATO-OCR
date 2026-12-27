//! 盯着输入框的那条线程（`code-hint`）。
//!
//! 平时睡着：别的程序换了焦点、换了网页、点了鼠标才醒来看一眼。只有这几样时候会自己定时醒：
//! 小条亮着（看鼠标在哪、输入框挪没挪）、这一页像是要登录（看鼠标是不是停在输入框上）、浏览器的树刚打开（等它建好）。
//!
//! 浏览器的树是最贵的一样东西：开着它网页会变慢。所以先看窗口标题（不用开树就拿得到），像登录、验证的页面才开，
//! 几分钟没碰到验证码框就关回去。

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter};

use super::detect::{self, Clues, Verdict};
use super::rules::{self, Offer, Site, Stock};
use super::{hide, present, warm, Area, Msg, Shown, SHOWN};
use crate::error::AppResult;
use crate::otp::recent;
use crate::platform::fields::{self, Asked, Event, Field, FieldKey, FrontApp, Row, Watch};
use crate::platform::{self, PhysicalRect};
use crate::state::state;
use crate::storage::now_ms;
use crate::{events, totp, wm};

/// 有动静之后等这么久再看：换一次焦点常常连着来好几个通知，网页也要一点时间摆好
const SETTLE: Duration = Duration::from_millis(120);
/// 点了鼠标多等一会儿：对方要先处理完这一下
const AFTER_CLICK: Duration = Duration::from_millis(150);
/// 隔这么久看两次位置，没动才弹：页面刚打开时还在排版，弹早了会跟着跳
const STEADY: Duration = Duration::from_millis(70);
/// 在挪的话，过这么久再看
const MOVING: Duration = Duration::from_millis(250);
/// 小条亮着时：多久看一次鼠标在哪、多久核对一次输入框
const GLANCE: Duration = Duration::from_millis(60);
const VERIFY: Duration = Duration::from_millis(300);
/// 没人理它，亮这么久就收
const LINGER: Duration = Duration::from_secs(90);
/// 输入框挪了这么多（物理像素）算挪了
const MOVED: i32 = 3;
/// 鼠标停这么久才算停在上面；多久看一次；半分钟没动过就看得慢一点
const HOVER_REST: Duration = Duration::from_millis(350);
const HOVER_LOOK: Duration = Duration::from_millis(100);
const HOVER_IDLE: Duration = Duration::from_millis(500);
/// 停在上面弹出来的：鼠标离开输入框和小条这么久才收，来得及从一个挪到另一个
const HOVER_LEAVE: Duration = Duration::from_millis(500);
/// 树开着，这么久没碰到像样的输入框就关
const TREE_KEEP: Duration = Duration::from_secs(180);
/// 连着两次不回话的程序，这么久不再问它。别太久：浏览器打开一个重的网页时会忙上一两秒，用户正等着小条
const REST: Duration = Duration::from_secs(8);
/// 用户点了、切回来了、换了页，而这一页像是要验证码的：之后这几个时候再各看一眼。
/// 点「下一步」弹出来的输入框要等动画、等网页去问服务器，第一眼多半还没有；浏览器说焦点换了的那一声也可能漏掉
const AGAIN: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_millis(1200),
    Duration::from_millis(2500),
    Duration::from_millis(5000),
];
/// 点了叉，这个网站这么久不再弹
const CLOSED_FOR_MS: i64 = 10 * 60_000;
/// 刚填完，网页自己会换焦点（六格的一格一格跳），别又弹出来
const QUIET_AFTER_FILL: Duration = Duration::from_secs(5);
/// 页面这么久没来要位置，就当它没收到。第一次要建窗口，最多等四秒（见 `lifecycle`）
const LOST: Duration = Duration::from_secs(6);
/// 正在截图、录屏：过一会儿再来看
const BUSY_RETRY: Duration = Duration::from_millis(1500);

pub(super) fn start(app: &AppHandle) -> AppResult<Sender<Msg>> {
    let (tx, rx) = channel();
    let events = tx.clone();
    let watch = fields::watch(Arc::new(move |event| {
        let _ = events.send(Msg::Field(event));
    }))?;
    let app = app.clone();
    std::thread::Builder::new().name("code-hint".into()).spawn(move || {
        // 刚停掉的那条可能还在收拾（关树、收小条）：等它走了再开始，不然它会把这边刚打开的关掉
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock();
        Watcher::new(app, rx).run(watch);
    })?;
    Ok(tx)
}

/// 找到一个该提示的输入框
struct Found {
    pid: i32,
    field: Field,
    row: Option<Row>,
    site: Site,
    offer: Offer,
}

/// 开着树的时候
struct Tree {
    /// 上次碰到像样的输入框（或者刚打开）
    useful: Instant,
}

struct Pointer {
    at: (i32, i32),
    since: Instant,
    /// 停在这儿已经看过了
    asked: bool,
}

struct Watcher {
    app: AppHandle,
    rx: Receiver<Msg>,
    /// 什么时候再看一眼焦点在哪
    due: Option<Instant>,
    /// 之后还要补查的：树打开以后、用户点了以后、不回话的程序歇够了以后
    later: Vec<Instant>,
    /// 用户刚点了、切回来了、换了页：这一页值得看的话，要排上 [`AGAIN`]
    stirred: bool,
    tree: Option<Tree>,
    /// 开过树、白开了的那一页（程序、标题）：没换页就不再为它开
    fruitless: Option<(i32, String)>,
    /// 最前面的程序和标题（上次看的时候）
    page: (i32, String),
    /// 这一页值得看鼠标是不是停在输入框上
    hovering: bool,
    pointer: Pointer,
    hover_left: Option<Instant>,
    glanced: Option<usize>,
    verified: Instant,
    /// 不回话的程序：连着几次、到什么时候再问
    slow: HashMap<i32, (u32, Instant)>,
    /// 点了叉的网站 → 什么时候（Unix 毫秒）
    closed: HashMap<String, i64>,
    quiet: Option<(String, Instant)>,
    /// 亮满时间自己收了的那个输入框、当时列了什么：焦点没离开过、也没有新收到的，就不再弹
    spent: Option<(FieldKey, Offer)>,
}

/// 今天在哪个网站点了几次叉：（网站、哪一天、几次）。不跟着监听走 —— 只用短信验证码的人，两次之间监听早就停过了
static REFUSALS: Mutex<Vec<(String, i64, u32)>> = Mutex::new(Vec::new());

/// 又点了一次叉，今天第几次
fn refused(site: &str, day: i64) -> u32 {
    let mut all = REFUSALS.lock();
    all.retain(|r| r.1 == day);
    if let Some(r) = all.iter_mut().find(|r| r.0 == site) {
        r.2 += 1;
        return r.2;
    }
    all.push((site.to_string(), day, 1));
    1
}

impl Watcher {
    fn new(app: AppHandle, rx: Receiver<Msg>) -> Self {
        let now = Instant::now();
        Self {
            app,
            rx,
            due: Some(now),
            later: Vec::new(),
            stirred: true,
            tree: None,
            fruitless: None,
            page: (0, String::new()),
            hovering: false,
            pointer: Pointer { at: (i32::MIN, 0), since: now, asked: true },
            hover_left: None,
            glanced: None,
            verified: now,
            slow: HashMap::new(),
            closed: HashMap::new(),
            quiet: None,
            spent: None,
        }
    }

    fn run(mut self, watch: Watch) {
        loop {
            let msg = match self.sleep() {
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => self.rx.recv_timeout(wait),
            };
            match msg {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.hear(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.act();
        }
        // Windows 上认输入框用的是 UIA 的对象，要趁那条线程还在的时候放掉，所以监听最后才停
        hide(&self.app);
        self.spent = None;
        fields::close_trees();
        drop(watch);
    }

    /// 最多睡多久；`None` = 没有动静就一直睡
    fn sleep(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut next: Option<Instant> = self.due;
        let mut sooner = |at: Instant| next = Some(next.map_or(at, |n| n.min(at)));
        self.later.iter().for_each(|at| sooner(*at));
        if let Some(tree) = &self.tree {
            sooner(tree.useful + TREE_KEEP);
        }
        if visible() {
            sooner(now + GLANCE);
        } else if self.hovering {
            let still = self.pointer.since.elapsed() > Duration::from_secs(30);
            sooner(now + if still { HOVER_IDLE } else { HOVER_LOOK });
        }
        next.map(|at| at.saturating_duration_since(now))
    }

    fn hear(&mut self, msg: Msg) {
        // 已经排着一次的不往后推：不停有动静的程序也得有机会看上一眼
        let mut soon = |wait: Duration| {
            let at = Instant::now() + wait;
            self.due = Some(self.due.map_or(at, |d| d.min(at)));
        };
        match msg {
            // 点了、切回来了：用户正在用这一页，之前白开过的也再开一次（登录停久了，下一步才要验证码）
            Msg::Field(Event::Click) => {
                soon(AFTER_CLICK);
                self.fruitless = None;
                self.stirred = true;
            }
            Msg::Field(Event::App) => {
                soon(SETTLE);
                self.later.clear();
                self.fruitless = None;
                self.stirred = true;
            }
            Msg::Field(Event::Focus) => {
                soon(SETTLE);
                // Windows 点「下一步」可能只报焦点变化，标题不变。macOS 关树本身就会报焦点变化。
                if cfg!(windows) {
                    self.fruitless = None;
                    self.stirred = true;
                }
            }
            Msg::Field(Event::Title) => {
                soon(SETTLE);
                self.stirred = true;
            }
            Msg::Recheck => {
                soon(Duration::ZERO);
                // 手里的东西变了：刚才白看了的这一页，现在可能用得上了
                self.fruitless = None;
            }
            Msg::Closed(token) => self.closed(token),
            Msg::Done { token, quiet } => {
                self.quiet = quiet.map(|site| (site, Instant::now() + QUIET_AFTER_FILL));
                if SHOWN.lock().as_ref().is_some_and(|s| s.token == token) {
                    hide(&self.app);
                }
            }
            Msg::Stop => {}
        }
    }

    fn act(&mut self) {
        let now = Instant::now();
        let before = self.later.len();
        self.later.retain(|at| *at > now);
        if self.due.is_some_and(|d| d <= now) || self.later.len() != before {
            self.due = None;
            self.look();
        }
        if self.tree.as_ref().is_some_and(|t| t.useful.elapsed() >= TREE_KEEP) {
            self.tree = None;
            self.fruitless = Some(self.page.clone());
            fields::close_trees();
        }
        if visible() {
            self.tend();
        } else if self.hovering {
            self.hover();
        }
    }

    /// 正在截图、长截图、录屏：不弹，也别被拍进去
    fn busy(&self) -> bool {
        let st = state(&self.app);
        st.capture.is_busy() || st.longshot.is_active() || crate::gif_record::is_active()
    }

    // ───────────── 焦点 ─────────────

    fn look(&mut self) {
        // 正在替用户填：焦点怎么动都是我们自己弄的
        if SHOWN.lock().as_ref().is_some_and(|s| s.filling) {
            return;
        }
        if self.busy() {
            hide(&self.app);
            self.hovering = false;
            self.due = Some(Instant::now() + BUSY_RETRY);
            return;
        }
        let found = self.focused();
        match found {
            Some(found) => {
                // 找到了，不用再补查。还在动的由 `show` 自己排下一次
                self.later.clear();
                self.show(found, false);
            }
            None => {
                self.spent = None;
                // 鼠标停在上面弹出来的不归焦点管
                if SHOWN.lock().as_ref().is_some_and(|s| !s.hover) {
                    hide(&self.app);
                }
            }
        }
    }

    fn focused(&mut self) -> Option<Found> {
        self.hovering = false;
        let front = fields::front().filter(|f| !f.own && !rules::keep_away(&f.id))?;
        if self.resting(front.pid) {
            return None;
        }
        let title = self.ask(front.pid, fields::title(front.pid)).unwrap_or_default();
        self.page = (front.pid, title.clone());
        let codes = state(&self.app).settings.read().codes.clone();
        let services = if codes.hint_totp { totp::recent(&self.app, usize::MAX).unwrap_or_default() } else { Vec::new() };
        // 手里正拿着刚收到的验证码：哪一页都可能是
        let worth = recent::any(super::kinds(&codes))
            || detect::worth_asking(&title, services.iter().map(|b| b.issuer.as_str()));
        let stirred = std::mem::take(&mut self.stirred);
        if worth {
            self.open_tree(front.pid);
            if stirred {
                // 连着点好几下，只留最后一下的；树刚打开时排的那两次在这几次的范围里，不用另外留
                let now = Instant::now();
                self.later = AGAIN.iter().map(|after| now + *after).collect();
            }
        }
        self.hovering = worth && codes.hint_hover;
        if fields::needs_tree(front.pid, &front.id) {
            return None;
        }
        let field = self.ask(front.pid, fields::focused(front.pid))?;
        self.consider(&front, &title, field)
    }

    fn open_tree(&mut self, pid: i32) {
        if self.fruitless.as_ref() == Some(&self.page) {
            return;
        }
        self.fruitless = None;
        let now = Instant::now();
        if fields::open_tree(pid) {
            // 自动聚焦早就发生过了，不会再有通知：等树建好了自己再看两次
            self.later = fields::TREE_READY.iter().map(|after| now + *after).collect();
            self.tree = Some(Tree { useful: now });
        } else if self.tree.is_none() {
            // 树是早先打开的（换回了这个程序）：接着用
            self.tree = Some(Tree { useful: now });
        }
    }

    /// 问了一句，对方有没有回话记在账上
    fn ask<T>(&mut self, pid: i32, asked: Asked<T>) -> Option<T> {
        match asked {
            Asked::Got(v) => {
                self.slow.remove(&pid);
                Some(v)
            }
            Asked::Nothing => None,
            Asked::Stuck => {
                let (times, until) = self.slow.entry(pid).or_insert((0, Instant::now()));
                *times += 1;
                if *times >= 2 {
                    *until = Instant::now() + REST;
                    // 像是要验证码的那一页（树开着）：歇够了自己再看一眼，不等用户再点
                    if self.tree.is_some() {
                        self.later.push(*until + SETTLE);
                    }
                    tracing::info!("前面的程序不回话，过一会儿再看有没有验证码框");
                }
                None
            }
        }
    }

    fn resting(&mut self, pid: i32) -> bool {
        match self.slow.get(&pid) {
            Some((times, until)) if *times >= 2 => {
                if Instant::now() < *until {
                    return true;
                }
                self.slow.remove(&pid);
                false
            }
            _ => false,
        }
    }

    // ───────────── 认 ─────────────

    /// 这个输入框该不该提示、提示什么
    fn consider(&mut self, front: &FrontApp, title: &str, field: Field) -> Option<Found> {
        // 已经写了东西的不打扰
        if field.chars.unwrap_or(0) > 0 {
            return None;
        }
        let judge = |row: usize| {
            detect::judge(&Clues { ids: &field.ids, texts: &field.texts, title, size: field.size(), row })
        };
        if judge(0) == Verdict::No {
            return None;
        }
        let row = detect::is_cell(field.size()).then(|| fields::row_of(&field)).flatten();
        if row.as_ref().is_some_and(|r| r.chars > 0) {
            return None;
        }
        let verdict = judge(row.as_ref().map_or(0, |r| r.count));
        if let Some(tree) = &mut self.tree {
            tree.useful = Instant::now();
        }
        let page = self.ask(front.pid, fields::page_of(&field.key))?;
        let site = rules::site_of(&page, front)?;
        let codes = state(&self.app).settings.read().codes.clone();
        if !codes.hint_enabled || site.blocked(&codes.blocked_sites) {
            return None;
        }
        if self.quiet.as_ref().is_some_and(|(s, until)| s == site.key() && Instant::now() < *until) {
            return None;
        }
        // 点过叉的地方：之后新收到的验证码还是要说一声，用户正等着它
        let closed = self.closed.get(site.key()).copied().filter(|at| now_ms() - at < CLOSED_FOR_MS);
        let mut received = recent::fresh(super::kinds(&codes));
        received.retain(|r| closed.is_none_or(|at| r.at_ms > at));
        let saved = if codes.hint_totp && closed.is_none() { totp::recent(&self.app, usize::MAX).unwrap_or_default() } else { Vec::new() };
        let offer = rules::decide(verdict, &site, &Stock { received: &received, totp: &saved });
        // 只记结果，不记是哪个网站
        tracing::debug!(?verdict, cells = row.as_ref().map_or(0, |r| r.count), offered = offer.is_some(), "看到一个像填验证码的输入框");
        offer.map(|offer| Found { pid: front.pid, field, row, site, offer })
    }

    fn show(&mut self, found: Found, hover: bool) {
        if self.spent.as_ref().is_some_and(|(key, seen)| *key == found.field.key && !has_news(seen, &found.offer)) {
            return;
        }
        self.spent = None;
        {
            let mut shown = SHOWN.lock();
            if let Some(s) = shown.as_mut() {
                let first = |row: &Option<Row>| row.as_ref().map(|r| r.first.clone());
                // 早就给了页面、它却一直没来要位置（网页进程崩了）：当没弹过，再来一次
                let lost = s.spot.is_none() && s.asked.elapsed() >= LOST;
                let same_field = s.field.key == found.field.key || (s.row.is_some() && first(&s.row) == first(&found.row));
                if !lost && same_field && s.site == found.site && s.offer == found.offer {
                    // 原样留着；焦点进来了就不再跟着鼠标收
                    s.field = found.field;
                    s.row = found.row;
                    s.hover &= hover;
                    return;
                }
            }
        }
        warm(&self.app);
        std::thread::sleep(STEADY);
        let steady = fields::now(&found.field.key).got().is_some_and(|n| near(n.rect, found.field.rect));
        if !steady {
            self.due = Some(Instant::now() + MOVING);
            return;
        }
        self.glanced = None;
        self.hover_left = None;
        self.verified = Instant::now();
        present(
            &self.app,
            Shown {
                token: 0,
                pid: found.pid,
                field: found.field,
                row: found.row,
                site: found.site,
                offer: found.offer,
                hover,
                picking: false,
                filling: false,
                asked: Instant::now(),
                spot: None,
            },
        );
    }

    // ───────────── 亮着的时候 ─────────────

    fn tend(&mut self) {
        let Some(shown) = SHOWN.lock().clone() else { return };
        let Some(spot) = shown.spot.clone() else { return };
        let cursor = platform::cursor_position();
        let over = cursor.is_some_and(|(x, y)| spot.panel.contains_point(x, y));
        let area = cursor.filter(|_| over).and_then(|at| area_at(&spot, at));
        if area != self.glanced {
            self.glanced = area;
            let _ = self.app.emit_to(super::WINDOW, events::CODE_HINT_HOVER, Area { token: shown.token, area });
        }
        if shown.filling {
            return;
        }
        if shown.hover {
            let gap = (12.0 * spot.scale) as i32;
            let around = |r: PhysicalRect| PhysicalRect::new(r.x - gap, r.y - gap, r.width + 2 * gap as u32, r.height + 2 * gap as u32);
            let here = cursor.is_some_and(|(x, y)| over || around(spot.panel).contains_point(x, y) || around(shown.anchor()).contains_point(x, y));
            if here {
                self.hover_left = None;
            } else if self.hover_left.get_or_insert_with(Instant::now).elapsed() >= HOVER_LEAVE {
                hide(&self.app);
                return;
            }
        }
        if spot.at.elapsed() >= LINGER && !over {
            self.spent = Some((shown.field.key.clone(), shown.offer.clone()));
            hide(&self.app);
            return;
        }
        if self.verified.elapsed() >= VERIFY {
            self.verified = Instant::now();
            self.verify(&shown);
        }
    }

    /// 输入框还是刚才那样吗
    fn verify(&mut self, shown: &Shown) {
        if self.busy() || fields::front_pid() != Some(shown.pid) {
            hide(&self.app);
            self.due = Some(Instant::now() + SETTLE);
            return;
        }
        match self.ask(shown.pid, fields::now(&shown.field.key)) {
            Some(now) if !near(now.rect, shown.field.rect) => {
                // 网页滚了、排版变了：先收，停稳了再在新位置出来
                hide(&self.app);
                self.due = Some(Instant::now() + MOVING);
            }
            Some(now) if now.chars.unwrap_or(0) > 0 => hide(&self.app),
            Some(now) if shown.hover || now.focused => {}
            // 焦点走了、输入框没了：重新认一遍，认不出就会收
            _ => self.due = Some(Instant::now()),
        }
    }

    fn closed(&mut self, token: u64) {
        let Some(shown) = SHOWN.lock().clone().filter(|s| s.token == token) else { return };
        hide(&self.app);
        let site = shown.site.key().to_string();
        let now = now_ms();
        self.closed.retain(|_, at| now - *at < CLOSED_FOR_MS);
        self.closed.insert(site.clone(), now);
        // 一天里在同一个地方关了两次：多半是不想在这儿看到它
        if refused(&site, now / 86_400_000) == 2 {
            let label = shown.site.label().to_string();
            *super::ASK_BLOCK.lock() = Some(site);
            wm::toast_action(&self.app, "info", format!("以后还在 {label} 提示验证码吗？"), wm::ToastAction::BlockCodeHintSite);
        }
    }

    // ───────────── 鼠标停在上面 ─────────────

    fn hover(&mut self) {
        let Some(at) = platform::cursor_position() else { return };
        if at != self.pointer.at {
            self.pointer = Pointer { at, since: Instant::now(), asked: false };
            return;
        }
        if self.pointer.asked || self.pointer.since.elapsed() < HOVER_REST {
            return;
        }
        self.pointer.asked = true;
        if self.busy() {
            return;
        }
        let Some(front) = fields::front().filter(|f| f.pid == self.page.0) else { return };
        if self.resting(front.pid) || fields::needs_tree(front.pid, &front.id) {
            return;
        }
        let Some(field) = self.ask(front.pid, fields::at(front.pid, at.0, at.1)) else { return };
        let title = self.page.1.clone();
        if let Some(found) = self.consider(&front, &title, field) {
            self.show(found, true);
        }
    }
}

/// `now` 里有 `seen` 没列过的、新收到的验证码
fn has_news(seen: &Offer, now: &Offer) -> bool {
    let received = |offer: &Offer| match offer {
        Offer::Choices { received, .. } => received.clone(),
        _ => Vec::new(),
    };
    let old = received(seen);
    received(now).iter().any(|id| !old.contains(id))
}

fn visible() -> bool {
    SHOWN.lock().as_ref().is_some_and(|s| s.spot.is_some())
}

fn near(a: PhysicalRect, b: PhysicalRect) -> bool {
    let close = |a: i32, b: i32| (a - b).abs() < MOVED;
    close(a.x, b.x) && close(a.y, b.y) && close(a.right(), b.right()) && close(a.bottom(), b.bottom())
}

/// 鼠标在第几块上（都不在是 `None`）
fn area_at(spot: &super::Spot, (x, y): (i32, i32)) -> Option<usize> {
    super::click_areas(spot).parts.iter().rposition(|r| r.contains_point(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 亮满时间收了以后：新来的验证码要弹，少了一条、只剩两步验证的不弹
    #[test]
    fn only_newly_received_codes_are_news() {
        let offer = |received: &[u64], totp: &[i64]| Offer::Choices { received: received.to_vec(), totp: totp.to_vec() };
        assert!(has_news(&offer(&[], &[1]), &offer(&[5], &[1])));
        assert!(has_news(&offer(&[5], &[]), &offer(&[6, 5], &[])));
        assert!(has_news(&Offer::Unmatched, &offer(&[5], &[])));
        assert!(!has_news(&offer(&[6, 5], &[1]), &offer(&[6], &[1])));
        assert!(!has_news(&offer(&[5], &[1]), &Offer::Unmatched));
        assert!(!has_news(&Offer::Unmatched, &offer(&[], &[1])));
    }

    #[test]
    fn closing_is_counted_by_site_and_day() {
        assert_eq!(refused("count.example", 1), 1);
        assert_eq!(refused("other.example", 1), 1);
        assert_eq!(refused("count.example", 1), 2);
        assert_eq!(refused("count.example", 2), 1, "第二天重新数");
    }

    #[test]
    fn a_pixel_or_two_is_not_a_move() {
        let r = PhysicalRect::new(100, 100, 200, 40);
        assert!(near(r, PhysicalRect::new(101, 98, 200, 41)));
        assert!(!near(r, PhysicalRect::new(100, 103, 200, 40)));
        assert!(!near(r, PhysicalRect::new(100, 100, 240, 40)));
    }
}
