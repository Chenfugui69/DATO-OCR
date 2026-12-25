//! 存储清理：设置 → 存储里的"清理"（一键全清 / 展开后按类单独清）和定时自动清理。
//!
//! 五类：剪贴板历史、截图库、识字记录、AI 对话历史、日志。用户特意留下的不删：剪贴板置顶 / 收藏 / 有备注 /
//! 已分组的，截图库收藏 / 有备注的（和剪贴板面板里"清空"的规则一样）。
//!
//! 另有存储总量上限（`storage.maxTotalGb`）：定时清理时总占用超过上限，就从最旧的删起，删到上限的九成以下，
//! 同样不碰用户留下的。

use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::events;
use crate::state::state;
use crate::storage::{now_ms, ocr, screenshots};

/// ai = AI 对话历史（连同里面存下来的图）。它另有自己的保留天数（设置 → AI），定时清理里单独按那个删
pub const TARGETS: &[&str] = &["clipboard", "screenshots", "ocr", "ai", "logs"];

/// 定时清理多久跑一次（启动后先等一会儿，之后每 6 小时）
const SCHEDULE_INTERVAL: Duration = Duration::from_secs(6 * 3600);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub key: String,
    pub bytes: u64,
    /// 记录条数（日志是文件数）
    pub count: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanResult {
    /// 删掉的记录 / 文件数
    pub removed: usize,
    pub freed_bytes: u64,
}

pub fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

fn file_count(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .map(|d| d.flatten().filter(|e| e.path().is_file()).count() as u64)
        .unwrap_or(0)
}

fn table_count(app: &AppHandle, table: &str) -> u64 {
    state(app)
        .db
        .with(|c| {
            Ok(c.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })?)
        })
        .map(|n| n.max(0) as u64)
        .unwrap_or(0)
}

pub fn usage(app: &AppHandle) -> Vec<Usage> {
    let root = state(app).paths.root().to_path_buf();
    TARGETS
        .iter()
        .map(|&key| {
            let (bytes, count) = match key {
                "clipboard" => (dir_size(&root.join("clipboard")), table_count(app, "clipboard_items")),
                "screenshots" => (dir_size(&root.join("screenshots")), table_count(app, "screenshots")),
                "ocr" => (dir_size(&root.join("ocr")), table_count(app, "ocr_records")),
                "ai" => (
                    dir_size(&root.join(crate::commands::ai::HISTORY_DIR)),
                    table_count(app, "ai_chats"),
                ),
                _ => (dir_size(&root.join("logs")), file_count(&root.join("logs"))),
            };
            Usage {
                key: key.into(),
                bytes,
                count,
            }
        })
        .collect()
}

fn ids(app: &AppHandle, sql: &str, cutoff: i64) -> AppResult<Vec<i64>> {
    state(app).db.with(|c| {
        let mut stmt = c.prepare(sql)?;
        let ids = stmt
            .query_map([cutoff], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(ids)
    })
}

fn clean_clipboard(app: &AppHandle, cutoff: i64) -> AppResult<usize> {
    let ids = ids(
        app,
        "SELECT id FROM clipboard_items
          WHERE pinned = 0 AND favorite = 0 AND note IS NULL AND group_id IS NULL
            AND snippet = 0 AND last_used_at < ?1",
        cutoff,
    )?;
    if !ids.is_empty() {
        crate::clipboard::delete(app, &ids)?;
    }
    Ok(ids.len())
}

fn clean_screenshots(app: &AppHandle, cutoff: i64) -> AppResult<usize> {
    let ids = ids(
        app,
        "SELECT id FROM screenshots WHERE favorite = 0 AND note IS NULL AND created_at < ?1",
        cutoff,
    )?;
    delete_screenshots(app, &ids)
}

/// 删截图库记录连同图片、缩略图
fn delete_screenshots(app: &AppHandle, ids: &[i64]) -> AppResult<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let st = state(app);
    let files = st.db.with(|c| {
        let mut files = Vec::new();
        for id in ids {
            files.extend(screenshots::delete(c, *id)?);
        }
        Ok(files)
    })?;
    for f in files {
        let _ = std::fs::remove_file(st.paths.abs(&f));
    }
    let _ = app.emit(events::LIBRARY_CHANGED, ());
    Ok(ids.len())
}

