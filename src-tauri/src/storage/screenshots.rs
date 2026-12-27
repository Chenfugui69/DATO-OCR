//! 截图库表。

use std::collections::BTreeSet;

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, ToSql};
use serde::{Deserialize, Serialize};

use super::{fts_delete, fts_upsert, now_ms, tokenize};
use crate::error::{AppError, AppResult};

#[derive(Clone, Debug)]
pub struct NewShot {
    pub file_path: String,
    pub thumb_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub kind: String,
    pub source_app: Option<String>,
    pub has_annotations: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shot {
    pub id: i64,
    pub file_path: String,
    pub thumb_path: Option<String>,
    pub width: i64,
    pub height: i64,
    pub size_bytes: i64,
    pub kind: String,
    pub source_app: Option<String>,
    pub ocr_text: Option<String>,
    pub has_annotations: bool,
    pub favorite: bool,
    pub note: Option<String>,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShotQuery {
    pub keyword: Option<String>,
    pub favorite_only: bool,
    pub kind: Option<String>,
    /// `created_at:id`
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotPage {
    pub items: Vec<Shot>,
    pub next_cursor: Option<String>,
    pub total: i64,
}

const COLUMNS: &str =
    "id, file_path, thumb_path, width, height, size_bytes, kind, source_app, ocr_text,
    has_annotations, favorite, note, created_at";

fn map(row: &Row<'_>) -> rusqlite::Result<Shot> {
    Ok(Shot {
        id: row.get(0)?,
        file_path: row.get(1)?,
        thumb_path: row.get(2)?,
        width: row.get(3)?,
        height: row.get(4)?,
        size_bytes: row.get(5)?,
        kind: row.get(6)?,
        source_app: row.get(7)?,
        ocr_text: row.get(8)?,
        has_annotations: row.get(9)?,
        favorite: row.get(10)?,
        note: row.get(11)?,
        created_at: row.get(12)?,
    })
}

pub fn insert(conn: &Connection, shot: &NewShot) -> AppResult<i64> {
    conn.execute(
        "INSERT INTO screenshots(file_path, thumb_path, width, height, size_bytes, kind, source_app,
            has_annotations, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            shot.file_path,
            shot.thumb_path,
            shot.width,
            shot.height,
            shot.size_bytes as i64,
            shot.kind,
            shot.source_app,
            shot.has_annotations,
            now_ms()
        ],
    )?;
    let id = conn.last_insert_rowid();
    if let Some(app) = &shot.source_app {
        fts_upsert(conn, "screenshots_fts", id, app)?;
    }
    Ok(id)
}

/// 换掉一条的图，编号、收藏、备注、时间都不动。返回换下来、没有别处在用的文件；这一条已经没了返回 None。
/// 认出来的字清掉：图变了，留着的话打码盖住的字还搜得到
pub fn replace_image(
    conn: &mut Connection,
    id: i64,
    shot: &NewShot,
) -> AppResult<Option<Vec<String>>> {
    let tx = conn.transaction()?;
    let old: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT file_path, thumb_path FROM screenshots WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((file, thumb)) = old else {
        return Ok(None);
    };
    tx.execute(
        "UPDATE screenshots SET file_path = ?1, thumb_path = ?2, width = ?3, height = ?4, size_bytes = ?5,
            has_annotations = ?6, ocr_text = NULL
         WHERE id = ?7",
        params![
            shot.file_path,
            shot.thumb_path,
            shot.width,
            shot.height,
            shot.size_bytes as i64,
            shot.has_annotations,
            id
        ],
    )?;
    reindex(&tx, id)?;
    let unused = unused_files(&tx, std::iter::once(file).chain(thumb).collect())?;
    tx.commit()?;
    Ok(Some(unused))
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Shot> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM screenshots WHERE id = ?1"),
        [id],
        map,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("截图 {id}")))
}

