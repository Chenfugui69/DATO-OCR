//! 录制准备 / 录制 / 长截图进行时的看门狗：每秒看一眼后台线程的心跳，停了就主动收掉
//! （录制已经录到的部分会存下来，见 `gif_record::take_if_stalled`）。
//!
//! 这三样的遮罩都是鼠标穿透的，工具条点不点得到、按键有没有人理，全靠一条后台线程一拍一拍地跑。它卡在
//! 系统调用里（抓屏、显卡驱动不返回）时，录制框就留在屏幕上关不掉；长截图还会把 Enter / Esc / 退格吞掉，
//! 整个系统这三个键都失灵。以前要等用户再按一次截图热键才查（`recover_if_stuck`），现在自己查。
//!
//! 只在有活的时候跑：进这三种状态时调 [`start`]，都结束了线程就退出。

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tauri::AppHandle;

use super::record_prep;
use crate::platform;
use crate::state::state;

const TICK: Duration = Duration::from_secs(1);
/// 录制准备的轮询线程每 16ms 跑一圈，这么久没动就是停了。它偶尔要到主线程上问一句前台窗口，
/// 主线程忙几秒（解大图、系统卡顿）不能误伤
const PREP_STALLED_AFTER: Duration = Duration::from_secs(10);
/// 长截图的采集线程这么久没动：先不吞 Enter / Esc / 退格了（缓过来再接着吞）
const KEYS_STALLED_AFTER: Duration = Duration::from_secs(3);
/// 睡一秒醒来发现过去了这么久：系统睡眠过（心跳也停着，不是卡住），之后先等 `GRACE` 再判
const SLEPT_AFTER: Duration = Duration::from_secs(5);
/// 刚睡醒时抓屏、显卡要缓一阵
const GRACE: Duration = Duration::from_secs(20);

/// 看门狗线程在不在跑
static RUNNING: Mutex<bool> = Mutex::new(false);

/// 进了录制准备 / 录制 / 长截图。已经在跑就什么都不做
pub fn start(app: &AppHandle) {
    let mut running = RUNNING.lock();
    if *running {
        return;
    }
    let app = app.clone();
    match std::thread::Builder::new()
        .name("session-watch".into())
        .spawn(move || run(&app))
    {
        Ok(_) => *running = true,
        Err(err) => tracing::error!("录制 / 长截图的看门狗没起来：{err}"),
    }
}

fn run(app: &AppHandle) {
    let mut trust_from = Instant::now();
    // 长截图的按键正放行着
    let mut keys_released = false;
    loop {
        let slept = Instant::now();
        std::thread::sleep(TICK);
        if slept.elapsed() > SLEPT_AFTER {
            tracing::debug!("看门狗醒来时过去的时间远超预期，当作系统睡眠，先不判");
            trust_from = Instant::now() + GRACE;
        }
        {
            // 和 `start` 用同一把锁：要么它看到还在跑（下一圈会看到新的那次），要么它另起一条
            let mut running = RUNNING.lock();
            let longshot = state(app).longshot.is_active();
            if !longshot && !record_prep::is_active() && !crate::gif_record::is_active() {
                *running = false;
                drop(running);
                // 兜底：不管录制框是从哪条路没的，录制快捷键一定要放开，不然一直占着用户的组合键
                crate::hotkeys::refresh_record_key(app);
                return;
            }
        }
        if Instant::now() < trust_from {
            continue;
        }
        if super::abandon_stalled_workers(app) {
            continue;
        }
        if let Some(id) = record_prep::stalled(PREP_STALLED_AFTER) {
            tracing::error!(session = id, "录制准备的轮询线程停了，收掉录制框");
            record_prep::close(app, false);
            continue;
        }
        let stuck = state(app).longshot.stalled(KEYS_STALLED_AFTER);
        if stuck != keys_released {
            keys_released = stuck;
            platform::set_longshot_keys_capture(!stuck);
            if stuck {
                tracing::warn!("长截图的采集线程好几秒没动，Enter / Esc / 退格先放行给别的程序");
            }
        }
    }
}
