//! 剪贴板历史表（规格 05 §2）。

use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row, ToSql};
use serde::{Deserialize, Serialize};

use super::{fts_delete, fts_upsert, now_ms, tokenize};
use crate::error::{AppError, AppResult};

/// 去重回看的条数（规格 05 §1.3）
const DEDUP_WINDOW: i64 = 200;

#[derive(Clone, Debug, Default)]
pub struct NewClip {
    pub kind: String,
    pub content_text: Option<String>,
    pub content_html: Option<String>,
    pub content_rtf: Option<String>,
    pub file_path: Option<String>,
    pub thumb_path: Option<String>,
    pub files: Vec<String>,
    pub preview: Option<String>,
    pub hash: String,
    pub char_count: Option<i64>,
    pub size_bytes: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub source_app: Option<String>,
    pub source_app_path: Option<String>,
    pub source_icon: Option<String>,
    pub truncated: bool,
    /// 从别的设备同步来的：记录的全局 ID 和来源设备（本机复制的两个都是 None）
    pub sync_id: Option<String>,
    pub device_id: Option<String>,
    /// 验证码（type = otp）所在的短信原文
    pub origin_text: Option<String>,
    /// 来自哪种设备（iphone / mac / pc …，见迁移 004）
    pub device_kind: Option<String>,
    /// 密码管理器标了"别记录"、设置是"隐藏保护"：记下但打码、不同步、不进全文索引（见迁移 007）
    pub concealed: bool,
    /// 什么时候复制的（毫秒）；None = 现在
    pub at: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipItem {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub preview: Option<String>,
    pub has_html: bool,
    pub file_path: Option<String>,
    pub thumb_path: Option<String>,
    pub files: Vec<String>,
    pub char_count: Option<i64>,
    pub size_bytes: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub source_app: Option<String>,
    pub source_icon: Option<String>,
    pub truncated: bool,
    /// 从别的设备同步来的
    pub remote: bool,
    pub pinned: bool,
    pub favorite: bool,
    pub note: Option<String>,
    pub group_id: Option<i64>,
    pub created_at: i64,
    pub last_used_at: i64,
    /// 验证码所在的短信原文（只有 type = otp 的有）
    pub origin_text: Option<String>,
    /// 来自哪种设备：iphone | ipad | android | mac | macbook | pc | laptop | apple
    pub device_kind: Option<String>,
    /// 隐藏内容（密码管理器复制的）：界面上打码显示
    pub concealed: bool,
    /// 常用片段（不在历史里，见迁移 007）
    pub snippet: bool,
    /// 片段的标题
    pub snippet_title: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipDetail {
    #[serde(flatten)]
    pub item: ClipItem,
    pub content_text: Option<String>,
    pub content_html: Option<String>,
    pub content_rtf: Option<String>,
    pub source_app_path: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClipQuery {
    pub keyword: Option<String>,
    pub kinds: Vec<String>,
    pub pinned_only: bool,
    pub favorite_only: bool,
    pub group_id: Option<i64>,
    /// 只要从这个应用复制来的（`source_app`，筛选面板的"应用"一节）
    pub app: Option<String>,
    /// 最后使用时间在 [since, until) 里（毫秒；筛选面板的"日期"一节，起止按本地日历算好了传过来）
    pub since: Option<i64>,
    pub until: Option<i64>,
    /// 上一页最后一条的游标，`pinned:last_used_at:id`
    pub cursor: Option<String>,
    pub limit: u32,
    /// 只要常用片段（按用户排的顺序，一次给全，不分页）。不给 = 只要历史，片段不混进来
    pub snippets: bool,
    /// 隐藏内容（密码管理器复制的）也要。默认不要：MCP、智能推荐、手机网页这些后台调用方
    /// 都走这个查询，不给的话它们天然拿不到；只有面板、主窗口的列表（前端 ipc 里）显式要
    pub include_concealed: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipPage {
    pub items: Vec<ClipItem>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipStats {
    pub total: i64,
    pub pinned: i64,
    pub favorite: i64,
    /// 常用片段有几条（不算在 total 里）
    pub snippets: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSourceApp {
    pub name: String,
    pub icon: Option<String>,
    pub count: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipGroup {
    pub id: i64,
    pub name: String,
    pub color: Option<String>,
    pub count: i64,
}

const ITEM_COLUMNS: &str =
    "id, type, preview, content_html IS NOT NULL, file_path, thumb_path, file_list,
    char_count, size_bytes, width, height, source_app, source_icon, truncated, pinned, favorite,
    note, group_id, created_at, last_used_at, device_id IS NOT NULL, origin_text, device_kind,
    concealed, snippet, snippet_title";

fn map_item(row: &Row<'_>) -> rusqlite::Result<ClipItem> {
    let files: Option<String> = row.get(6)?;
    Ok(ClipItem {
        id: row.get(0)?,
        kind: row.get(1)?,
        preview: row.get(2)?,
        has_html: row.get(3)?,
        file_path: row.get(4)?,
        thumb_path: row.get(5)?,
        files: files
            .and_then(|f| serde_json::from_str(&f).ok())
            .unwrap_or_default(),
        char_count: row.get(7)?,
        size_bytes: row.get(8)?,
        width: row.get(9)?,
        height: row.get(10)?,
        source_app: row.get(11)?,
        source_icon: row.get(12)?,
        truncated: row.get(13)?,
        remote: row.get(20)?,
        pinned: row.get(14)?,
        favorite: row.get(15)?,
        note: row.get(16)?,
        group_id: row.get(17)?,
        created_at: row.get(18)?,
        last_used_at: row.get(19)?,
        origin_text: row.get(21)?,
        device_kind: row.get(22)?,
        concealed: row.get(23)?,
        snippet: row.get(24)?,
        snippet_title: row.get(25)?,
    })
}

fn search_text(item: &NewClip) -> String {
    let mut text = String::new();
    if let Some(t) = &item.content_text {
        text.push_str(t);
    }
    for f in &item.files {
        text.push(' ');
        text.push_str(f.rsplit(['\\', '/']).next().unwrap_or(f));
    }
    if let Some(app) = &item.source_app {
        text.push(' ');
        text.push_str(app);
    }
    if let Some(origin) = &item.origin_text {
        text.push(' ');
        text.push_str(origin);
    }
    text
}

/// 最近 200 条里找相同哈希。
///
/// 旧写法先按 last_used_at 取最近 200 条再筛 hash，SQLite 只能全表扫描再临时排序，
/// 每次复制都要扫一遍整张表。现在分两步、都走索引：
/// 1. 按 idx_clip_hash 取这个哈希最近用过的一条（同一哈希通常只有一两行）；
/// 2. 用 idx_clip_order（pinned IN (0,1) + last_used_at 范围）数比它更新的有几条，
///    不到 200 条就说明它在最近 200 条里。子查询带 LIMIT，最多数 200 行。
pub fn find_duplicate(conn: &Connection, hash: &str) -> AppResult<Option<i64>> {
    let newest: Option<(i64, i64)> = conn
        .query_row(
            // 片段不参与去重：复制了和片段一样的字照样记一条历史，片段本身不冒泡、不被历史"认领"
            "SELECT id, last_used_at FROM clipboard_items WHERE hash = ?1 AND snippet = 0
             ORDER BY last_used_at DESC, id DESC LIMIT 1",
            [hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, used_at)) = newest else {
        return Ok(None);
    };
    let newer: i64 = conn.query_row(
        "SELECT COUNT(*) FROM (SELECT 1 FROM clipboard_items
           WHERE pinned IN (0, 1) AND last_used_at > ?1 LIMIT ?2)",
        params![used_at, DEDUP_WINDOW],
        |r| r.get(0),
    )?;
    Ok((newer < DEDUP_WINDOW).then_some(id))
}

/// 已有记录"冒泡"到最前：只改 last_used_at，不动 created_at。
pub fn touch(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET last_used_at = ?1 WHERE id = ?2",
        params![now_ms(), id],
    )?;
    Ok(())
}

/// 同上，但这次复制发生在 `at`：已经比它新的不动
pub fn touch_at(conn: &Connection, id: i64, at: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET last_used_at = MAX(last_used_at, ?1) WHERE id = ?2",
        params![at, id],
    )?;
    Ok(())
}

/// 文件列表在库里的写法
fn file_list(files: &[String]) -> Option<String> {
    (!files.is_empty()).then(|| serde_json::to_string(files).unwrap_or_default())
}

pub fn insert(conn: &mut Connection, item: &NewClip) -> AppResult<i64> {
    let tx = conn.transaction()?;
    let id = insert_row(&tx, item)?;
    tx.commit()?;
    Ok(id)
}

/// 插一行并写全文索引（隐藏内容不写索引：搜不到，也不在索引文件里留下密码的分词）
fn insert_row(tx: &Connection, item: &NewClip) -> AppResult<i64> {
    let now = item.at.unwrap_or_else(now_ms);
    tx.execute(
        "INSERT INTO clipboard_items (type, content_text, content_html, content_rtf, file_path, thumb_path,
            file_list, preview, hash, char_count, size_bytes, width, height, source_app, source_app_path,
            source_icon, truncated, created_at, last_used_at, sync_id, device_id, sync_state, origin_text, device_kind,
            concealed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?18,
            ?19, ?20, ?21, ?22, ?23, ?24)",
        params![
            item.kind,
            item.content_text,
            item.content_html,
            item.content_rtf,
            item.file_path,
            item.thumb_path,
            file_list(&item.files),
            item.preview,
            item.hash,
            item.char_count,
            item.size_bytes,
            item.width,
            item.height,
            item.source_app,
            item.source_app_path,
            item.source_icon,
            item.truncated,
            now,
            item.sync_id,
            item.device_id,
            // 2 = 已同步（收到的）；本机的是 0
            if item.device_id.is_some() { 2 } else { 0 },
            item.origin_text,
            item.device_kind,
            item.concealed,
        ],
    )?;
    let id = tx.last_insert_rowid();
    if !item.concealed {
        fts_upsert(tx, "clipboard_fts", id, &search_text(item))?;
    }
    Ok(id)
}

/// 一条已有记录改成隐藏内容（去重命中了：密码管理器又复制了一遍之前普通复制过的同一段字）。
/// 全文索引里那份也删掉
pub fn mark_concealed(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET concealed = 1 WHERE id = ?1 AND snippet = 0",
        [id],
    )?;
    fts_delete(conn, "clipboard_fts", id)?;
    Ok(())
}

/// 是不是隐藏内容（同步、MCP 读取前问一下；找不到的当不是）
pub fn is_concealed(conn: &Connection, id: i64) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT concealed FROM clipboard_items WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// 最近用过的时间早于 `before`（毫秒）的隐藏内容。置顶、收藏的不算：用户特意留下的。
/// 按最近用过算而不是首次复制：同一个密码过一会儿又复制了一次，从那次重新计时
pub fn expired_concealed_ids(conn: &Connection, before: i64) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM clipboard_items
         WHERE concealed = 1 AND pinned = 0 AND favorite = 0 AND last_used_at < ?1",
    )?;
    let ids = stmt
        .query_map([before], |r| r.get::<_, i64>(0))?
        .flatten()
        .collect();
    Ok(ids)
}