pub fn query(conn: &Connection, q: &ShotQuery) -> AppResult<ShotPage> {
    let limit = q.limit.clamp(1, 500) as i64;
    let mut wheres: Vec<String> = Vec::new();
    let mut args: Vec<Box<dyn ToSql>> = Vec::new();

    if let Some(m) = q.keyword.as_deref().and_then(tokenize::match_query) {
        wheres
            .push("id IN (SELECT rowid FROM screenshots_fts WHERE screenshots_fts MATCH ?)".into());
        args.push(Box::new(m));
    }
    if q.favorite_only {
        wheres.push("favorite = 1".into());
    }
    if let Some(kind) = &q.kind {
        wheres.push("kind = ?".into());
        args.push(Box::new(kind.clone()));
    }
    let base_where = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM screenshots {base_where}"),
        params_from_iter(args.iter().map(|a| a.as_ref())),
        |r| r.get(0),
    )?;

    if let Some((t, id)) = q.cursor.as_deref().and_then(|c| {
        let (a, b) = c.split_once(':')?;
        Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?))
    }) {
        wheres.push("(created_at < ? OR (created_at = ? AND id < ?))".into());
        args.push(Box::new(t));
        args.push(Box::new(t));
        args.push(Box::new(id));
    }
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    let sql = format!(
        "SELECT {COLUMNS} FROM screenshots {where_sql} ORDER BY created_at DESC, id DESC LIMIT {}",
        limit + 1
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut items: Vec<Shot> = stmt
        .query_map(params_from_iter(args.iter().map(|a| a.as_ref())), map)?
        .collect::<Result<_, _>>()?;
    let next_cursor = if items.len() as i64 > limit {
        items.truncate(limit as usize);
        items.last().map(|s| format!("{}:{}", s.created_at, s.id))
    } else {
        None
    };
    Ok(ShotPage {
        items,
        next_cursor,
        total,
    })
}

/// 同一事务里删记录和搜索索引，返回实际删除的张数和提交后可清理的相对路径。
pub fn delete(conn: &mut Connection, ids: &[i64]) -> AppResult<(usize, Vec<String>)> {
    if ids.is_empty() {
        return Ok((0, Vec::new()));
    }
    let tx = conn.transaction()?;
    let mut removed = 0;
    let mut files = BTreeSet::new();
    {
        // 每次只绑定一个参数，批量清理不受 SQLite 变量个数上限影响。
        let mut stmt =
            tx.prepare("DELETE FROM screenshots WHERE id = ?1 RETURNING file_path, thumb_path")?;
        for &id in ids {
            let row: Option<(String, Option<String>)> = stmt
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let Some((file, thumb)) = row else { continue };
            fts_delete(&tx, "screenshots_fts", id)?;
            removed += 1;
            files.insert(file);
            files.extend(thumb);
        }
    }
    // 等整个批次的行都删完再核对，每个库最多查一次
    let files = unused_files(&tx, files)?;
    tx.commit()?;
    Ok((removed, files))
}

/// 删掉、换下来的文件里真能删的：只清理截图库自己的，识字历史、剪贴板、AI 对话还在用的留着
fn unused_files(conn: &Connection, mut files: BTreeSet<String>) -> AppResult<Vec<String>> {
    files.retain(|file| {
        file.starts_with("screenshots/")
            && !file.contains(['\\', ':'])
            && file.split('/').all(|part| !matches!(part, "" | "." | ".."))
    });
    for list in [
        referenced_files,
        super::ocr::referenced_files,
        super::clipboard::referenced_files,
        super::ai::referenced_files,
    ] {
        if files.is_empty() {
            break;
        }
        for path in list(conn)? {
            files.remove(&path);
        }
    }
    Ok(files.into_iter().collect())
}

pub fn set_favorite(conn: &Connection, id: i64, favorite: bool) -> AppResult<()> {
    conn.execute(
        "UPDATE screenshots SET favorite = ?1 WHERE id = ?2",
        params![favorite, id],
    )?;
    Ok(())
}

