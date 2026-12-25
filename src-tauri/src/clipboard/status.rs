//! 剪贴板的两个临时状态：暂停记录、顺序粘贴的队列。
//!
//! 都只放在内存里：暂停是"接下来这一阵别记"，重启了就该照常记（不然忘了恢复会一直不记）；
//! 队列是这一次多选排的，重启后用不上。变了就发 `clipboard-status` 给面板、主窗口，并换托盘菜单。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::events;
use crate::storage::now_ms;

/// 暂停到什么时候（毫秒时间戳）：0 = 没暂停，`u64::MAX` = 一直暂停到用户恢复
static PAUSED_UNTIL: AtomicU64 = AtomicU64::new(0);
/// 每次暂停换一个编号：定时恢复的线程醒来时只认自己那一次（中途手动恢复过、又重新暂停过的不归它管）
static PAUSE_SEQ: AtomicU64 = AtomicU64::new(0);

/// 顺序粘贴：还没粘的几条（剪贴板记录 ID，按要粘的顺序）
static QUEUE: Mutex<VecDeque<i64>> = Mutex::new(VecDeque::new());
/// 同一时间只粘一条：连着快按几下热键时，前一条的"写剪贴板 → 模拟粘贴"做完才轮到下一条，
/// 不然两条交错，目标程序可能读到的都是后一条。一个一个贴（`one_by_one`）的时候也拿着它
pub(super) static PASTING: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub paused: bool,
    /// 暂停到什么时候（毫秒）；一直暂停（到用户恢复）是 None
    pub paused_until: Option<i64>,
    /// 顺序粘贴的队列里还剩几条
    pub queue: usize,
}

pub fn status() -> Status {
    let until = PAUSED_UNTIL.load(Ordering::SeqCst);
    let paused = is_paused();
    Status {
        paused,
        paused_until: (paused && until != u64::MAX).then_some(until as i64),
        queue: QUEUE.lock().len(),
    }
}

/// 这会儿是不是暂停着（定时暂停过了时间就不算，即使恢复的线程还没醒）
pub fn is_paused() -> bool {
    match PAUSED_UNTIL.load(Ordering::SeqCst) {
        0 => false,
        u64::MAX => true,
        until => (now_ms().max(0) as u64) < until,
    }
}

fn changed(app: &AppHandle) {
    let _ = app.emit(events::CLIPBOARD_STATUS, status());
    // 托盘菜单上的"暂停 / 恢复"、"顺序粘贴还剩几条"跟着换（菜单只能在主线程上换）
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || crate::tray::rebuild(&ui));
}

/// 暂停记录：`minutes` 为 None = 一直暂停到用户恢复
pub fn pause(app: &AppHandle, minutes: Option<u32>) {
    let seq = PAUSE_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    match minutes.filter(|m| *m > 0) {
        None => PAUSED_UNTIL.store(u64::MAX, Ordering::SeqCst),
        Some(m) => {
            let until = now_ms().max(0) as u64 + u64::from(m) * 60_000;
            PAUSED_UNTIL.store(until, Ordering::SeqCst);
            // 到点自动恢复：只睡这一觉，不轮询。醒来时编号变了（手动恢复过 / 又暂停了一次）就不管
            let app = app.clone();
            let _ = std::thread::Builder::new()
                .name("clipboard-resume".into())
                .spawn(move || {
                    std::thread::sleep(Duration::from_secs(u64::from(m) * 60));
                    if PAUSE_SEQ.load(Ordering::SeqCst) == seq {
                        tracing::info!("剪贴板暂停到时间了，恢复记录");
                        PAUSED_UNTIL.store(0, Ordering::SeqCst);
                        changed(&app);
                    }
                });
        }
    }
    tracing::info!(?minutes, "暂停记录剪贴板");
    changed(app);
}

pub fn resume(app: &AppHandle) {
    PAUSE_SEQ.fetch_add(1, Ordering::SeqCst);
    PAUSED_UNTIL.store(0, Ordering::SeqCst);
    tracing::info!("恢复记录剪贴板");
    changed(app);
}

// ───────────────────────── 顺序粘贴 ─────────────────────────

/// 排好要顺序粘贴的几条（替换掉之前没粘完的）
pub fn queue_set(app: &AppHandle, ids: Vec<i64>) -> AppResult<usize> {
    if ids.is_empty() {
        return Err(AppError::msg("没有选中的记录"));
    }
    let n = ids.len();
    *QUEUE.lock() = ids.into();
    changed(app);
    Ok(n)
}

pub fn queue_clear(app: &AppHandle) {
    let had = !QUEUE.lock().is_empty();
    QUEUE.lock().clear();
    if had {
        changed(app);
    }
}

/// "粘贴队列里的下一条"热键：取出队首那条，写进剪贴板（不进历史）再模拟粘贴到当前前台的程序。
/// 粘完最后一条队列自然就空了
pub fn paste_next(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("clipboard-paste-next".into())
        .spawn(move || {
            let _one = PASTING.lock();
            let next = QUEUE.lock().pop_front();
            let Some(id) = next else {
                crate::wm::toast(&app, "info", "顺序粘贴的队列是空的");
                return;
            };
            changed(&app);
            let result = super::payload_of(&app, id, false)
                .and_then(|payload| super::write_own(&app, &payload, Some(id)));
            if let Err(err) = result {
                tracing::warn!(id, "顺序粘贴：取这一条失败：{err}");
                crate::wm::toast(&app, "error", format!("顺序粘贴失败：{err}"));
                return;
            }
            // 剪贴板换了内容，目标程序要一点时间才认得到（同 panel::drop_paste）。
            // 用户手上还按着热键的修饰键也不要紧：send_paste 自己处理（Windows 先松开、macOS 只带 ⌘ 标志）
            std::thread::sleep(Duration::from_millis(60));
            if let Err(err) = crate::platform::send_paste() {
                tracing::warn!("顺序粘贴：模拟粘贴失败：{err}");
                crate::wm::toast(&app, "error", format!("顺序粘贴失败：{err}"));
                return;
            }
            // 等它读完这一条再放开锁，下一次按热键时不会把还没读走的内容换掉（图片读得慢）
            std::thread::sleep(Duration::from_millis(200));
        });
}