fn clean_ocr(app: &AppHandle, cutoff: i64) -> AppResult<usize> {
    let ids = ids(app, "SELECT id FROM ocr_records WHERE created_at < ?1", cutoff)?;
    delete_ocr(app, &ids)
}

/// 删识字记录连同它自己的原图（和截图库共用的图不删，见 `ocr::delete`）
fn delete_ocr(app: &AppHandle, ids: &[i64]) -> AppResult<usize> {
    if ids.is_empty() {
        return Ok(0);
    }
    let st = state(app);
    let files = st.db.with(|c| {
        let mut files = Vec::new();
        for id in ids {
            files.extend(ocr::delete(c, *id)?);
        }
        Ok(files)
    })?;
    for f in files {
        let _ = std::fs::remove_file(st.paths.abs(&f));
    }
    let _ = app.emit(events::OCR_HISTORY_CHANGED, ());
    Ok(ids.len())
}

/// 日志：最新的那个文件正在写，留着；其余早于截止时间的删掉
fn clean_logs(app: &AppHandle, cutoff: SystemTime) -> usize {
    let dir = state(app).paths.logs();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut files: Vec<(SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
        })
        .collect();
    files.sort_by_key(|(t, _)| *t);
    files.pop();
    files
        .into_iter()
        .filter(|(t, _)| *t < cutoff)
        .filter(|(_, p)| std::fs::remove_file(p).is_ok())
        .count()
}

/// 清理 `targets` 里的几类；`older_than_days` = 0 表示不论新旧全清（受保护的除外）
pub fn clean(app: &AppHandle, targets: &[String], older_than_days: u32) -> AppResult<CleanResult> {
    if let Some(bad) = targets.iter().find(|t| !TARGETS.contains(&t.as_str())) {
        return Err(AppError::msg(format!("未知的清理项 {bad}")));
    }
    let span_ms = i64::from(older_than_days) * 86_400_000;
    let cutoff = if older_than_days == 0 { i64::MAX } else { now_ms().saturating_sub(span_ms) };
    let cutoff_time = if older_than_days == 0 {
        SystemTime::now() + Duration::from_secs(3600)
    } else {
        // 天数极大（手改配置、前端传来的怪值）时直接减会越界 panic（release 是 abort，整个应用没了）；
        // 减不动就当"早于有史以来"，什么都不删
        SystemTime::now()
            .checked_sub(Duration::from_secs(u64::from(older_than_days) * 86_400))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    };
    let before: u64 = usage(app).iter().map(|u| u.bytes).sum();
    let mut removed = 0usize;
    for t in targets {
        removed += match t.as_str() {
            "clipboard" => clean_clipboard(app, cutoff)?,
            "screenshots" => clean_screenshots(app, cutoff)?,
            "ocr" => clean_ocr(app, cutoff)?,
            "ai" => crate::commands::ai::clean_history(app, cutoff)?,
            _ => clean_logs(app, cutoff_time),
        };
    }
    // 删了一大批记录后把 WAL 收回来（数据库文件本身的空洞留给每月一次的 VACUUM）
    let _ = state(app).db.with(|c| {
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    });
    let after: u64 = usage(app).iter().map(|u| u.bytes).sum();
    let freed_bytes = before.saturating_sub(after);
    tracing::info!(removed, freed_bytes, ?targets, older_than_days, "存储清理");
    Ok(CleanResult {
        removed,
        freed_bytes,
    })
}

/// 定时清理：按设置里的天数和勾选的类别，删掉早于那个天数的
fn run_scheduled(app: &AppHandle) {
    // AI 对话历史按它自己的保留天数（设置 → AI），和下面的存储自动清理互不相干
    crate::commands::ai::clean_history_by_setting(app);
    // 翻译记录按它自己的保留天数（设置 → 翻译），收藏的不清
    crate::commands::tools::prune_translate_history(app);
    // 两步验证的「最近删除」固定留 30 天
    crate::totp::purge_expired(app);
    // 数据库升级前的备份也固定留 30 天
    let backups = crate::storage::remove_expired_backups(&state(app).paths.db_file(), SystemTime::now());
    if backups > 0 {
        tracing::info!(backups, "删掉了满 30 天的数据库升级备份");
    }
    let s = state(app).settings.read().storage.clone();
    if s.auto_clean_days > 0 && !s.auto_clean_targets.is_empty() {
        if let Err(err) = clean(app, &s.auto_clean_targets, s.auto_clean_days) {
            tracing::warn!("定时清理失败：{err}");
        }
    }
    // 按天数清完还超总量上限，再从最旧的删起
    if let Err(err) = enforce_cap(app, s.max_total_gb) {
        tracing::warn!("按存储上限清理失败：{err}");
    }
}

