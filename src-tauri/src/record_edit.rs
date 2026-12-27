//! 录完先剪辑（设置 → 录制 → 录完先剪辑）：录好的 GIF / 视频先放在临时目录，打开剪辑窗口，
//! 用户掐头去尾、选倍速后再保存。
//!
//! - 视频：取一段、变速（声音保持音调），按设置里的画质 / 编码器重新编码；两条音轨顺带混成一条
//!   （设置里开了"独立音轨"就各自保留）。没剪、只是混音的，macOS 上画面原样拷，不重新编码
//! - GIF：解码、只留那一段、按倍速改帧间隔，重新编码
//!
//! 剪辑窗口直接关掉 = 按原样保存（录好的东西不会因为手滑丢掉）；要扔掉得点"不要了"。
//! 同一时间只有一段待剪辑的录制；剪辑窗口还开着又录了一段，前一段按原样保存。

use std::path::{Path, PathBuf};

use base64::Engine;
use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};

use crate::error::{AppError, AppResult};
use crate::gif_record::{self, RecordFormat, Stats};
use crate::platform::{self, VideoEdit};
use crate::settings::RecordSettings;
use crate::state::state;
use crate::{events, wm};

pub const WINDOW: &str = "recedit";

struct Pending {
    id: u64,
    tmp: PathBuf,
    format: RecordFormat,
    stats: Stats,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditThumb {
    pub ms: u64,
    /// data:image/jpeg;base64,…
    pub url: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditInfo {
    pub id: u64,
    pub format: RecordFormat,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    /// 临时文件（页面用 asset 协议播放视频）
    pub path: String,
    pub thumbs: Vec<EditThumb>,
}

/// 录完、要剪辑：记下这一段，打开剪辑窗口
pub fn open(app: &AppHandle, tmp: PathBuf, format: RecordFormat, stats: Stats) {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default();
    // 上一段还没处理：按原样保存
    if let Some(prev) = PENDING.lock().replace(Pending {
        id,
        tmp,
        format,
        stats,
    }) {
        let app = app.clone();
        std::thread::spawn(move || finalize(&app, &prev.tmp, prev.format, &prev.stats, None));
    }
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let window = match ui.get_webview_window(WINDOW) {
            Some(w) => w,
            None => match crate::webview_env::check(wm::framed_builder(&ui, WINDOW)
                .title(crate::i18n::localize("剪辑录制 - DATO OCR"))
                .resizable(true)
                .transparent(true)
                .shadow(true)
                .min_inner_size(640.0, 480.0)
                .inner_size(860.0, 640.0)
                .build())
            {
                Ok(w) => {
                    wm::apply_window_effects(&ui, &w);
                    let closing = ui.clone();
                    let raised = w.clone();
                    w.on_window_event(move |event| match event {
                        WindowEvent::CloseRequested { .. } => keep_pending(&closing),
                        // 用户点进窗口了：不用再浮在最上面
                        WindowEvent::Focused(true) => {
                            let _ = raised.set_always_on_top(false);
                        }
                        _ => {}
                    });
                    w
                }
                Err(err) => {
                    tracing::error!("创建剪辑窗口失败：{err}");
                    keep_pending(&ui);
                    return;
                }
            },
        };
        if let Some(monitor) = wm::monitor_under_cursor() {
            let _ = wm::place_on_monitor(&window, &monitor, 860.0, 640.0, wm::Anchor::Center);
        }
        let _ = ui.emit_to(WINDOW, events::RECORD_EDIT, id);
        let _ = window.unminimize();
        // 录完时焦点在用户刚才录的那个应用上，我们不是前台应用，普通窗口只会出现在它后面
        // （系统不让后台应用抢到最前）：先浮在最上面，用户点进来以后再变回普通窗口
        let _ = window.set_always_on_top(true);
        let _ = window.show();
        let _ = window.set_focus();
    });
}

/// 有没剪完的录制（剪辑窗口开着、还没保存也没丢掉）
pub fn has_pending() -> bool {
    PENDING.lock().is_some()
}

/// 剪辑窗口没点保存就关了：按原样保存。网页的浏览器进程崩了、要自动重启时也走这里（见 `webview_env`）
pub fn keep_pending(app: &AppHandle) {
    if let Some(p) = PENDING.lock().take() {
        // 先占上"编码收尾中"再起线程：不然自动重启可能在线程开始干活之前就判断"不忙"
        let work = crate::webview_env::working(crate::webview_env::Work::Encode);
        let app = app.clone();
        std::thread::spawn(move || {
            let _work = work;
            finalize(&app, &p.tmp, p.format, &p.stats, None);
        });
    }
}

pub fn info() -> AppResult<EditInfo> {
    let guard = PENDING.lock();
    let p = guard
        .as_ref()
        .ok_or_else(|| AppError::NotFound("待剪辑的录制".into()))?;
    let b64 = base64::engine::general_purpose::STANDARD;
    Ok(EditInfo {
        id: p.id,
        format: p.format,
        duration_ms: p.stats.duration_ms,
        width: p.stats.width,
        height: p.stats.height,
        path: p.tmp.to_string_lossy().into_owned(),
        thumbs: p
            .stats
            .thumbs
            .iter()
            .map(|t| EditThumb {
                ms: t.ms,
                url: format!("data:image/jpeg;base64,{}", b64.encode(&t.jpeg)),
            })
            .collect(),
    })
}