pub fn set_note(conn: &Connection, id: i64, note: Option<&str>) -> AppResult<()> {
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    conn.execute(
        "UPDATE screenshots SET note = ?1 WHERE id = ?2",
        params![note, id],
    )?;
    reindex(conn, id)
}

pub fn set_ocr_text(conn: &Connection, id: i64, text: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE screenshots SET ocr_text = ?1 WHERE id = ?2",
        params![text, id],
    )?;
    reindex(conn, id)
}

fn reindex(conn: &Connection, id: i64) -> AppResult<()> {
    let (ocr, note, app): (Option<String>, Option<String>, Option<String>) = conn.query_row(
        "SELECT ocr_text, note, source_app FROM screenshots WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let text = [ocr, note, app]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    fts_upsert(conn, "screenshots_fts", id, &text)
}

/// 截图的 (id, 原图, 缩略图)，升级缩略图用。
pub fn image_thumbs(conn: &Connection) -> AppResult<Vec<(i64, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, file_path, thumb_path FROM screenshots WHERE thumb_path IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn set_thumb(conn: &Connection, id: i64, thumb: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE screenshots SET thumb_path = ?1 WHERE id = ?2",
        params![thumb, id],
    )?;
    Ok(())
}

pub fn referenced_files(conn: &Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT file_path FROM screenshots UNION ALL SELECT thumb_path FROM screenshots WHERE thumb_path IS NOT NULL",
    )?;
    let files = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Db;

    fn new_shot(file: &str, thumb: Option<&str>) -> NewShot {
        NewShot {
            file_path: file.into(),
            thumb_path: thumb.map(String::from),
            width: 32,
            height: 24,
            size_bytes: 50,
            kind: "normal".into(),
            source_app: Some("Example".into()),
            has_annotations: false,
        }
    }

    fn shot(c: &Connection, file: &str, thumb: Option<&str>) -> AppResult<i64> {
        insert(c, &new_shot(file, thumb))
    }

    fn indexed(c: &Connection) -> AppResult<Vec<i64>> {
        let mut stmt = c.prepare("SELECT rowid FROM screenshots_fts ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// 识字历史用着 page.png，剪贴板用着 thumb.jpg
    fn use_elsewhere(c: &Connection, id: i64) -> AppResult<()> {
        c.execute(
            "INSERT INTO ocr_records(screenshot_id, image_path, engine, raw_blocks, plain_text, created_at)
             VALUES (?1, 'screenshots/page.png', 'test', '[]', 'page', 0)",
            [id],
        )?;
        c.execute(
            "INSERT INTO clipboard_items(type, thumb_path, hash, created_at, last_used_at)
             VALUES ('image', 'screenshots/thumb.jpg', 'abc', 0, 0)",
            [],
        )?;
        Ok(())
    }

    /// 拼图挪过再输出：更新原来那条。收藏、备注是用户的，不动；图变了，原来认出来的字不能再搜得到
    #[test]
    fn replacing_the_image_keeps_what_the_user_wrote() -> AppResult<()> {
        Db::open_in_memory()?.with(|c| {
            let id = shot(c, "screenshots/a.png", Some("screenshots/a.thumb.jpg"))?;
            set_favorite(c, id, true)?;
            set_note(c, id, Some("报销"))?;
            set_ocr_text(c, id, "13800000000")?;
            let find = |c: &Connection, what: &str| {
                query(c, &ShotQuery { keyword: Some(what.into()), ..Default::default() }).map(|p| p.items.len())
            };
            assert_eq!(find(c, "13800000000")?, 1);
            let before = get(c, id)?;

            let next = NewShot {
                width: 55,
                has_annotations: true,
                ..new_shot("screenshots/b.png", Some("screenshots/b.thumb.jpg"))
            };
            let old = replace_image(c, id, &next)?;
            assert_eq!(old.unwrap(), ["screenshots/a.png", "screenshots/a.thumb.jpg"]);
            let after = get(c, id)?;
            assert_eq!((after.file_path.as_str(), after.width), ("screenshots/b.png", 55));
            assert!(after.has_annotations && after.favorite);
            assert_eq!((after.note.as_deref(), after.created_at), (Some("报销"), before.created_at));
            assert!(after.ocr_text.is_none());
            assert_eq!((find(c, "13800000000")?, find(c, "报销")?), (0, 1));

            assert_eq!(delete(c, &[id])?.0, 1);
            assert!(replace_image(c, id, &next)?.is_none());
            assert_eq!(query(c, &ShotQuery::default())?.total, 0);
            Ok(())
        })
    }

    /// 换下来的图识字历史还要显示，不能跟着删
    #[test]
    fn replacing_the_image_keeps_files_used_elsewhere() -> AppResult<()> {
        Db::open_in_memory()?.with(|c| {
            let id = shot(c, "screenshots/page.png", Some("screenshots/thumb.jpg"))?;
            use_elsewhere(c, id)?;
            let next = new_shot("screenshots/b.png", None);
            assert_eq!(replace_image(c, id, &next)?, Some(vec![]));
            assert_eq!(get(c, id)?.file_path, "screenshots/b.png");
            assert_eq!(delete(c, &[id])?.1, ["screenshots/b.png"]);
            Ok(())
        })
    }

    #[test]
    fn delete_only_selected_rows_and_unreferenced_files() -> AppResult<()> {
        Db::open_in_memory()?.with(|c| {
            let a = shot(c, "screenshots/a.png", Some("screenshots/shared.jpg"))?;
            let b = shot(c, "screenshots/b.png", Some("screenshots/shared.jpg"))?;
            let keep = shot(c, "screenshots/b.png", None)?;
            assert_eq!(delete(c, &[])?, (0, vec![]));
            assert_eq!(delete(c, &[999])?, (0, vec![]));
            assert_eq!(indexed(c)?, [a, b, keep]);

            let (count, files) = delete(c, &[b, a, b, 999])?;
            assert_eq!(count, 2);
            assert_eq!(files, ["screenshots/a.png", "screenshots/shared.jpg"]);
            assert_eq!(query(c, &ShotQuery::default())?.total, 1);
            assert_eq!(indexed(c)?, [keep]);
            assert_eq!(delete(c, &[a, b])?, (0, vec![]));
            assert_eq!(delete(c, &[keep])?.1, ["screenshots/b.png"]);
            Ok(())
        })
    }

    #[test]
    fn delete_preserves_shared_history_and_ignores_paths_outside_library() -> AppResult<()> {
        Db::open_in_memory()?.with(|c| {
            let id = shot(c, "screenshots/page.png", Some("screenshots/thumb.jpg"))?;
            let bad = shot(c, "ocr/own.png", Some("screenshots/../ocr/other.png"))?;
            use_elsewhere(c, id)?;
            assert_eq!(delete(c, &[id, bad])?, (2, vec![]));
            let linked: Option<i64> =
                c.query_row("SELECT screenshot_id FROM ocr_records", [], |r| r.get(0))?;
            assert_eq!(linked, None);
            Ok(())
        })
    }

    #[test]
    fn delete_rolls_back_rows_and_search_index_on_failure() -> AppResult<()> {
        Db::open_in_memory()?.with(|c| {
            let a = shot(c, "screenshots/a.png", None)?;
            let b = shot(c, "screenshots/b.png", None)?;
            c.execute_batch(
                "CREATE TEMP TRIGGER fail_second BEFORE DELETE ON screenshots
                 WHEN OLD.file_path = 'screenshots/b.png' BEGIN SELECT RAISE(ABORT, 'stop'); END;",
            )?;
            assert!(delete(c, &[a, b]).is_err());
            assert_eq!(query(c, &ShotQuery::default())?.total, 2);
            assert_eq!(indexed(c)?, [a, b]);
            Ok(())
        })
    }
}