// ───────────────────────── 存储总量上限 ─────────────────────────

const GB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CapKind {
    Clipboard,
    Screenshot,
    Ocr,
}

/// 超过上限时可以删的一条记录：`at` 越小越旧，`bytes` 是删掉它能腾出的文件大小
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CapCandidate {
    kind: CapKind,
    id: i64,
    at: i64,
    bytes: u64,
}

/// 挑出要删的：总占用 `total` 超过 `limit` 时，从最旧的删起，删到上限的九成以下
/// （只删到刚好低于上限的话，下一张截图又超了，每 6 小时都要删一点）。
/// 不占文件的记录（纯文字的剪贴板条目、没留原图的识字记录）删了也腾不出算在占用里的空间，不挑。
fn pick_over_cap(mut candidates: Vec<CapCandidate>, total: u64, limit: u64) -> Vec<CapCandidate> {
    if limit == 0 || total <= limit {
        return Vec::new();
    }
    let target = limit / 10 * 9;
    candidates.retain(|c| c.bytes > 0);
    candidates.sort_by_key(|c| (c.at, c.id));
    let mut left = total;
    let mut picked = Vec::new();
    for c in candidates {
        if left < target {
            break;
        }
        left = left.saturating_sub(c.bytes);
        picked.push(c);
    }
    picked
}

/// 一条记录名下、在 `prefix` 目录里的文件一共多大（文件不在了算 0）
fn files_size(app: &AppHandle, prefix: &str, files: &[Option<String>]) -> u64 {
    let paths = &state(app).paths;
    files
        .iter()
        .flatten()
        .filter(|f| f.starts_with(prefix))
        .filter_map(|f| std::fs::metadata(paths.abs(f)).ok())
        .map(|m| m.len())
        .sum()
}

/// 能按上限删的记录。用户明确要留的不算：剪贴板置顶 / 收藏 / 有备注 / 已分组的，
/// 截图库收藏 / 有备注的（和 `clean_*` 的规则一样）
fn cap_candidates(app: &AppHandle) -> AppResult<Vec<CapCandidate>> {
    type Row = (i64, i64, Option<String>, Option<String>);
    let rows = |sql: &str| -> AppResult<Vec<Row>> {
        state(app).db.with(|c| {
            let mut stmt = c.prepare(sql)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<Result<_, _>>()?;
            Ok(rows)
        })
    };
    let mut out = Vec::new();
    let mut push = |kind, prefix: &str, list: Vec<Row>| {
        for (id, at, a, b) in list {
            let bytes = files_size(app, prefix, &[a, b]);
            out.push(CapCandidate { kind, id, at, bytes });
        }
    };
    push(
        CapKind::Clipboard,
        "clipboard/",
        rows(
            "SELECT id, last_used_at, file_path, thumb_path FROM clipboard_items
              WHERE pinned = 0 AND favorite = 0 AND note IS NULL AND group_id IS NULL
                AND (file_path IS NOT NULL OR thumb_path IS NOT NULL)",
        )?,
    );
    push(
        CapKind::Screenshot,
        "screenshots/",
        rows(
            "SELECT id, created_at, file_path, thumb_path FROM screenshots
              WHERE favorite = 0 AND note IS NULL",
        )?,
    );
    push(
        CapKind::Ocr,
        "ocr/",
        rows(
            "SELECT id, created_at, image_path, NULL FROM ocr_records
              WHERE image_path IS NOT NULL",
        )?,
    );
    Ok(out)
}