/// 拿走待剪素材前先检查范围。极短的录制可以保留整段，不能把反向、越界的剪辑交给编码器。
fn valid_edit(edit: VideoEdit, duration: u64) -> bool {
    edit.start_ms < edit.end_ms
        && edit.end_ms <= duration
        && edit.end_ms - edit.start_ms >= duration.min(200)
        && (0.25..=4.0).contains(&edit.speed)
}

/// 按剪辑保存（`edit` 为 None = 原样）。阻塞，调用方放在后台线程
pub fn save(app: &AppHandle, id: u64, edit: Option<VideoEdit>) -> AppResult<()> {
    let _work = crate::webview_env::working(crate::webview_env::Work::Encode);
    let p = {
        let mut guard = PENDING.lock();
        let already_handled = || AppError::msg("这段录制已经处理过了");
        let pending = guard.as_ref().filter(|p| p.id == id).ok_or_else(already_handled)?;
        if edit.is_some_and(|e| !valid_edit(e, pending.stats.duration_ms)) {
            return Err(AppError::msg("剪辑范围或速度无效，请重新选择"));
        }
        guard.take().ok_or_else(already_handled)?
    };
    close_window(app);
    finalize(app, &p.tmp, p.format, &p.stats, edit);
    Ok(())
}

/// 不要了：删掉临时文件
pub fn discard(app: &AppHandle, id: u64) {
    let p = {
        let mut guard = PENDING.lock();
        if guard.as_ref().map(|p| p.id) != Some(id) {
            return;
        }
        guard.take()
    };
    if let Some(p) = p {
        crate::record_rescue::unmark(&p.tmp);
        let _ = std::fs::remove_file(&p.tmp);
    }
    close_window(app);
}

fn close_window(app: &AppHandle) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // 保存上一段时排队的关闭动作，不要把刚到的下一段一起关掉。
        if has_pending() {
            return;
        }
        if let Some(w) = ui.get_webview_window(WINDOW) {
            let _ = w.destroy();
        }
    });
}

/// 照这些设置录，录完要不要再导出一份（见 `finalize`）：录的时候就得给那一份留出地方
pub fn exports_after(rec: &RecordSettings, format: RecordFormat) -> bool {
    rec.edit_before_save
        || match format {
            RecordFormat::Mp4 => {
                rec.system_audio && rec.microphone && !rec.separate_audio_tracks
            }
            _ => crate::record_fx::Decor::from_settings(rec).is_some(),
        }
}

/// 导出的那份至少多大：编码和原片一样，大小按留下的那段长短算。宁可往小了估，估大了会把存得下的也拦住；
/// 真不够的话导出时自己会报
fn export_size(source: u64, edit: &VideoEdit, duration_ms: u64) -> u64 {
    let kept = edit.end_ms.min(duration_ms).saturating_sub(edit.start_ms);
    (source as f64 * kept as f64 / duration_ms.max(1) as f64 / edit.speed.max(1.0)) as u64
}

