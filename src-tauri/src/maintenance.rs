//! 启动后的后台维护（规格 07 §7.4）：孤儿文件清理、定期 VACUUM、一次性升级旧缩略图和来源图标。不阻塞 UI。

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use tauri::AppHandle;

use crate::error::AppResult;
use crate::state::state;
use crate::storage::{clipboard, now_ms, ocr, screenshots};

const VACUUM_INTERVAL_MS: i64 = 30 * 86_400_000;

/// 这次启动时数据库打不开、改名后重建了空库（见 lib.rs `setup`）。空库里没有任何引用，
/// 照常做孤儿清理会把 clipboard / screenshots / ocr 下的文件全当孤儿删掉，
/// 而旧库改名保留着、用户还可能想办法救回来。所以这次启动不做孤儿清理。
pub static DB_REBUILT: AtomicBool = AtomicBool::new(false);

pub fn spawn(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        // 卡片标题栏用的缩好的图标要在面板第一次显示前备好（面板网页常驻，图片取不到退回原图后不会再换）；
        // 每个几毫秒，不用等
        crate::clipboard::ensure_card_icons(&app);
        // 让出启动高峰
        std::thread::sleep(Duration::from_secs(15));
        if let Err(err) = run(&app) {
            tracing::warn!("后台维护失败：{err}");
        }
    });
}

fn run(app: &AppHandle) -> AppResult<()> {
    if let Err(err) = ensure_indexes(app) {
        tracing::warn!("建剪贴板索引失败：{err}");
    }
    if let Err(err) = upgrade_thumbnails(app) {
        tracing::warn!("升级缩略图失败：{err}");
    }
    if let Err(err) = upgrade_app_icons(app) {
        tracing::warn!("升级来源图标失败：{err}");
    }
    let st = state(app);
    if DB_REBUILT.load(Ordering::Relaxed) {
        tracing::warn!("这次启动重建了数据库，跳过孤儿文件清理（旧文件留给改名保留的旧库）");
    } else {
        let mut referenced: HashSet<String> = HashSet::new();
        st.db.with(|c| {
            referenced.extend(clipboard::referenced_files(c)?);
            referenced.extend(screenshots::referenced_files(c)?);
            referenced.extend(ocr::referenced_files(c)?);
            // AI 对话历史里的图（ai/ 下）：漏了这一项，下面扫 ai/ 时会把历史里的图全当孤儿删掉
            referenced.extend(crate::storage::ai::referenced_files(c)?);
            Ok(())
        })?;
        // 一条引用都没有却要删文件：多半是库被换成了空的（重建、被别的东西清了），
        // 不是用户真把记录全删了——全删时文件会随记录一起删掉。宁可留着孤儿也不误删
        if referenced.is_empty() {
            tracing::info!("数据库里没有任何文件引用，跳过孤儿文件清理");
        } else {
            let mut removed = 0usize;
            for category in [
                "clipboard",
                "screenshots",
                "ocr",
                crate::commands::ai::HISTORY_DIR,
            ] {
                removed += sweep(
                    st.paths.root(),
                    &st.paths.root().join(category),
                    &referenced,
                );
            }
            if removed > 0 {
                tracing::info!(removed, "清理了孤儿文件");
            }
        }
    }

    // VACUUM 全程持数据库锁（大库要好几秒），这期间剪贴板入库、面板查询都得等。
    // 挪到启动 10 分钟后（上面已经等了 15 秒），避开刚启动时用户最常操作的一段
    std::thread::sleep(Duration::from_secs(10 * 60 - 15));
    let last: i64 = st
        .db
        .kv_get("last_vacuum_at")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if now_ms() - last > VACUUM_INTERVAL_MS {
        st.db.with(|c| {
            c.execute_batch("VACUUM;")?;
            Ok(())
        })?;
        st.db.kv_set("last_vacuum_at", &now_ms().to_string())?;
        tracing::info!("数据库 VACUUM 完成");
    }
    Ok(())
}

/// 打开筛选面板要列来源应用（`source_apps`），给它一条覆盖索引，只为提速，不改查询结果
/// （查重 `find_duplicate` 走的是 `idx_clip_hash`，不用另建）。
///
/// 没有索引只能整表扫，而 `source_app` 排在可能很大的 HTML / RTF 正文后面，扫一行要顺着溢出页读完正文。
/// 历史一多（默认不自动清理）就要上百毫秒，还一直占着数据库锁。
/// 放在后台建：表大的时候建一次要几秒，不能放在启动时的迁移里卡住界面。建过之后 `IF NOT EXISTS` 立刻返回。
fn ensure_indexes(app: &AppHandle) -> AppResult<()> {
    state(app).db.with(|c| {
        c.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_clip_app ON clipboard_items(source_app, last_used_at, source_icon);",
        )?;
        Ok(())
    })
}