/// 总占用超过上限（GB，0 = 不限）时删最旧的、没被用户留下的记录，连同文件
fn enforce_cap(app: &AppHandle, max_total_gb: u32) -> AppResult<()> {
    if max_total_gb == 0 {
        return Ok(());
    }
    let limit = u64::from(max_total_gb).saturating_mul(GB);
    // 调试版：`CHENOCR_TEST_CAP_BYTES` 把上限换成这么多字节（不用真攒出几个 GB 就能测清理）
    #[cfg(debug_assertions)]
    let limit = std::env::var("CHENOCR_TEST_CAP_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(limit);
    let before: u64 = usage(app).iter().map(|u| u.bytes).sum();
    if before <= limit {
        return Ok(());
    }
    let picked = pick_over_cap(cap_candidates(app)?, before, limit);
    if picked.is_empty() {
        tracing::warn!(total = before, limit, "超过存储上限，但剩下的都是用户留下的，没有可删的");
        return Ok(());
    }
    let of = |kind| picked.iter().filter(|c| c.kind == kind).map(|c| c.id).collect::<Vec<_>>();
    let (clip, shots, ocrs) = (of(CapKind::Clipboard), of(CapKind::Screenshot), of(CapKind::Ocr));
    if !clip.is_empty() {
        crate::clipboard::delete(app, &clip)?;
    }
    delete_screenshots(app, &shots)?;
    delete_ocr(app, &ocrs)?;
    let _ = state(app).db.with(|c| {
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    });
    let after: u64 = usage(app).iter().map(|u| u.bytes).sum();
    tracing::info!(
        removed = picked.len(),
        clipboard = clip.len(),
        screenshots = shots.len(),
        ocr = ocrs.len(),
        freed_bytes = before.saturating_sub(after),
        total = after,
        limit,
        "超过存储上限，删掉了最旧的记录"
    );
    Ok(())
}

/// 调试版（`--demo=cleanup`）：马上跑一轮定时清理，不等启动后的 60 秒 / 6 小时
#[cfg(debug_assertions)]
pub fn run_scheduled_now(app: &AppHandle) {
    run_scheduled(app);
}

pub fn spawn_schedule(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        // 让出启动高峰（后台维护在 15 秒，错开）
        std::thread::sleep(Duration::from_secs(60));
        loop {
            run_scheduled(&app);
            std::thread::sleep(SCHEDULE_INTERVAL);
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn c(kind: CapKind, id: i64, at: i64, bytes: u64) -> CapCandidate {
        CapCandidate { kind, id, at, bytes }
    }

    #[test]
    fn under_or_without_limit_picks_nothing() {
        let list = vec![c(CapKind::Screenshot, 1, 1, 100)];
        assert!(pick_over_cap(list.clone(), 1000, 0).is_empty());
        assert!(pick_over_cap(list.clone(), 1000, 1000).is_empty());
        assert!(pick_over_cap(list, 999, 1000).is_empty());
    }

    #[test]
    fn oldest_first_until_below_ninety_percent() {
        // 上限 1000，用了 1200：要删到 900 以下，即至少腾出 301
        let list = vec![
            c(CapKind::Clipboard, 3, 30, 200),
            c(CapKind::Screenshot, 1, 10, 100),
            c(CapKind::Ocr, 2, 20, 150),
            c(CapKind::Screenshot, 4, 40, 500),
        ];
        let picked = pick_over_cap(list, 1200, 1000);
        let ids: Vec<i64> = picked.iter().map(|c| c.id).collect();
        // 100 + 150 = 250 还剩 950，不够；再删 200 → 750
        assert_eq!(ids, [1, 2, 3]);
    }

    #[test]
    fn records_without_files_are_skipped() {
        let list = vec![
            c(CapKind::Clipboard, 1, 1, 0),
            c(CapKind::Clipboard, 2, 2, 400),
        ];
        let picked = pick_over_cap(list, 1100, 1000);
        assert_eq!(picked.iter().map(|c| c.id).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn not_enough_candidates_deletes_what_it_can() {
        let list = vec![c(CapKind::Ocr, 1, 1, 50), c(CapKind::Ocr, 2, 2, 50)];
        assert_eq!(pick_over_cap(list, 5000, 1000).len(), 2);
    }

    #[test]
    fn same_time_breaks_ties_by_id() {
        let list = vec![c(CapKind::Ocr, 9, 5, 600), c(CapKind::Ocr, 3, 5, 600)];
        assert_eq!(pick_over_cap(list, 1100, 1000)[0].id, 3);
    }
}