/// 收尾：要剪辑的先剪，视频有两条音轨的混成一条（开了"独立音轨"就不混），动图要画进度条 / 播放时间的
/// 重新编码一遍，然后保存。出错、盘上放不下就提示，原文件尽量照样保存。存下来了返回 true
pub fn finalize(
    app: &AppHandle,
    tmp: &Path,
    format: RecordFormat,
    stats: &Stats,
    edit: Option<VideoEdit>,
) -> bool {
    // 导出、保存要一会儿：这期间别被自动重启打断（见 `webview_env`）
    let _work = crate::webview_env::working(crate::webview_env::Work::Encode);
    // 也别让电脑自己休眠；屏幕熄不熄随它
    let _awake = platform::keep_awake(false);
    // 剪辑范围是整段、1 倍速：当成没剪
    let edit = edit.filter(|e| {
        e.start_ms > 0 || e.end_ms < stats.duration_ms || (e.speed - 1.0).abs() > 0.001
    });
    let rec = state(app).settings.read().record.clone();
    let mix = !rec.separate_audio_tracks;
    let decor = format
        .is_animation()
        .then(|| crate::record_fx::Decor::from_settings(&rec))
        .flatten();
    let needs_export = edit.is_some()
        || decor.is_some()
        || (format == RecordFormat::Mp4 && stats.audio_tracks > 1 && mix);
    if !needs_export {
        return report(app, gif_record::save(app, tmp, stats, format), format);
    }
    // 用户没剪也没要进度条，只是把两种声音合成一条
    let only_mix = edit.is_none() && decor.is_none();
    let edit = edit.unwrap_or(VideoEdit {
        start_ms: 0,
        end_ms: stats.duration_ms.max(1),
        speed: 1.0,
    });
    let out = tmp.with_file_name(format!(
        "{}-edit.{}",
        tmp.file_stem()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default(),
        format.ext()
    ));
    // 放不下就别动手：不然忙活半天，把盘写满了才失败，这期间别的程序也写不了东西
    let source = std::fs::metadata(tmp).map_or(0, |m| m.len());
    let need = export_size(source, &edit, stats.duration_ms);
    let free = tmp.parent().and_then(platform::free_space);
    let fits = free.is_none_or(|free| free >= need);
    if fits
        && (edit.start_ms > 0
            || (edit.speed - 1.0).abs() > 0.001
            || edit.end_ms < stats.duration_ms
            || format == RecordFormat::Mp4)
    {
        wm::toast(app, "info", "正在导出…");
    }
    let started = std::time::Instant::now();
    let result = match format {
        _ if !fits => {
            tracing::warn!(?free, need, "盘上放不下导出的那一份");
            Err(AppError::no_space())
        }
        RecordFormat::Mp4 => {
            platform::export_video(tmp, &out, edit, gif_record::video_encoding(&rec), mix).map(
                |()| Stats {
                    duration_ms: ((edit.end_ms.min(stats.duration_ms)
                        - edit.start_ms.min(stats.duration_ms))
                        as f64
                        / edit.speed.clamp(0.25, 4.0)) as u64,
                    ..stats.clone()
                },
            )
        }
        _ => gif_record::rework_animation(
            tmp,
            &out,
            format,
            edit,
            stats.duration_ms,
            rec.gif_loop,
            decor,
        ),
    };
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        ?format,
        ok = result.is_ok(),
        "导出剪辑"
    );
    match result {
        Ok(new_stats) => {
            // 从这儿起要留的是剪好的这份
            crate::record_rescue::mark(&out);
            crate::record_rescue::unmark(tmp);
            let _ = std::fs::remove_file(tmp);
            report(app, gif_record::save(app, &out, &new_stats, format), format)
        }
        Err(err) => {
            let _ = std::fs::remove_file(&out);
            tracing::error!("导出剪辑失败：{err}");
            let what = if only_mix {
                format!("两种声音没有合成一条，按原样保存：{err}")
            } else {
                format!("剪辑失败，按原样保存：{err}")
            };
            wm::toast(app, "error", what);
            report(app, gif_record::save(app, tmp, stats, format), format)
        }
    }
}

/// 没存成就提示一句。存成了返回 true
fn report(app: &AppHandle, result: AppResult<()>, format: RecordFormat) -> bool {
    if let Err(err) = &result {
        tracing::error!(?format, "保存录制失败：{err}");
        wm::toast(app, "error", format!("保存失败：{err}"));
    }
    result.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_trim_before_taking_the_pending_recording() {
        let valid = |start_ms, end_ms, speed, duration| {
            valid_edit(VideoEdit { start_ms, end_ms, speed }, duration)
        };
        assert!(valid(0, 95, 1.0, 95));
        assert!(valid(3_599_800, 3_600_000, 2.0, 3_600_000));
        assert!(!valid(0, 199, 1.0, 500));
        assert!(!valid(300, 100, 1.0, 500));
        assert!(!valid(200, u64::MAX, 1.0, 500));
        assert!(!valid(0, 500, f64::NAN, 500));
    }

    /// 导出要多大地方：只混音的和原片一样大；剪短、加速的跟着变小，一小时里剪十秒不能因为盘不够原片大就不让剪；
    /// 放慢的不往大了算
    #[test]
    fn an_export_needs_as_much_room_as_what_is_kept() {
        const HOUR: u64 = 3_600_000;
        let size = |start_ms, end_ms, speed| export_size(3600, &VideoEdit { start_ms, end_ms, speed }, HOUR);
        assert_eq!(size(0, HOUR, 1.0), 3600);
        assert_eq!(size(60_000, 70_000, 1.0), 10);
        assert_eq!(size(0, HOUR, 4.0), 900);
        assert_eq!(size(0, HOUR, 0.25), 3600);
        assert_eq!(export_size(3600, &VideoEdit { start_ms: 0, end_ms: 1, speed: 1.0 }, 0), 0);
    }

    /// 录的时候就知道录完要不要再导出一份：先剪辑的、两种声音要合成一条的、动图要画进度条的
    #[test]
    fn recordings_that_get_exported_are_known_up_front() {
        let plain = RecordSettings {
            edit_before_save: false,
            system_audio: true,
            microphone: true,
            separate_audio_tracks: false,
            progress: "off".into(),
            ..RecordSettings::default()
        };
        let after = |change: fn(&mut RecordSettings), format| {
            let mut rec = plain.clone();
            change(&mut rec);
            exports_after(&rec, format)
        };
        use RecordFormat::{Gif, Mp4};
        assert!(after(|_| {}, Mp4) && !after(|_| {}, Gif));
        assert!(!after(|r| r.separate_audio_tracks = true, Mp4));
        assert!(!after(|r| r.microphone = false, Mp4) && !after(|r| r.system_audio = false, Mp4));
        assert!(after(|r| r.progress = "bar".into(), Gif));
        assert!(after(|r| (r.edit_before_save, r.microphone) = (true, false), Mp4));
        assert!(after(|r| r.edit_before_save = true, Gif));
    }
}
