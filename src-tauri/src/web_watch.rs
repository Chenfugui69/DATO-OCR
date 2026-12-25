//! 网页卡死自动恢复。
//!
//! 每个窗口的界面是一个独立的网页进程。网页自己陷进死循环时（#2：原位翻译排版死循环，CPU 跑满、
//! 内存涨到 4GB），主进程一切正常、日志也静悄悄，但网页画的按钮全都点不动，用户只能强退。
//! 主线程看门狗（`watchdog.rs`）管不到这种情况。
//!
//! 这里每隔几秒给**显示着、已经报到过**的窗口发一下"在吗"（往页面里执行一句脚本，页面回一个
//! `web_pong`）。页面卡在死循环里时这句脚本根本排不上，自然回不来；连着 `HUNG_AFTER` 没回，就当它
//! 卡死：记一笔日志，结束这个网页进程再重新加载（光重新加载不行：要先等旧页面卸载，卡住的页面轮不到）。macOS 上网页进程没了会走
//! `lib.rs` 的 `on_web_content_terminated` 重新加载，页面加载完再报到，之后接着照看。
//! 截图遮罩卡死时，正在进行的截图 / 长截图先收掉、录制停下并保存：页面重新加载后不认识旧会话，留着只会
//! 挡在屏幕上（`capture::page_lost`）。
//!
//! 网页进程自己崩了也走 `on_web_content_terminated`。一加载就崩的页面不能马上重来个没完（费电、发热），
//! 越崩等得越久，见 [`Crash`]。
//!
//! 平时这一轮要十几秒。截图遮罩盖着整块屏，用户等不了那么久，按了截图热键却没人理时马上单独查一遍
//! （`check_overlays`）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{capture, lifecycle, platform};

/// 多久问一次
const PING_EVERY: Duration = Duration::from_secs(3);
/// 多久没回就算卡死。正常几毫秒就回；页面偶尔忙一两秒（解码 5K 大图、排一张大表）不能误伤
const HUNG_AFTER: Duration = Duration::from_secs(12);
/// 按了截图热键：遮罩页面这么久没回话就可能是卡死了……
const HOTKEY_WAIT: Duration = Duration::from_secs(1);
/// ……还要总共有这么久没动静（连同热键之前就问了、一直没回的那段）。页面偶尔忙一两秒，刚好这时按了热键，
/// 光看一秒会把好好的截图收掉
const HOTKEY_SILENT: Duration = Duration::from_secs(3);
/// 判页面卡死之前先问主线程一声，这么久没轮到就是主线程自己堵着，不能算到页面头上
const MAIN_WAIT: Duration = Duration::from_secs(1);

/// 网页进程连着崩：重新加载之前最多等这么久
#[cfg(any(target_os = "macos", test))]
const RELOAD_WAIT_MAX: Duration = Duration::from_secs(30);
/// 重新加载之后稳稳跑满这么久，之前崩过几次就不算了
#[cfg(any(target_os = "macos", test))]
const STEADY_AFTER: Duration = Duration::from_secs(60);

static SEQ: AtomicU64 = AtomicU64::new(0);
/// 每个窗口：发出去还没回的那一下是什么时候发的
static PENDING: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// 每个窗口：页面最近一次回话的时刻
static ANSWERED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// `check_overlays` 正在查
static CHECKING: AtomicBool = AtomicBool::new(false);

pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::Builder::new()
        .name("web-watch".into())
        .spawn(move || run(&app))
        .ok();
}

/// 页面回话了（`web_pong`）
pub fn pong(label: &str) {
    ANSWERED
        .lock()
        .get_or_insert_with(HashMap::new)
        .insert(label.to_string(), Instant::now());
    settle(label);
}

/// 不再等这个窗口回话
fn settle(label: &str) {
    if let Some(map) = PENDING.lock().as_mut() {
        map.remove(label);
    }
}

/// 问一声"在吗"。回话走 `pong`
pub fn ask(window: &WebviewWindow) {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    if window
        .eval(format!("window.__datoPing&&window.__datoPing({seq})"))
        .is_err()
    {
        settle(window.label());
    }
}

/// `at` 之后回过话没有
pub(crate) fn answered_since(label: &str, at: Instant) -> bool {
    ANSWERED
        .lock()
        .as_ref()
        .and_then(|map| map.get(label))
        .is_some_and(|t| *t >= at)
}

fn run(app: &AppHandle) {
    let mut last_tick = Instant::now();
    loop {
        std::thread::sleep(PING_EVERY);
        // 隔了远不止一个间隔才醒（系统睡眠、整机卡顿）：之前发出去的都不算数，重新开始问
        if last_tick.elapsed() > PING_EVERY * 3 {
            PENDING.lock().take();
        }
        last_tick = Instant::now();
        tick(app);
    }
}