/// 按库里现在的内容重建一条的全文索引（备注、片段标题改了之后）。隐藏内容不建
fn reindex(conn: &Connection, id: i64) -> AppResult<()> {
    // 正文、文件列表、来源应用、短信原文、备注、片段标题（都可能是空的），是不是隐藏内容
    type IndexRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        bool,
    );
    let row: Option<IndexRow> = conn
        .query_row(
            "SELECT content_text, file_list, source_app, origin_text, note, snippet_title, concealed
             FROM clipboard_items WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((text, files, app, origin, note, title, concealed)) = row else {
        return Ok(());
    };
    if concealed {
        return fts_delete(conn, "clipboard_fts", id);
    }
    // 正文部分和入库时一样用 search_text 拼，免得重建后丢掉验证码的短信原文（origin_text），
    // 或文件名的切法和入库时不一致
    let mut all = search_text(&NewClip {
        content_text: text,
        files: files
            .and_then(|f| serde_json::from_str(&f).ok())
            .unwrap_or_default(),
        source_app: app,
        origin_text: origin,
        ..Default::default()
    });
    for extra in [note, title].into_iter().flatten() {
        all.push(' ');
        all.push_str(&extra);
    }
    fts_upsert(conn, "clipboard_fts", id, &all)
}

// ───────────────────────── 常用片段 ─────────────────────────

