//! 录制准备（截图框变成录制框，还没点开始）：不压暗、露出真实桌面，遮罩除了录制的控制条、录制栏、
//! 把手、选区边框这几块以外全部鼠标穿透 —— 底下的程序照常点、照常用，点「打开文件夹」弹出来的
//! 资源管理器也看得见、点得到。
//!
//! 能点的区域由页面报上来（和录制中同一套，见 `gif_set_regions`），这里每 16ms 看一眼鼠标在不在里面，
//! 切遮罩的穿透。鼠标穿过去了页面就收不到鼠标、按键，鼠标效果和按键显示的预览改由这里转给页面：
//! 光标位置、按着的键、滚轮（`record-prep-pointer`），按键（`record-key`，和录制中一样）。
//!
//! Esc 也由这里转（`record-prep-esc`）：焦点在别的程序上时（点了「打开文件夹」、点了底下的程序）页面收不到
//! 按键，以前这时录制框就退不掉了。只旁听不吞，那个程序照样收得到。页面半秒没有回应（卡住、出错了、
//! 重新加载过已经不认识这次准备）就不等它了，直接收掉会话；页面说了要退出、一秒后录制框还在的也一样。
//!
//! 开始录制的快捷键也由这里转（`record-prep-start`）：选区、标注、倒数、摄像头的状态都在页面手里，后端不能自己
//! 开始。热键回调里只记一个标记（`request_start`），下一圈才发；页面同样要回一声，一直不回就收掉录制框、
//! 告诉用户，不能按了没反应也没提示。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use super::overlay;
use super::regions::{Regions, SwitchLog};
use crate::error::{AppError, AppResult};
use crate::events;
use crate::platform::{self, MonitorId, MonitorInfo, PhysicalRect, RecordInput};
use crate::state::state;

/// 转给页面的 Esc 这么久没回应，就由这边直接收掉
const ESC_WAIT: Duration = Duration::from_millis(500);
/// 转给页面的「开始」这么久没回应、页面却还在回别的话：它不认识这次准备了（重新加载过）
const START_WAIT: Duration = Duration::from_millis(1500);
/// 别的话也不回：页面偶尔忙一两秒，等满这么久才当它卡死（和 `web_watch` 按热键查页面时一样）
const START_HUNG: Duration = Duration::from_secs(3);
/// 主线程刚缓过来的话页面的回应还排在后面，再给这么一会儿
const START_GRACE: Duration = Duration::from_millis(500);
/// 页面说要退出了，这么久录制框还在，就由这边直接收掉
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// 键盘监听报上来的 Esc（没带修饰键）
const ESC: &str = "Esc";

struct Prep {
    session_id: u64,
    monitor: MonitorInfo,
    interactive: bool,
    stop: Arc<AtomicBool>,
    /// 什么时候进的准备
    entered: Instant,
    /// 轮询线程最近一次跑过一圈的时刻（见 `stalled`）
    beat: Instant,
    /// 页面什么时候说要退出的（见 `closing`）
    closing: Option<Instant>,
    /// 按了开始录制的快捷键，还没转给页面（见 `request_start`）
    start_asked: bool,
    /// 全局键盘 / 滚轮监听
    input: Option<platform::RecordInputGuard>,
}

static PREP: Mutex<Option<Prep>> = Mutex::new(None);
/// 页面报上来能点的区域（本屏局部物理坐标）。单独放：页面进准备阶段时先画出控制条、报区域，
/// 和通知进准备阶段是两个并发的调用，区域可能先到
static REGIONS: Mutex<Option<Regions>> = Mutex::new(None);
/// 转给页面的 Esc 的编号，和页面回应到了哪一个
static ESC_SEQ: AtomicU64 = AtomicU64::new(0);
static ESC_ACK: AtomicU64 = AtomicU64::new(0);
/// 转给页面的「开始」的编号和回应，和 Esc 的分开记：混在一起的话，回了一个会当成两个都回了
static START_SEQ: AtomicU64 = AtomicU64::new(0);
static START_ACK: AtomicU64 = AtomicU64::new(0);
/// 「点了别的程序之后 Esc 收不掉录制框」的提醒说过了（见 `hint_keys`，一次运行只说一次）
static KEYS_HINTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PrepEvent {
    active: bool,
    monitor_id: u64,
}

/// 准备时转给页面的鼠标：位置（本屏局部物理坐标，不在这块屏上是 None）、按着的键、这一拍滚了多少
#[derive(Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Pointer {
    at: Option<(i32, i32)>,
    buttons: u8,
    scroll: f64,
}