fn tick(app: &AppHandle) {
    // 先在锁外问好哪些窗口要照看：问"显示着没有"要到主线程上走一趟，主线程上的 `web_pong`
    // 又要拿这把锁，拿着锁去问会互相等死
    let asked = Instant::now();
    let windows: Vec<(String, WebviewWindow)> = app
        .webview_windows()
        .into_iter()
        .filter(|(_, w)| watched(w))
        .collect();
    // 问一圈就等了很久：主线程刚卡过一阵（"在吗"那句脚本也要经主线程才送得进页面），这期间页面回不了话，
    // 不能把它算到页面头上。和 `run` 里睡过头一样，之前发出去的都不算数，下一轮重新开始问
    if asked.elapsed() > PING_EVERY {
        PENDING.lock().take();
        return;
    }
    // 早先的回话用不着了（贴图这类窗口的标签每次都不一样，不清会一直攒着）
    if let Some(map) = ANSWERED.lock().as_mut() {
        map.retain(|_, at| at.elapsed() < HUNG_AFTER);
    }
    let mut hung = Vec::new();
    let mut ping = Vec::new();
    {
        let mut guard = PENDING.lock();
        let map = guard.get_or_insert_with(HashMap::new);
        // 不显示、没报到（还在加载、刚重新加载）的窗口不问：藏着的网页会被系统挂起，回不了是正常的
        map.retain(|label, _| windows.iter().any(|(l, _)| l == label));
        for (label, window) in &windows {
            match map.get(label) {
                Some(sent) if sent.elapsed() >= HUNG_AFTER => {
                    hung.push((window.clone(), sent.elapsed()));
                    map.remove(label);
                }
                Some(_) => {}
                None => {
                    map.insert(label.clone(), Instant::now());
                    ping.push(window.clone());
                }
            }
        }
    }
    for window in ping {
        ask(&window);
    }
    for (window, waited) in hung {
        recover(app, &window, waited);
    }
}

fn watched(window: &WebviewWindow) -> bool {
    lifecycle::is_ready(window.label()) && window.is_visible().unwrap_or(false)
}

fn recover(app: &AppHandle, window: &WebviewWindow, waited: Duration) {
    let label = window.label().to_string();
    tracing::error!(
        %label,
        waited_ms = waited.as_millis() as u64,
        "窗口的网页没有响应（可能陷进了死循环），结束它重新加载"
    );
    if label.starts_with(capture::overlay::LABEL_PREFIX) {
        capture::page_lost(app);
    }
    restart(window);
}

/// 主线程还转不转：投一个空任务，`MAIN_WAIT` 之内轮得到才算。问话和回话都要经过主线程，它堵着的时候
/// 页面没有回话不能怪页面。**别在 UI 线程调**
pub(crate) fn main_responds(app: &AppHandle) -> bool {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.try_send(());
    })
    .is_ok()
        && rx.recv_timeout(MAIN_WAIT).is_ok()
}

/// 按了热键 `waited` 之久还没回话、总共 `silent` 之久没动静：算不算卡死了
fn looks_hung(waited: Duration, silent: Duration) -> bool {
    waited >= HOTKEY_WAIT && silent >= HOTKEY_SILENT
}

/// 截图开着时又按了截图热键、转给了页面：马上看看盖着屏幕的遮罩页面还在不在。真卡死了就收掉这次截图、
/// 重启页面，不用等平时那一轮。页面只是在忙（识字、翻译、导出都是边等边干，回话不受影响）、正在处理
/// "完成"的都不动。热键在 UI 线程上，这里另起线程，马上返回
pub fn check_overlays(app: &AppHandle) {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("web-check".into())
        .spawn(move || {
            find_hung_overlay(&app);
            CHECKING.store(false, Ordering::SeqCst);
        });
    if let Err(err) = spawned {
        CHECKING.store(false, Ordering::SeqCst);
        tracing::warn!("检查截图页面的线程没起来：{err}");
    }
}