/// 新建一条片段（`item` 是按文字分好类的内容），排在最后。返回 ID
pub fn insert_snippet(conn: &mut Connection, item: &NewClip, title: &str) -> AppResult<i64> {
    let tx = conn.transaction()?;
    let plain = NewClip {
        concealed: false,
        ..item.clone()
    };
    let id = insert_row(&tx, &plain)?;
    tx.execute(
        "UPDATE clipboard_items SET snippet = 1, snippet_title = ?1,
            snippet_order = (SELECT COALESCE(MAX(snippet_order), 0) + 1 FROM clipboard_items WHERE snippet = 1)
         WHERE id = ?2",
        params![title, id],
    )?;
    reindex(&tx, id)?;
    tx.commit()?;
    Ok(id)
}

/// 改一条片段的标题和内容（`item` 是按新内容分好类的）
pub fn update_snippet(conn: &mut Connection, id: i64, item: &NewClip, title: &str) -> AppResult<()> {
    let tx = conn.transaction()?;
    let n = tx.execute(
        "UPDATE clipboard_items SET type = ?1, content_text = ?2, preview = ?3, hash = ?4,
            char_count = ?5, size_bytes = ?6, truncated = ?7, snippet_title = ?8
         WHERE id = ?9 AND snippet = 1",
        params![
            item.kind,
            item.content_text,
            item.preview,
            item.hash,
            item.char_count,
            item.size_bytes,
            item.truncated,
            title,
            id
        ],
    )?;
    if n == 0 {
        return Err(AppError::NotFound(format!("片段 {id}")));
    }
    reindex(&tx, id)?;
    tx.commit()?;
    Ok(())
}