/// `foreground`：按的时候遮罩就是前台窗口，页面自己多半也收到了这一下（由它去重，别退两层）
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EscEvent {
    seq: u64,
    foreground: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StartEvent {
    seq: u64,
}

/// 进入录制准备。`monitor`：录制框所在的屏
pub fn enter(app: &AppHandle, session_id: u64, monitor: MonitorId) -> AppResult<()> {
    let session = state(app)
        .capture
        .current()
        .filter(|s| s.id == session_id)
        .ok_or_else(|| AppError::msg("截图会话已结束"))?;
    let info = session
        .monitor(monitor)
        .ok_or_else(|| AppError::msg("显示器不存在"))?
        .info
        .clone();
    // 上一次的先停掉、监听先卸掉，再装这次的
    drop(detach());
    let (tx, rx) = channel::<RecordInput>();
    let input = platform::start_record_input(tx)
        .inspect_err(|err| {
            tracing::warn!("录制准备：键盘监听没装上，焦点在别的程序时按 Esc 收不掉录制框，按键预览也看不到：{err}");
        })
        .ok();
    let listening = input.is_some();
    let stop = Arc::new(AtomicBool::new(false));
    *PREP.lock() = Some(Prep {
        session_id,
        monitor: info.clone(),
        interactive: false,
        stop: stop.clone(),
        entered: Instant::now(),
        beat: Instant::now(),
        closing: None,
        start_asked: false,
        input,
    });
    // 装监听的这一会儿用户可能已经点了开始：那边先占上录制、再来退准备状态，可那时 `PREP` 还是空的，
    // 退了个空。所以填上之后再看一眼，已经在录就由这里退掉。不能报错：调用方（录完回到准备）会把会话收掉，
    // 而它现在是正在录的那一段
    if crate::gif_record::session_id() == Some(session_id) {
        leave(app, false);
        return Ok(());
    }
    // 装监听的这一会儿会话可能已经被收掉了（按了 Esc、截图热键）：那时还没有 `PREP` 可收，这里补上
    let ended = state(app)
        .capture
        .current()
        .is_none_or(|s| s.id != session_id);
    let started = if ended {
        Err(AppError::msg("截图会话已结束"))
    } else {
        show(app, monitor, &stop, rx, info)
    };
    if let Err(err) = started {
        // 没人轮询的话遮罩一直穿透、工具条点不到：退出准备状态，别留半截
        leave(app, false);
        return Err(err);
    }
    super::session_watch::start(app);
    super::record_changed(app);
    hint_keys(app, listening);
    tracing::info!(session = session_id, %monitor, "录制准备：遮罩改成穿透");
    Ok(())
}

/// 焦点在别的程序里时听不到 Esc，录制框看着像关不掉：告诉用户还有别的办法。两种情况只提醒一次：
/// 键盘监听没装上（`listening` = false），或者 macOS 没给「辅助功能」权限（监听照样装得上，系统不报错，只是收不到）
fn hint_keys(app: &AppHandle, listening: bool) {
    let message = if !listening {
        "没能监听键盘：点了别的程序之后按 Esc 收不掉录制框，请按截图热键或用托盘菜单收起"
    } else if platform::permissions().accessibility == Some(false) {
        "没有「辅助功能」权限：点了别的程序之后按 Esc 收不掉录制框，请按截图热键或用托盘菜单收起"
    } else {
        return;
    };
    if !KEYS_HINTED.swap(true, Ordering::SeqCst) {
        crate::wm::toast(app, "info", message);
    }
}

/// 遮罩换成穿透，开始看鼠标在不在能点的地方
fn show(
    app: &AppHandle,
    monitor: MonitorId,
    stop: &Arc<AtomicBool>,
    rx: Receiver<RecordInput>,
    info: MonitorInfo,
) -> AppResult<()> {
    let ui = app.clone();
    let stopped = stop.clone();
    app.run_on_main_thread(move || {
        // 排到这里之前已经退出准备了（会话收掉、开始录了）：遮罩归后来的用，别再动它
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        // 冻结的画面撤掉露出真实桌面；遮罩全部穿透，鼠标移到能点的地方再打开（`poll`）
        platform::backdrop::hide_all();
        overlay::for_each(&ui, |w| {
            let _ = w.set_ignore_cursor_events(true);
        });
        let _ = ui.emit(
            events::RECORD_PREP,
            PrepEvent {
                active: true,
                monitor_id: monitor.0,
            },
        );
    })?;

    let (poll_app, stop) = (app.clone(), stop.clone());
    std::thread::Builder::new()
        .name("record-prep".into())
        .spawn(move || poll(&poll_app, &stop, &rx, &info))?;
    Ok(())
}

/// 正在录制准备
pub fn is_active() -> bool {
    PREP.lock().is_some()
}

/// 录制准备所属的会话
pub fn session_id() -> Option<u64> {
    PREP.lock().as_ref().map(|p| p.session_id)
}

/// 录制框在哪块屏上
#[cfg(target_os = "macos")]
pub fn monitor_id() -> Option<MonitorId> {
    PREP.lock().as_ref().map(|p| p.monitor.id)
}

/// 不经页面，直接收掉录制框（截图热键、托盘、页面不回应、看门狗都走这里）
pub fn close(app: &AppHandle, restore_focus: bool) {
    let Some((id, entered)) = PREP.lock().as_ref().map(|p| (p.session_id, p.entered)) else {
        return;
    };
    super::end_session(app, id, restore_focus);
    if session_id() == Some(id) {
        // 会话已经不在了、准备状态却还在，上面什么都没收：单独退掉，遮罩也收一下
        tracing::error!(session = id, "录制准备的会话对不上，单独退掉");
        leave(app, false);
        super::sweep_after_record(app, entered);
    }
}

/// 轮询线程超过 `max` 没跑一圈：遮罩的穿透没人切了，工具条点不到、Esc 也没人转。返回所属的会话
pub fn stalled(max: Duration) -> Option<u64> {
    PREP.lock()
        .as_ref()
        .filter(|p| p.beat.elapsed() >= max)
        .map(|p| p.session_id)
}

/// 页面报上来能点的区域（本屏局部物理坐标）
pub fn set_regions(session: u64, seq: u64, regions: Vec<PhysicalRect>) {
    REGIONS
        .lock()
        .get_or_insert_with(Regions::default)
        .update(session, seq, regions);
}

/// 页面收到了转过去的 Esc
pub fn esc_ack(seq: u64) {
    ESC_ACK.fetch_max(seq, Ordering::SeqCst);
}

/// 进录制准备多久了（正要退出的不算）。开始录制的快捷键靠它挡住连按：刚停下、录制框刚回来的那一下不能又开始一段
pub fn age() -> Option<Duration> {
    PREP.lock()
        .as_ref()
        .filter(|p| p.closing.is_none())
        .map(|p| p.entered.elapsed())
}

/// 按了开始录制的快捷键。只记一下，由 `poll` 转给页面：这里在热键回调里，不能等任何东西
pub fn request_start() {
    if let Some(p) = PREP.lock().as_mut() {
        p.start_asked = true;
    }
}

/// 页面收到了转过去的「开始」
pub fn start_ack(seq: u64) {
    START_ACK.fetch_max(seq, Ordering::SeqCst);
}

/// 页面要退出了（按了 Esc、点了关闭）。正常情况下会话马上就会被收掉，过了 `CLOSE_WAIT` 还在就由 `poll` 来收
pub fn closing() {
    if let Some(p) = PREP.lock().as_mut() {
        p.closing.get_or_insert_with(Instant::now);
    }
}

/// 当场退出准备状态（轮询停掉、区域清掉），返回还占着的键盘监听：调用方先换界面，再丢掉它
pub fn detach() -> Option<platform::RecordInputGuard> {
    let prep = PREP.lock().take()?;
    prep.stop.store(true, Ordering::SeqCst);
    if let Some(r) = REGIONS.lock().as_mut() {
        r.clear();
    }
    prep.input
}

/// 离开录制准备。`restore`：回到截图编辑（冻结的画面、压暗、遮罩收鼠标都还原）；
/// 开始录制、截图结束时不用还原
pub fn leave(app: &AppHandle, restore: bool) {
    let Some(monitor) = PREP.lock().as_ref().map(|p| p.monitor.id) else {
        return;
    };
    drop(detach());
    super::record_changed(app);
    if !restore {
        return;
    }
    let Some(session) = state(app).capture.current() else {
        return;
    };
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        for m in &session.monitors {
            let Some(w) = tauri::Manager::get_webview_window(&ui, &overlay::label_for(m.info.id))
            else {
                continue;
            };
            let _ = w.set_ignore_cursor_events(false);
            match platform::native_handle(&w) {
                Ok(handle) => {
                    if let Err(err) = platform::backdrop::show_below(m.info.id, handle) {
                        tracing::warn!(monitor = %m.info.id, "录制准备退回截图：底图没显示出来：{err}");
                    }
                }
                Err(err) => tracing::warn!("录制准备退回截图：拿不到遮罩窗口：{err}"),
            }
        }
        let _ = ui.emit(
            events::RECORD_PREP,
            PrepEvent {
                active: false,
                monitor_id: monitor.0,
            },
        );
        overlay::refocus(&ui, monitor);
    });
}