/// 旧版缩略图按长边 320 / 480 缩，宽截图在卡片里糊（见 `imaging::CARD_THUMB_SHORT`）。
/// 从原图重新生成一份，存成新文件名（界面按地址缓存图片，同名覆盖的话已经打开的面板还显示旧的），
/// 旧文件不再被引用，由下面的孤儿清理删掉。只做一次，做完记一笔。
fn upgrade_thumbnails(app: &AppHandle) -> AppResult<()> {
    const KEY: &str = "card_thumbs_v2";
    let st = state(app);
    if st.db.kv_get(KEY)?.is_some() {
        return Ok(());
    }
    let mut rows: Vec<(bool, i64, String, String)> = Vec::new();
    st.db.with(|c| {
        rows.extend(
            clipboard::image_thumbs(c)?
                .into_iter()
                .map(|(id, f, t)| (true, id, f, t)),
        );
        rows.extend(
            screenshots::image_thumbs(c)?
                .into_iter()
                .map(|(id, f, t)| (false, id, f, t)),
        );
        Ok(())
    })?;
    let mut upgraded = 0usize;
    for (is_clip, id, file, thumb) in rows {
        let thumb_abs = st.paths.abs(&thumb);
        let Ok((tw, th)) = image::image_dimensions(&thumb_abs) else {
            continue;
        };
        if tw.min(th) >= crate::imaging::CARD_THUMB_SHORT {
            continue;
        }
        let Ok(original) = image::open(st.paths.abs(&file)) else {
            continue;
        };
        // 原图的短边也就这么点：缩略图已经是它能给的最清楚的了
        if original.width().min(original.height()) <= tw.min(th) {
            continue;
        }
        let new_rel = match file.rfind('.') {
            Some(dot) => format!("{}.card.jpg", &file[..dot]),
            None => format!("{file}.card.jpg"),
        };
        if crate::imaging::write_card_thumbnail(&original.to_rgba8(), &st.paths.abs(&new_rel))
            .is_err()
        {
            continue;
        }
        st.db.with(|c| {
            if is_clip {
                clipboard::set_thumb(c, id, &new_rel)
            } else {
                screenshots::set_thumb(c, id, &new_rel)
            }
        })?;
        upgraded += 1;
        // 慢慢来，别和用户抢 CPU
        std::thread::sleep(Duration::from_millis(30));
    }
    st.db.kv_set(KEY, "1")?;
    if upgraded > 0 {
        tracing::info!(upgraded, "重新生成了旧的卡片缩略图");
    }
    Ok(())
}

/// 旧版来源图标按 48 像素提取，放大到卡片标题栏里发虚。按记录里的 exe 路径重新提取 96 的
/// （`clipboard::app_icon`），换掉引用。旧文件很小，留着：已经打开的面板可能还在显示它。
/// exe 已经不在了的提不出来，继续用旧的。只做一次。
fn upgrade_app_icons(app: &AppHandle) -> AppResult<()> {
    // 改过一次键名（96 → hd）：换成更清楚的图标后要再跑一遍
    const KEY: &str = "app_icons_hd";
    let st = state(app);
    if st.db.kv_get(KEY)?.is_some() {
        return Ok(());
    }
    let rows = st.db.with(|c| clipboard::legacy_icons(c))?;
    let mut upgraded = 0usize;
    for (exe, old) in rows {
        let Some(new) = crate::clipboard::app_icon(app, Path::new(&exe)) else {
            continue;
        };
        st.db.with(|c| clipboard::replace_icon(c, &old, &new))?;
        upgraded += 1;
    }
    st.db.kv_set(KEY, "1")?;
    if upgraded > 0 {
        tracing::info!(upgraded, "重新提取了来源应用图标");
    }
    Ok(())
}

/// 删掉数据库里没有记录的文件。只动一小时前的文件，避免和正在写入的记录抢跑。
fn sweep(root: &Path, dir: &Path, referenced: &HashSet<String>) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    // 系统时钟离谱（早于 1970 + 1 小时）时减不动：这种情况下不删
    let Some(cutoff) = SystemTime::now().checked_sub(Duration::from_secs(3600)) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            removed += sweep(root, &path, referenced);
            continue;
        }
        if meta.modified().is_ok_and(|m| m > cutoff) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if !referenced.contains(&rel) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