/// 片段按 `ids` 的顺序重新排（没列进来的排在后面，相对顺序不变）
pub fn reorder_snippets(conn: &mut Connection, ids: &[i64]) -> AppResult<()> {
    let tx = conn.transaction()?;
    let rest: Vec<i64> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM clipboard_items WHERE snippet = 1 ORDER BY snippet_order, id",
        )?;
        let all: Vec<i64> = stmt.query_map([], |r| r.get(0))?.flatten().collect();
        all.into_iter().filter(|id| !ids.contains(id)).collect()
    };
    for (n, id) in ids.iter().chain(rest.iter()).enumerate() {
        tx.execute(
            "UPDATE clipboard_items SET snippet_order = ?1 WHERE id = ?2 AND snippet = 1",
            params![n as i64 + 1, id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 最近用过的一条（不管是不是置顶）：(id, 类型)
pub fn latest_kind(conn: &Connection) -> AppResult<Option<(i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT id, type FROM clipboard_items ORDER BY last_used_at DESC, id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub fn get_item(conn: &Connection, id: i64) -> AppResult<ClipItem> {
    conn.query_row(
        &format!("SELECT {ITEM_COLUMNS} FROM clipboard_items WHERE id = ?1"),
        [id],
        map_item,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("剪贴板记录 {id}")))
}

pub fn get_detail(conn: &Connection, id: i64) -> AppResult<ClipDetail> {
    let item = get_item(conn, id)?;
    let (content_text, content_html, content_rtf, source_app_path) = conn.query_row(
        "SELECT content_text, content_html, content_rtf, source_app_path FROM clipboard_items WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(ClipDetail {
        item,
        content_text,
        content_html,
        content_rtf,
        source_app_path,
    })
}

pub fn query(conn: &Connection, q: &ClipQuery) -> AppResult<ClipPage> {
    let limit = q.limit.clamp(1, 200) as i64;
    let mut wheres: Vec<String> = Vec::new();
    let mut args: Vec<Box<dyn ToSql>> = Vec::new();

    if let Some(m) = q.keyword.as_deref().and_then(tokenize::match_query) {
        wheres.push("id IN (SELECT rowid FROM clipboard_fts WHERE clipboard_fts MATCH ?)".into());
        args.push(Box::new(m));
    }
    if q.snippets {
        return query_snippets(conn, wheres, args);
    }
    wheres.push("snippet = 0".into());
    if !q.include_concealed {
        wheres.push("concealed = 0".into());
    }
    if !q.kinds.is_empty() {
        let marks = vec!["?"; q.kinds.len()].join(",");
        wheres.push(format!("type IN ({marks})"));
        for k in &q.kinds {
            args.push(Box::new(k.clone()));
        }
    }
    if q.pinned_only {
        wheres.push("pinned = 1".into());
    }
    if q.favorite_only {
        wheres.push("favorite = 1".into());
    }
    if let Some(g) = q.group_id {
        wheres.push("group_id = ?".into());
        args.push(Box::new(g));
    }
    if let Some(app) = q.app.as_deref().filter(|a| !a.is_empty()) {
        wheres.push("source_app = ?".into());
        args.push(Box::new(app.to_owned()));
    }
    if let Some(since) = q.since {
        wheres.push("last_used_at >= ?".into());
        args.push(Box::new(since));
    }
    if let Some(until) = q.until {
        wheres.push("last_used_at < ?".into());
        args.push(Box::new(until));
    }
    if let Some(cursor) = q.cursor.as_deref().and_then(parse_cursor) {
        let (p, t, id) = cursor;
        wheres.push(
            "(pinned < ? OR (pinned = ? AND (last_used_at < ? OR (last_used_at = ? AND id < ?))))"
                .into(),
        );
        args.push(Box::new(p));
        args.push(Box::new(p));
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
        "SELECT {ITEM_COLUMNS} FROM clipboard_items {where_sql}
         ORDER BY pinned DESC, last_used_at DESC, id DESC LIMIT {}",
        limit + 1
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut items: Vec<ClipItem> = stmt
        .query_map(params_from_iter(args.iter().map(|a| a.as_ref())), map_item)?
        .collect::<Result<_, _>>()?;

    let next_cursor = if items.len() as i64 > limit {
        items.truncate(limit as usize);
        items
            .last()
            .map(|it| format!("{}:{}:{}", it.pinned as i64, it.last_used_at, it.id))
    } else {
        None
    };
    Ok(ClipPage { items, next_cursor })
}

/// 片段一次全给（几十条的量），按用户排的顺序；只认关键词，类型 / 置顶 / 分组这些历史的筛选不管
fn query_snippets(
    conn: &Connection,
    mut wheres: Vec<String>,
    args: Vec<Box<dyn ToSql>>,
) -> AppResult<ClipPage> {
    wheres.push("snippet = 1".into());
    let sql = format!(
        "SELECT {ITEM_COLUMNS} FROM clipboard_items WHERE {}
         ORDER BY snippet_order, id LIMIT 1000",
        wheres.join(" AND ")
    );
    let mut stmt = conn.prepare(&sql)?;
    let items: Vec<ClipItem> = stmt
        .query_map(params_from_iter(args.iter().map(|a| a.as_ref())), map_item)?
        .collect::<Result<_, _>>()?;
    Ok(ClipPage {
        items,
        next_cursor: None,
    })
}

fn parse_cursor(s: &str) -> Option<(i64, i64, i64)> {
    let mut parts = s.split(':').map(|p| p.parse::<i64>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

pub fn stats(conn: &Connection) -> AppResult<ClipStats> {
    // 拆成三个子查询：总数走最小的覆盖索引，置顶走 idx_clip_order，收藏走 idx_clip_fav 部分索引，
    // 不必把整张表（含正文、HTML）读一遍
    // 片段数走 idx_clip_snippet 部分索引；总数照旧数整张表再减掉片段（加 WHERE snippet = 0 就用不上覆盖索引了）
    Ok(conn.query_row(
        "SELECT (SELECT COUNT(*) FROM clipboard_items),
                (SELECT COUNT(*) FROM clipboard_items WHERE pinned = 1),
                (SELECT COUNT(*) FROM clipboard_items WHERE favorite = 1),
                (SELECT COUNT(*) FROM clipboard_items WHERE snippet = 1)",
        [],
        |r| {
            let snippets: i64 = r.get(3)?;
            Ok(ClipStats {
                total: r.get::<_, i64>(0)? - snippets,
                pinned: r.get(1)?,
                favorite: r.get(2)?,
                snippets,
            })
        },
    )?)
}

/// 删除记录，返回需要一并删掉的文件（相对路径）。
pub fn delete(conn: &mut Connection, ids: &[i64]) -> AppResult<Vec<String>> {
    let tx = conn.transaction()?;
    let mut files = Vec::new();
    for id in ids {
        let row: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT file_path, thumb_path FROM clipboard_items WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((f, t)) = row {
            files.extend(f);
            files.extend(t);
        }
        tx.execute("DELETE FROM clipboard_items WHERE id = ?1", [id])?;
        fts_delete(&tx, "clipboard_fts", *id)?;
    }
    tx.commit()?;
    Ok(files)
}

pub fn set_flag(conn: &Connection, id: i64, column: &str, value: bool) -> AppResult<()> {
    let column = match column {
        "pinned" => "pinned",
        "favorite" => "favorite",
        other => return Err(AppError::msg(format!("未知字段 {other}"))),
    };
    conn.execute(
        &format!("UPDATE clipboard_items SET {column} = ?1 WHERE id = ?2"),
        params![value, id],
    )?;
    Ok(())
}

pub fn set_note(conn: &Connection, id: i64, note: Option<&str>) -> AppResult<()> {
    let note = note.map(str::trim).filter(|n| !n.is_empty());
    conn.execute(
        "UPDATE clipboard_items SET note = ?1 WHERE id = ?2",
        params![note, id],
    )?;
    // 备注也要能搜到：重建这一条的索引（隐藏内容照旧不建）
    reindex(conn, id)
}

pub fn set_group(conn: &Connection, ids: &[i64], group: Option<i64>) -> AppResult<()> {
    for id in ids {
        conn.execute(
            "UPDATE clipboard_items SET group_id = ?1 WHERE id = ?2",
            params![group, id],
        )?;
    }
    Ok(())
}

/// 历史里出现过的来源应用（筛选面板的"应用"一节），最近用过的在前；图标取这个应用最近一条记下的
pub fn source_apps(conn: &Connection, limit: u32) -> AppResult<Vec<ClipSourceApp>> {
    // SQLite 里和 MAX() 一起选的普通列，取的就是 MAX 那一行的值
    let mut stmt = conn.prepare(
        "SELECT source_app, source_icon, COUNT(*), MAX(last_used_at) FROM clipboard_items
         WHERE source_app IS NOT NULL AND source_app != ''
         GROUP BY source_app ORDER BY MAX(last_used_at) DESC LIMIT ?1",
    )?;
    let apps = stmt
        .query_map([limit], |r| {
            Ok(ClipSourceApp {
                name: r.get(0)?,
                icon: r.get(1)?,
                count: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(apps)
}

pub fn list_groups(conn: &Connection) -> AppResult<Vec<ClipGroup>> {
    let mut stmt = conn.prepare(
        "SELECT g.id, g.name, g.color, (SELECT COUNT(*) FROM clipboard_items i WHERE i.group_id = g.id)
         FROM clipboard_groups g ORDER BY g.sort_order, g.id",
    )?;
    let groups = stmt
        .query_map([], |r| {
            Ok(ClipGroup {
                id: r.get(0)?,
                name: r.get(1)?,
                color: r.get(2)?,
                count: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(groups)
}

pub fn create_group(conn: &Connection, name: &str, color: Option<&str>) -> AppResult<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::msg("分组名不能为空"));
    }
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM clipboard_groups WHERE name = ?1)",
        [name],
        |r| r.get(0),
    )?;
    if exists {
        return Err(AppError::msg("已经有同名的分组了"));
    }
    conn.execute(
        "INSERT INTO clipboard_groups(name, color, sort_order, created_at)
         VALUES (?1, ?2, (SELECT COALESCE(MAX(sort_order), 0) + 1 FROM clipboard_groups), ?3)",
        params![name, color, now_ms()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn set_group_color(conn: &Connection, id: i64, color: Option<&str>) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_groups SET color = ?1 WHERE id = ?2",
        params![color, id],
    )?;
    Ok(())
}

pub fn rename_group(conn: &Connection, id: i64, name: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_groups SET name = ?1 WHERE id = ?2",
        params![name.trim(), id],
    )?;
    Ok(())
}

pub fn delete_group(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute("DELETE FROM clipboard_groups WHERE id = ?1", [id])?;
    Ok(())
}

/// 清理候选：`scope` 为 all / unpinned。永不删除置顶、收藏、有备注、已分组的条目
/// （"all" 也一样遵守，除非显式 force）。
pub fn ids_for_clear(conn: &Connection, scope: &str) -> AppResult<Vec<i64>> {
    // 片段不算历史：清空历史（哪怕"全部清空"）也不动它们，要删在片段里删
    let sql = match scope {
        "everything" => "SELECT id FROM clipboard_items WHERE snippet = 0",
        _ => {
            "SELECT id FROM clipboard_items
              WHERE pinned = 0 AND favorite = 0 AND note IS NULL AND group_id IS NULL AND snippet = 0"
        }
    };
    let mut stmt = conn.prepare(sql)?;
    let ids = stmt
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// 保留策略（默认关闭）：超出天数或条数的普通条目。
pub fn ids_for_retention(conn: &Connection, days: u32, max_items: u32) -> AppResult<Vec<i64>> {
    // 片段长期保留，不受天数 / 条数影响
    let protected = "pinned = 0 AND favorite = 0 AND note IS NULL AND group_id IS NULL AND snippet = 0";
    let mut ids: Vec<i64> = Vec::new();
    if days > 0 {
        let cutoff = now_ms() - i64::from(days) * 86_400_000;
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM clipboard_items WHERE {protected} AND last_used_at < ?1"
        ))?;
        ids.extend(stmt.query_map([cutoff], |r| r.get::<_, i64>(0))?.flatten());
    }
    if max_items > 0 {
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM clipboard_items WHERE {protected}
             ORDER BY last_used_at DESC LIMIT -1 OFFSET ?1"
        ))?;
        ids.extend(
            stmt.query_map([i64::from(max_items)], |r| r.get::<_, i64>(0))?
                .flatten(),
        );
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// 收到时间早于 `before`（毫秒）的验证码。置顶、收藏的不算：用户特意留下的。
pub fn expired_otp_ids(conn: &Connection, before: i64) -> AppResult<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM clipboard_items
         WHERE type = 'otp' AND pinned = 0 AND favorite = 0 AND created_at < ?1",
    )?;
    let ids = stmt
        .query_map([before], |r| r.get::<_, i64>(0))?
        .flatten()
        .collect();
    Ok(ids)
}

/// 数据库里引用到的全部文件（用于孤儿文件清理）。
/// 按全局 ID 找记录（收到同步记录时去重）。
pub fn find_by_sync_id(conn: &Connection, sync_id: &str) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT id FROM clipboard_items WHERE sync_id = ?1",
            [sync_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// 发给别的设备要用到的字段。
#[derive(Clone, Debug)]
pub struct SyncSource {
    pub sync_id: Option<String>,
    pub device_id: Option<String>,
    pub kind: String,
    pub text: Option<String>,
    pub file_path: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub source_app: Option<String>,
    pub created_at: i64,
    pub origin_text: Option<String>,
    pub device_kind: Option<String>,
}

pub fn sync_source(conn: &Connection, id: i64) -> AppResult<SyncSource> {
    conn.query_row(
        "SELECT sync_id, device_id, type, content_text, file_path, width, height, source_app, created_at,
                origin_text, device_kind
         FROM clipboard_items WHERE id = ?1",
        [id],
        |r| {
            Ok(SyncSource {
                sync_id: r.get(0)?,
                device_id: r.get(1)?,
                kind: r.get(2)?,
                text: r.get(3)?,
                file_path: r.get(4)?,
                width: r.get(5)?,
                height: r.get(6)?,
                source_app: r.get(7)?,
                created_at: r.get(8)?,
                origin_text: r.get(9)?,
                device_kind: r.get(10)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("剪贴板记录 {id}")))
}

/// 第一次发出去时给本机的记录分配全局 ID。
pub fn set_sync_id(conn: &Connection, id: i64, sync_id: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET sync_id = ?1, sync_state = 2 WHERE id = ?2 AND sync_id IS NULL",
        params![sync_id, id],
    )?;
    Ok(())
}

/// 图片条目的 (id, 原图, 缩略图)，升级缩略图用。
pub fn image_thumbs(conn: &Connection) -> AppResult<Vec<(i64, String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, file_path, thumb_path FROM clipboard_items
         WHERE type = 'image' AND file_path IS NOT NULL AND thumb_path IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn set_thumb(conn: &Connection, id: i64, thumb: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET thumb_path = ?1 WHERE id = ?2",
        params![thumb, id],
    )?;
    Ok(())
}

/// 单个图片文件的预览及原始尺寸一起更新，不改变文件列表和粘贴格式。
/// `seen` 是出预览之前看到的那条：这期间预览又换过、变成隐藏内容、删掉了的都不写，返回 false ——
/// 调用的人据此决定删哪个文件，写没写进去必须准
pub fn set_file_preview(
    conn: &Connection,
    seen: &ClipItem,
    path: Option<&str>,
    bytes: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
) -> AppResult<bool> {
    let n = conn.execute(
        "UPDATE clipboard_items SET thumb_path = ?1, size_bytes = ?2, width = ?3, height = ?4
         WHERE id = ?5 AND type = 'files' AND concealed = 0 AND thumb_path IS ?6 AND file_list IS ?7",
        params![path, bytes, width, height, seen.id, seen.thumb_path, file_list(&seen.files)],
    )?;
    Ok(n == 1)
}

/// 先按文件记下的一条，后来读出来是一张图（见 `clipboard::preview_jobs`）：就地换成图片记录，编号、顺序、
/// 置顶、备注、分组都不动。和上面一样，中间变过就不换，返回 false
pub fn files_to_image(conn: &mut Connection, seen: &ClipItem, image: &NewClip) -> AppResult<bool> {
    let tx = conn.transaction()?;
    let n = tx.execute(
        "UPDATE clipboard_items SET type = ?1, file_path = ?2, thumb_path = ?3, hash = ?4, size_bytes = ?5,
            width = ?6, height = ?7, file_list = NULL, content_text = NULL, preview = NULL, char_count = NULL
         WHERE id = ?8 AND type = 'files' AND concealed = 0 AND thumb_path IS ?9 AND file_list IS ?10",
        params![
            image.kind,
            image.file_path,
            image.thumb_path,
            image.hash,
            image.size_bytes,
            image.width,
            image.height,
            seen.id,
            seen.thumb_path,
            file_list(&seen.files),
        ],
    )?;
    if n == 1 {
        reindex(&tx, seen.id)?;
    }
    tx.commit()?;
    Ok(n == 1)
}

/// 还指着旧版（48 / 64 / 96 像素、文件名不带 -hd）来源图标的记录：(exe 路径, 图标)，每个图标一行。
pub fn legacy_icons(conn: &Connection) -> AppResult<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT MIN(source_app_path), source_icon FROM clipboard_items
         WHERE source_icon IS NOT NULL AND source_app_path IS NOT NULL
           AND source_icon NOT LIKE '%-hd.png'
         GROUP BY source_icon",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// 这个来源图标是哪个应用的（卡片标题栏按应用配色用）。
pub fn app_path_of_icon(conn: &Connection, icon: &str) -> AppResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT source_app_path FROM clipboard_items
             WHERE source_icon = ?1 AND source_app_path IS NOT NULL LIMIT 1",
            [icon],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn replace_icon(conn: &Connection, old: &str, new: &str) -> AppResult<()> {
    conn.execute(
        "UPDATE clipboard_items SET source_icon = ?1 WHERE source_icon = ?2",
        params![new, old],
    )?;
    Ok(())
}

pub fn referenced_files(conn: &Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT file_path FROM clipboard_items WHERE file_path IS NOT NULL
         UNION ALL SELECT thumb_path FROM clipboard_items WHERE thumb_path IS NOT NULL",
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

    fn text_clip(text: &str) -> NewClip {
        NewClip {
            kind: "text".into(),
            content_text: Some(text.into()),
            preview: Some(text.into()),
            hash: format!("h-{text}"),
            ..Default::default()
        }
    }

    #[test]
    fn file_thumbnail_keeps_file_payload_and_respects_concealment() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let files = vec![r"C:\Temp\微信图片.jpg".to_string()];
            let item = NewClip {
                kind: "files".into(),
                files: files.clone(),
                hash: "image-file".into(),
                ..Default::default()
            };
            let id = insert(c, &item)?;
            for thumb in ["old.jpg", "new.jpg"] {
                let seen = get_item(c, id)?;
                assert!(set_file_preview(c, &seen, Some(thumb), Some(45), Some(4), Some(7))?);
                // 拿着旧样子的人晚到了：不写
                assert!(!set_file_preview(c, &seen, Some("late.jpg"), None, None, None)?);
                let saved = get_item(c, id)?;
                assert_eq!(saved.kind, "files");
                assert_eq!(saved.files, files);
                assert!(saved.file_path.is_none());
                assert_eq!(saved.thumb_path.as_deref(), Some(thumb));
                assert_eq!((saved.width, saved.height), (Some(4), Some(7)));
            }
            let hidden = insert(c, &NewClip {
                concealed: true,
                hash: "hidden".into(),
                ..item
            })?;
            let seen = get_item(c, hidden)?;
            assert!(!set_file_preview(c, &seen, Some("private.jpg"), None, None, None)?);
            assert!(get_item(c, hidden)?.thumb_path.is_none());
            Ok(())
        })
        .unwrap();
    }

    /// 先按文件记、后来读出是一张图：同一条就地换，置顶备注都在，文件名搜不到了；中间变过的不换
    #[test]
    fn a_files_item_becomes_an_image_in_place() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let files = NewClip {
                kind: "files".into(),
                files: vec!["/tmp/chatpic.jpg".into()],
                content_text: Some("/tmp/chatpic.jpg".into()),
                preview: Some("chatpic.jpg".into()),
                hash: "path".into(),
                char_count: Some(1),
                source_app: Some("微信".into()),
                ..Default::default()
            };
            let id = insert(c, &files)?;
            set_flag(c, id, "pinned", true)?;
            set_note(c, id, Some("合影"))?;
            let seen = get_item(c, id)?;
            let image = NewClip {
                kind: "image".into(),
                file_path: Some("clipboard/a.jpg".into()),
                thumb_path: Some("clipboard/a.thumb.jpg".into()),
                hash: "pixels".into(),
                size_bytes: Some(9),
                width: Some(30),
                height: Some(20),
                ..Default::default()
            };
            let stale = ClipItem { thumb_path: Some("x".into()), ..seen.clone() };
            assert!(!files_to_image(c, &stale, &image)?);
            assert!(files_to_image(c, &seen, &image)?);
            let now = get_detail(c, id)?;
            assert_eq!(now.item.kind, "image");
            assert_eq!(now.item.file_path.as_deref(), Some("clipboard/a.jpg"));
            assert_eq!(now.item.thumb_path.as_deref(), Some("clipboard/a.thumb.jpg"));
            assert_eq!((now.item.width, now.item.height), (Some(30), Some(20)));
            assert!(now.item.files.is_empty() && now.content_text.is_none() && now.item.preview.is_none());
            assert!(now.item.pinned && now.item.note.as_deref() == Some("合影"));
            assert_eq!(find_duplicate(c, "pixels")?, Some(id));
            assert_eq!(find_duplicate(c, "path")?, None);
            let find = |c: &Connection, keyword: &str| {
                query(c, &ClipQuery { keyword: Some(keyword.into()), limit: 10, ..Default::default() }).map(|p| p.items.len())
            };
            assert_eq!((find(c, "chatpic")?, find(c, "合影")?), (0, 1));
            assert!(!files_to_image(c, &seen, &image)?);
            Ok(())
        })
        .unwrap();
    }

    /// 到期的验证码：只挑 otp、置顶 / 收藏的不动；短信原文能读回来、也能搜到
    #[test]
    fn otp_items_expire_and_keep_sms_text() {
        let db = Db::open_in_memory().unwrap();
        let otp = |code: &str| NewClip {
            kind: "otp".into(),
            content_text: Some(code.into()),
            preview: Some(code.into()),
            hash: format!("otp-{code}"),
            origin_text: Some(format!("【测试】您的验证码为 {code}")),
            device_kind: Some("iphone".into()),
            ..Default::default()
        };
        let (a, b, _) = db
            .with(|c| {
                let a = insert(c, &otp("482913"))?;
                let b = insert(c, &otp("739102"))?;
                let t = insert(c, &text_clip("普通文字"))?;
                c.execute("UPDATE clipboard_items SET pinned = 1 WHERE id = ?1", [b])?;
                Ok((a, b, t))
            })
            .unwrap();
        let later = now_ms() + 1000;
        assert_eq!(db.with(|c| expired_otp_ids(c, later)).unwrap(), vec![a]);
        assert!(db.with(|c| expired_otp_ids(c, 0)).unwrap().is_empty());

        // 发给别的电脑时还写着是 iPhone 来的：那边靠它分短信和邮件（`sync::code_kind`）
        let sent = db.with(|c| sync_source(c, b)).unwrap();
        assert_eq!((sent.device_id, sent.device_kind.as_deref()), (None, Some("iphone")));
        let item = db.with(|c| get_item(c, b)).unwrap();
        assert_eq!(item.kind, "otp");
        assert_eq!(
            item.origin_text.as_deref(),
            Some("【测试】您的验证码为 739102")
        );
        assert_eq!(item.device_kind.as_deref(), Some("iphone"));
        let found = db
            .with(|c| {
                query(
                    c,
                    &ClipQuery {
                        keyword: Some("测试".into()),
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(found.items.len(), 2);
    }

    #[test]
    fn insert_query_search_and_paginate() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            for i in 0..30 {
                insert(c, &text_clip(&format!("第{i}条 内容")))?;
            }
            insert(c, &text_clip("这是一份重要文档"))?;
            Ok(())
        })
        .unwrap();

        let found = db
            .with(|c| {
                query(
                    c,
                    &ClipQuery {
                        keyword: Some("文档".into()),
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].preview.as_deref(), Some("这是一份重要文档"));

        let mut seen = 0;
        let mut cursor = None;
        loop {
            let page = db
                .with(|c| {
                    query(
                        c,
                        &ClipQuery {
                            cursor: cursor.clone(),
                            limit: 7,
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
            seen += page.items.len();
            if page.next_cursor.is_none() {
                break;
            }
            cursor = page.next_cursor;
        }
        assert_eq!(seen, 31);
    }

    #[test]
    fn pinned_first_and_dedup_touch() {
        let db = Db::open_in_memory().unwrap();
        let (a, b) = db
            .with(|c| {
                let a = insert(c, &text_clip("a"))?;
                let b = insert(c, &text_clip("b"))?;
                Ok((a, b))
            })
            .unwrap();
        db.with(|c| set_flag(c, a, "pinned", true)).unwrap();
        let page = db
            .with(|c| {
                query(
                    c,
                    &ClipQuery {
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(page.items[0].id, a);
        assert_eq!(db.with(|c| find_duplicate(c, "h-b")).unwrap(), Some(b));
        assert_eq!(db.with(|c| find_duplicate(c, "h-zzz")).unwrap(), None);
    }

    /// 隐藏内容：不进全文索引、后台调用方默认查不到、到期能挑出来；去重命中时普通记录能改成隐藏
    #[test]
    fn concealed_items_are_hidden_from_search_and_default_queries() {
        let db = Db::open_in_memory().unwrap();
        let (secret, plain) = db
            .with(|c| {
                let secret = insert(
                    c,
                    &NewClip {
                        concealed: true,
                        ..text_clip("hunter2密码")
                    },
                )?;
                let plain = insert(c, &text_clip("普通密码提示"))?;
                Ok((secret, plain))
            })
            .unwrap();
        let q = |keyword: Option<&str>, include: bool| {
            db.with(|c| {
                query(
                    c,
                    &ClipQuery {
                        keyword: keyword.map(String::from),
                        include_concealed: include,
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap()
            .items
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
        };
        assert_eq!(q(None, false), vec![plain]);
        assert_eq!(q(None, true).len(), 2);
        // 搜不到：索引里根本没有它
        assert_eq!(q(Some("hunter2"), true), Vec::<i64>::new());
        assert!(db.with(|c| get_item(c, secret)).unwrap().concealed);
        assert!(db.with(|c| is_concealed(c, secret)).unwrap());
        let later = now_ms() + 1000;
        assert_eq!(db.with(|c| expired_concealed_ids(c, later)).unwrap(), vec![secret]);
        assert!(db.with(|c| expired_concealed_ids(c, 0)).unwrap().is_empty());
        // 普通的那条被密码管理器又复制了一遍：改成隐藏，从索引里拿掉，备注重建索引时也不再加回去
        db.with(|c| mark_concealed(c, plain)).unwrap();
        db.with(|c| set_note(c, plain, Some("备注"))).unwrap();
        assert!(q(Some("密码"), true).is_empty());
        assert!(q(None, false).is_empty());
    }

    /// 片段：不在历史里、不参与去重、清理不动它；按排的顺序给、能搜标题
    #[test]
    fn snippets_live_outside_history() {
        let db = Db::open_in_memory().unwrap();
        let (h, a, b) = db
            .with(|c| {
                let h = insert(c, &text_clip("公司地址"))?;
                let a = insert_snippet(c, &text_clip("北京市海淀区"), "公司地址")?;
                let b = insert_snippet(c, &text_clip("谢谢，收到"), "回复")?;
                Ok((h, a, b))
            })
            .unwrap();
        let history = db
            .with(|c| query(c, &ClipQuery { limit: 10, ..Default::default() }))
            .unwrap();
        assert_eq!(history.items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![h]);
        let snippets = |keyword: Option<&str>| {
            db.with(|c| {
                query(
                    c,
                    &ClipQuery {
                        snippets: true,
                        keyword: keyword.map(String::from),
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap()
            .items
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>()
        };
        assert_eq!(snippets(None), vec![a, b]);
        assert_eq!(snippets(Some("回复")), vec![b]);
        db.with(|c| reorder_snippets(c, &[b])).unwrap();
        assert_eq!(snippets(None), vec![b, a]);
        db.with(|c| update_snippet(c, a, &text_clip("上海市浦东新区"), "新地址"))
            .unwrap();
        assert_eq!(snippets(Some("浦东")), vec![a]);
        let item = db.with(|c| get_item(c, a)).unwrap();
        assert!(item.snippet);
        assert_eq!(item.snippet_title.as_deref(), Some("新地址"));
        // 去重不认片段（同样的哈希只找到历史那条）
        assert_eq!(db.with(|c| find_duplicate(c, "h-谢谢，收到")).unwrap(), None);
        // 清空历史、保留策略都不动片段
        assert_eq!(db.with(|c| ids_for_clear(c, "everything")).unwrap(), vec![h]);
        assert_eq!(db.with(|c| ids_for_retention(c, 0, 1)).unwrap(), Vec::<i64>::new());
        let stats = db.with(|c| stats(c)).unwrap();
        assert_eq!((stats.total, stats.snippets), (1, 2));
    }

    #[test]
    fn delete_removes_from_index() {
        let db = Db::open_in_memory().unwrap();
        let id = db.with(|c| insert(c, &text_clip("独一无二"))).unwrap();
        db.with(|c| delete(c, &[id])).unwrap();
        let found = db
            .with(|c| {
                query(
                    c,
                    &ClipQuery {
                        keyword: Some("独一".into()),
                        limit: 10,
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert!(found.items.is_empty());
    }

    #[test]
    fn legacy_icons_are_listed_once_and_replaced() {
        let db = Db::open_in_memory().unwrap();
        let clip = |text: &str, icon: &str| NewClip {
            source_app_path: Some("C:/app.exe".into()),
            source_icon: Some(icon.into()),
            ..text_clip(text)
        };
        db.with(|c| {
            insert(c, &clip("a", "app-icons/old.png"))?;
            insert(c, &clip("b", "app-icons/old.png"))?;
            insert(c, &clip("c", "app-icons/new-hd.png"))?;
            Ok(())
        })
        .unwrap();
        let legacy = db.with(|c| legacy_icons(c)).unwrap();
        assert_eq!(
            legacy,
            vec![("C:/app.exe".to_string(), "app-icons/old.png".to_string())]
        );
        db.with(|c| replace_icon(c, "app-icons/old.png", "app-icons/old-hd.png"))
            .unwrap();
        assert!(db.with(|c| legacy_icons(c)).unwrap().is_empty());
    }
}