fn poll(app: &AppHandle, stop: &AtomicBool, rx: &Receiver<RecordInput>, info: &MonitorInfo) {
    let label = overlay::label_for(info.id);
    let b = info.bounds;
    let mut last: Option<Pointer> = None;
    let mut log = SwitchLog::default();
    // 转给页面、还没回应的 Esc（按了好几下只等最早那个）
    let mut esc: Option<(u64, Instant)> = None;
    // 转给页面、还没回应的「开始」
    let mut start: Option<(u64, Instant)> = None;
    while !stop.load(Ordering::SeqCst) {
        let cursor = platform::cursor_position();
        let local = cursor.map(|(x, y)| (x - b.x, y - b.y));
        let inside_monitor = local
            .is_some_and(|(x, y)| x >= 0 && y >= 0 && x < b.width as i32 && y < b.height as i32);
        // 能不能点
        let (overdue, start_asked) = {
            let mut guard = PREP.lock();
            // 停下的标记和 `PREP` 是一起换的：已经换成别人的了就别动它
            let Some(p) = guard.as_mut().filter(|_| !stop.load(Ordering::SeqCst)) else {
                break;
            };
            p.beat = Instant::now();
            let (inside, count) = {
                let regions = REGIONS.lock();
                let hit = local.is_some_and(|(x, y)| {
                    inside_monitor && regions.as_ref().is_some_and(|r| r.hit(x, y))
                });
                (hit, regions.as_ref().map_or(0, Regions::count))
            };
            if inside != p.interactive {
                p.interactive = inside;
                if let Some(w) = tauri::Manager::get_webview_window(app, &label) {
                    if let Err(err) = w.set_ignore_cursor_events(!inside) {
                        tracing::warn!(inside, "录制准备：切换遮罩穿透失败：{err}");
                    }
                }
                log.note("prep", inside, count);
            }
            (
                p.closing.is_some_and(|at| at.elapsed() >= CLOSE_WAIT),
                std::mem::take(&mut p.start_asked),
            )
        };
        if overdue {
            tracing::warn!("录制准备：页面说要退出，录制框却还在，直接收掉");
            close(app, true);
            break;
        }
        // 预览用的鼠标、按键
        let mut scroll = 0.0;
        for input in rx.try_iter() {
            match input {
                RecordInput::Key(key) => {
                    if key == ESC {
                        let at = Instant::now();
                        let seq = forward_esc(app, &label);
                        esc.get_or_insert((seq, at));
                    }
                    // 录制时也不画它（见 `hotkeys::is_record_key`），预览和录出来的要一样
                    if !crate::hotkeys::is_record_key(app, &key) {
                        let _ = app.emit_to(label.as_str(), events::RECORD_KEY, key);
                    }
                }
                RecordInput::Scroll(dy) => scroll += dy,
            }
        }
        if let Some((seq, at)) = esc {
            if ESC_ACK.load(Ordering::SeqCst) >= seq {
                esc = None;
            } else if at.elapsed() >= ESC_WAIT {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                tracing::warn!("录制准备：页面没有回应 Esc，直接收掉录制框");
                close(app, true);
                // 页面要是真卡死了，留着的话下一次截图会空等 3 秒再失败；平时的检查只看显示着的窗口，管不到它
                if let Some(w) = tauri::Manager::get_webview_window(app, &label) {
                    crate::web_watch::restart_if_hung(app, &w, at);
                }
                break;
            }
        }
        if start.is_some_and(|(seq, _)| START_ACK.load(Ordering::SeqCst) >= seq) {
            start = None;
        }
        // 上一下还没回应就不再转：页面忙一两秒时用户会再按一下，两下一起送到就是"开始倒数、马上取消"，等于没按
        if start_asked && start.is_none() {
            // 先记时刻再问：页面回得快的话，回话的时刻会早于问完之后才记的，被当成没回过话
            let at = Instant::now();
            start = Some((forward_start(app, &label), at));
        }
        if let Some((seq, at)) = start {
            if start_unanswered(at.elapsed(), crate::web_watch::answered_since(&label, at)) {
                if !crate::web_watch::main_responds(app) {
                    // 主线程堵着，话送不到页面，不能怪页面。它缓过来之后这一下还会送到，照样开始；接着等，
                    // 到时候页面还是不回再收
                    tracing::warn!("录制准备：页面没有回应「开始」，但主线程也没有响应，先不动录制框");
                } else if start_acked_soon(seq, stop) {
                    start = None;
                } else {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    tracing::error!("录制准备：页面没有回应「开始」，收掉录制框");
                    close(app, true);
                    crate::wm::toast(app, "error", "录制界面没有响应，已经收起录制框，请重新来一次");
                    if let Some(w) = tauri::Manager::get_webview_window(app, &label) {
                        crate::web_watch::restart_if_hung(app, &w, at);
                    }
                    break;
                }
            }
        }
        let pointer = Pointer {
            at: local.filter(|_| inside_monitor),
            buttons: platform::mouse_buttons(),
            scroll,
        };
        if last.as_ref() != Some(&pointer) {
            let _ = app.emit_to(label.as_str(), events::RECORD_PREP_POINTER, pointer.clone());
            last = Some(Pointer {
                scroll: 0.0,
                ..pointer
            });
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

/// 把一下 Esc 转给页面，返回它的编号
fn forward_esc(app: &AppHandle, label: &str) -> u64 {
    let foreground = overlay::is_foreground(app);
    if !foreground {
        // 用户正在别的程序里：录制框退出时别把焦点抢回截图前的窗口
        state(app).capture.focus_moved_elsewhere();
    }
    let seq = ESC_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    // 按住不放的自动重复在键盘监听那边就滤掉了，一次按键只有一条
    tracing::info!(seq, foreground, "录制准备：听到 Esc，转给页面");
    let _ = app.emit_to(label, events::RECORD_PREP_ESC, EscEvent { seq, foreground });
    // 顺便问一声页面在不在：没有回应 Esc 时，分得清是卡死了还是只是不在录制准备（重新加载过）
    if let Some(w) = tauri::Manager::get_webview_window(app, label) {
        crate::web_watch::ask(&w);
    }
    seq
}

/// 把「开始」转给页面，返回它的编号
fn forward_start(app: &AppHandle, label: &str) -> u64 {
    // 先看焦点在哪再转：页面一开始录，焦点就从遮罩上交出去了
    let foreground = overlay::is_foreground(app);
    if !foreground {
        // 用户正在别的程序里：之后录制框收掉时别把焦点抢回截图前的窗口
        state(app).capture.focus_moved_elsewhere();
    }
    let seq = START_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    tracing::info!(seq, foreground, "录制准备：按了开始录制的快捷键，转给页面");
    let _ = app.emit_to(label, events::RECORD_PREP_START, StartEvent { seq });
    // 顺便问一声页面在不在：没有回应时，分得清是卡死了还是不认识这次准备（重新加载过）
    if let Some(w) = tauri::Manager::get_webview_window(app, label) {
        crate::web_watch::ask(&w);
    }
    seq
}

/// 转过去的「开始」等了 `waited` 还没回应，是不是该当成没人处理了。`page_alive`：这期间页面回过别的话
fn start_unanswered(waited: Duration, page_alive: bool) -> bool {
    waited >= if page_alive { START_WAIT } else { START_HUNG }
}

/// 再等一小会儿，看页面回不回。录制准备已经结束了也算不用等
fn start_acked_soon(seq: u64, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + START_GRACE;
    while Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
        if START_ACK.load(Ordering::SeqCst) >= seq {
            return true;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_page_gets_longer_to_answer_start() {
        let ms = Duration::from_millis;
        // 页面回了"在"，就是不理「开始」：不认识这次准备，不用再等
        assert!(!start_unanswered(ms(1400), true));
        assert!(start_unanswered(ms(1500), true));
        // 什么都不回：可能只是忙一两秒
        assert!(!start_unanswered(ms(1500), false));
        assert!(!start_unanswered(ms(2900), false));
        assert!(start_unanswered(ms(3000), false));
    }

    #[test]
    fn start_answers_are_counted_apart_from_escape() {
        let seq = START_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        esc_ack(u64::MAX);
        let stop = AtomicBool::new(false);
        assert!(!start_acked_soon(seq, &stop));
        start_ack(seq);
        assert!(start_acked_soon(seq, &stop));
        // 录制准备已经结束：不等
        stop.store(true, Ordering::SeqCst);
        let t = Instant::now();
        assert!(!start_acked_soon(seq + 1, &stop));
        assert!(t.elapsed() < START_GRACE);
    }
}