fn find_hung_overlay(app: &AppHandle) {
    let st = crate::state::state(app);
    let Some(session) = st.capture.current().map(|s| s.id) else {
        return;
    };
    // 问"显示着没有"要到主线程上走一趟，和 `tick` 一样在锁外问
    let windows: Vec<WebviewWindow> = app
        .webview_windows()
        .into_iter()
        .filter(|(label, w)| label.starts_with(capture::overlay::LABEL_PREFIX) && watched(w))
        .map(|(_, w)| w)
        .collect();
    let asked = Instant::now();
    // 平时那一轮已经问了、一直没回的，从那时候算起
    let mut waiting: Vec<(WebviewWindow, Instant)> = {
        let mut guard = PENDING.lock();
        let map = guard.get_or_insert_with(HashMap::new);
        windows
            .into_iter()
            .map(|w| {
                let since = *map.entry(w.label().to_string()).or_insert(asked);
                (w, since)
            })
            .collect()
    };
    for (window, _) in &waiting {
        ask(window);
    }
    let hung = loop {
        std::thread::sleep(Duration::from_millis(50));
        waiting.retain(|(w, _)| !answered_since(w.label(), asked));
        if waiting.is_empty() || st.capture.current().is_none_or(|s| s.id != session) {
            return;
        }
        if let Some(i) = waiting
            .iter()
            .position(|(_, since)| looks_hung(asked.elapsed(), since.elapsed()))
        {
            break waiting.swap_remove(i);
        }
    };
    let (window, since) = hung;
    if st.capture.is_finishing() || !main_responds(app) || answered_since(window.label(), asked) {
        tracing::info!(label = window.label(), "截图页面没有回话，但正在出图或者主线程在忙，先不动它");
        return;
    }
    let recording = crate::gif_record::is_active();
    recover(app, &window, since.elapsed());
    // 录制的提示 `page_lost` 里说过了
    if !recording {
        crate::wm::toast(app, "error", "截图界面没有响应，已经收起并重新加载，请再截一次");
    }
}

/// 会话已经强制收掉了（页面没按时回应）：页面要是真卡死了就重启它，免得下一次截图又等它。`asked`：
/// 什么时候问的（`ask`）。回过话的、主线程自己堵着的不动。**别在 UI 线程调**
pub fn restart_if_hung(app: &AppHandle, window: &WebviewWindow, asked: Instant) {
    // 主线程刚缓过来的话，回话还排在后面，等它走一趟再给一小会儿
    if !main_responds(app) {
        tracing::warn!(label = window.label(), "主线程没有响应，不能判定页面卡死");
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    while !answered_since(window.label(), asked) {
        if Instant::now() >= deadline {
            tracing::error!(label = window.label(), "遮罩页面卡死了，结束它重新加载");
            restart(window);
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 一个窗口的网页进程连着崩的情况
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy)]
struct Crash {
    /// 连着第几次
    times: u32,
    /// 还在等着重新加载
    waiting: bool,
    /// 等着时是崩的时刻，加载之后是重新加载的时刻
    at: Instant,
}

#[cfg(any(target_os = "macos", test))]
impl Crash {
    /// 又崩了一次。`before`：这个窗口上一次的情况
    fn next(before: Option<Crash>, now: Instant) -> Crash {
        let times = before
            .filter(|c| c.waiting || now.saturating_duration_since(c.at) < STEADY_AFTER)
            .map_or(0, |c| c.times);
        Crash {
            times: times.saturating_add(1),
            waiting: true,
            at: now,
        }
    }

    /// 等多久再重新加载。头两次马上来：多半是系统缺内存收走了一个，用户看不出来；之后每次加倍
    fn wait(&self) -> Duration {
        let doubled = 50u64 << self.times.saturating_sub(2).min(16);
        Duration::from_millis(doubled).min(RELOAD_WAIT_MAX)
    }
}

/// 每个窗口的网页进程崩过几次。早就稳下来的不留（贴图窗口的标签每次都不一样）
#[cfg(target_os = "macos")]
static CRASHES: Mutex<Option<HashMap<String, Crash>>> = Mutex::new(None);

/// 窗口的网页进程没了：记一次，返回连着第几次、等多久再重新加载。等完了问 [`reload_due`]
#[cfg(target_os = "macos")]
pub fn crashed(label: &str) -> (u32, Duration) {
    let now = Instant::now();
    let mut guard = CRASHES.lock();
    let map = guard.get_or_insert_with(HashMap::new);
    map.retain(|_, c| c.waiting || now.saturating_duration_since(c.at) < STEADY_AFTER);
    let crash = Crash::next(map.get(label).copied(), now);
    map.insert(label.to_string(), crash);
    (crash.times, crash.wait())
}

/// 这个窗口是不是正等着重新加载。是的话就归调用方去加载了，别处再问就不是了
#[cfg(target_os = "macos")]
pub fn reload_due(label: &str) -> bool {
    let mut guard = CRASHES.lock();
    let Some(crash) = guard.as_mut().and_then(|map| map.get_mut(label)).filter(|c| c.waiting) else {
        return false;
    };
    crash.waiting = false;
    crash.at = Instant::now();
    true
}

/// 结束窗口的网页进程再重新加载，结束不了就直接重新加载。页面加载完会再报到。
/// 卡死的网页、一直没加载起来的网页（预建的遮罩页面没报到）都走这里。**别在 UI 线程调**：
/// 结束网页进程要到 UI 线程上走一趟、等它回话。
pub fn restart(window: &WebviewWindow) {
    let label = window.label().to_string();
    // 页面重新加载完会再报到；这之前不再问它
    lifecycle::forget(&label);
    if let Some(map) = PENDING.lock().as_mut() {
        map.remove(&label);
    }
    // 网页进程早就崩了，正隔一阵再重新加载：现在有人等着用（按了截图热键），别等了
    #[cfg(target_os = "macos")]
    if reload_due(&label) {
        if let Err(err) = window.reload() {
            tracing::error!(%label, "重新加载页面失败：{err}");
        }
        return;
    }
    if platform::kill_web_content(window) {
        // macOS：网页进程没了会走 `on_web_content_terminated` 重新加载
        #[cfg(target_os = "macos")]
        return;
        // Windows：页面停在崩溃状态，等 WebView2 认到进程没了再重新加载
        #[cfg(not(target_os = "macos"))]
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    if let Err(err) = window.reload() {
        tracing::error!(%label, "重新加载页面失败：{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_page_is_not_taken_for_hung() {
        let s = Duration::from_secs_f64;
        // 按热键之前就卡了好一阵：一秒就够
        assert!(looks_hung(s(1.0), s(5.0)));
        // 刚按热键才开始没动静：可能只是忙一两秒，等满三秒
        assert!(!looks_hung(s(1.0), s(1.0)));
        assert!(!looks_hung(s(2.5), s(2.5)));
        assert!(looks_hung(s(3.0), s(3.0)));
        // 才按下去，怎么都要给它一秒
        assert!(!looks_hung(s(0.5), s(9.0)));
    }

    #[test]
    fn a_page_that_keeps_crashing_waits_longer_and_longer() {
        let mut now = Instant::now();
        let mut last: Option<Crash> = None;
        let mut waits = Vec::new();
        // 每次重新加载之后一秒就又崩
        for _ in 0..14 {
            let mut crash = Crash::next(last, now);
            waits.push(crash.wait().as_millis() as u64);
            now += crash.wait();
            crash.waiting = false;
            crash.at = now;
            now += Duration::from_secs(1);
            last = Some(crash);
        }
        assert_eq!(
            waits,
            [50, 50, 100, 200, 400, 800, 1600, 3200, 6400, 12800, 25600, 30000, 30000, 30000]
        );
        // 差一点不满一分钟的接着往上加，跑满一分钟的从头算
        let reloaded = last.unwrap().at;
        let almost = Crash::next(last, reloaded + Duration::from_millis(59_900));
        assert_eq!(almost.times, 15);
        let steady = Crash::next(last, reloaded + STEADY_AFTER);
        assert_eq!((steady.times, steady.wait()), (1, Duration::from_millis(50)));
        // 次数再多也不会算出界
        let many = Crash { times: u32::MAX, waiting: true, at: now };
        assert_eq!(Crash::next(Some(many), now).wait(), RELOAD_WAIT_MAX);
    }

    /// 偶尔崩一次（隔了好几分钟）的，每次都马上恢复
    #[test]
    fn an_occasional_crash_recovers_at_once() {
        let mut now = Instant::now();
        let mut last = None;
        for _ in 0..5 {
            let mut crash = Crash::next(last, now);
            assert_eq!(crash.wait(), Duration::from_millis(50));
            crash.waiting = false;
            last = Some(crash);
            now += Duration::from_secs(300);
        }
    }

    /// 等着的那次只重新加载一回：有人等不及先加载了，到点的那条线程就不再来一遍
    #[cfg(target_os = "macos")]
    #[test]
    fn a_waiting_page_is_reloaded_once() {
        let label = "test-reload-once";
        assert!(!reload_due(label));
        assert_eq!(crashed(label).0, 1);
        assert!(reload_due(label));
        assert!(!reload_due(label));
        assert_eq!(crashed(label).0, 2);
        assert_eq!(crashed("test-reload-other").0, 1);
    }

    #[test]
    fn answers_only_count_after_the_question() {
        let label = "test-answered-since";
        let before = Instant::now();
        assert!(!answered_since(label, before));
        pong(label);
        assert!(answered_since(label, before));
        // 之前的回话不算这一次的
        std::thread::sleep(Duration::from_millis(5));
        assert!(!answered_since(label, Instant::now()));
    }
}
