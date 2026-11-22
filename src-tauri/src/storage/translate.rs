//! 翻译记录和术语表（迁移 006）。

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{fts_delete, fts_upsert, now_ms, tokenize};
use crate::error::{AppError, AppResult};
use crate::translate::glossary::Term;

/// 原文最多存这么多字（和翻译本身的上限一样），再长的截断存、标上 truncated
pub const MAX_SOURCE_CHARS: usize = 20_000;
/// 译文上限：一般和原文差不多长，留宽一点
const MAX_RESULT_CHARS: usize = 40_000;
/// 列表里预览多少字（全文点复制时再取）
const PREVIEW_CHARS: u32 = 400;
/// 术语表最多多少条：再多翻译时匹配、提示词都会变慢变长
pub const MAX_GLOSSARY: i64 = 5_000;
const MAX_TERM_CHARS: usize = 200;
const MAX_TARGET_CHARS: usize = 500;

// ───────────────────────── 翻译记录 ─────────────────────────

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewHistory {
    pub source: String,
    pub result: String,
    pub from: String,
    pub to: String,
    pub provider: String,
    /// selection | input
    pub origin: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub id: i64,
    /// 列表里是预览（前 400 字），`get` 拿到的是全文
    pub source: String,
    pub result: String,
    pub source_chars: i64,
    pub result_chars: i64,
    pub from: String,
    pub to: String,
    pub provider: String,
    pub origin: String,
    pub truncated: bool,
    pub favorite: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistoryQuery {
    pub keyword: Option<String>,
    pub favorite_only: bool,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    pub items: Vec<HistoryItem>,
    pub total: i64,
}

fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn clip(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((i, _)) => (text[..i].to_string(), true),
        None => (text.to_string(), false),
    }
}

/// 存一条。同一段原文 + 目标语言 + 翻译源已经有了就只更新译文和时间（收藏标记保留）。
pub fn save(conn: &Connection, rec: &NewHistory) -> AppResult<i64> {
    let source = rec.source.trim();
    let result = rec.result.trim();
    if source.is_empty() || result.is_empty() {
        return Err(AppError::msg("没有要翻译的内容"));
    }
    let origin = if rec.origin == "input" { "input" } else { "selection" };
    let (source, truncated) = clip(source, MAX_SOURCE_CHARS);
    let (result, _) = clip(result, MAX_RESULT_CHARS);
    let key = hash(&source);
    let now = now_ms();
    conn.execute(
        "INSERT INTO translate_history(source_text, source_hash, result_text, from_lang, to_lang, provider,
            origin, truncated, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
         ON CONFLICT(source_hash, to_lang, provider) DO UPDATE SET
            result_text = excluded.result_text, from_lang = excluded.from_lang,
            origin = excluded.origin, updated_at = excluded.updated_at",
        params![source, key, result, rec.from, rec.to, rec.provider, origin, truncated, now],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM translate_history WHERE source_hash = ?1 AND to_lang = ?2 AND provider = ?3",
        params![key, rec.to, rec.provider],
        |r| r.get(0),
    )?;
    fts_upsert(conn, "translate_history_fts", id, &format!("{source}\n{result}"))?;
    Ok(id)
}

const COLUMNS_PREVIEW: &str = "id, substr(source_text, 1, ?P), substr(result_text, 1, ?P), length(source_text),
    length(result_text), from_lang, to_lang, provider, origin, truncated, favorite, created_at, updated_at";

fn map_item(r: &Row<'_>) -> rusqlite::Result<HistoryItem> {
    Ok(HistoryItem {
        id: r.get(0)?,
        source: r.get(1)?,
        result: r.get(2)?,
        source_chars: r.get(3)?,
        result_chars: r.get(4)?,
        from: r.get(5)?,
        to: r.get(6)?,
        provider: r.get(7)?,
        origin: r.get(8)?,
        truncated: r.get(9)?,
        favorite: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

pub fn query(conn: &Connection, q: &HistoryQuery) -> AppResult<HistoryPage> {
    let limit = q.limit.clamp(1, 200);
    let keyword = q.keyword.as_deref().and_then(tokenize::match_query);
    let mut conds: Vec<&str> = Vec::new();
    if keyword.is_some() {
        conds.push("id IN (SELECT rowid FROM translate_history_fts WHERE translate_history_fts MATCH ?1)");
    }
    if q.favorite_only {
        conds.push("favorite = 1");
    }
    let where_sql = if conds.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conds.join(" AND "))
    };
    let args: Vec<String> = keyword.into_iter().collect();
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM translate_history {where_sql}"),
        rusqlite::params_from_iter(args.iter()),
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT {} FROM translate_history {where_sql} ORDER BY updated_at DESC, id DESC LIMIT {limit} OFFSET {}",
        COLUMNS_PREVIEW.replace("?P", &PREVIEW_CHARS.to_string()),
        q.offset
    );
    let mut stmt = conn.prepare(&sql)?;
    let items = stmt
        .query_map(rusqlite::params_from_iter(args.iter()), map_item)?
        .collect::<Result<_, _>>()?;
    Ok(HistoryPage { items, total })
}

/// 一条的全文
pub fn get(conn: &Connection, id: i64) -> AppResult<HistoryItem> {
    conn.query_row(
        "SELECT id, source_text, result_text, length(source_text), length(result_text), from_lang, to_lang,
            provider, origin, truncated, favorite, created_at, updated_at
         FROM translate_history WHERE id = ?1",
        [id],
        map_item,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound(format!("翻译记录 {id}")))
}

pub fn set_favorite(conn: &Connection, id: i64, favorite: bool) -> AppResult<()> {
    conn.execute(
        "UPDATE translate_history SET favorite = ?1 WHERE id = ?2",
        params![favorite, id],
    )?;
    Ok(())
}

pub fn delete(conn: &mut Connection, ids: &[i64]) -> AppResult<usize> {
    let tx = conn.transaction()?;
    let mut n = 0;
    for id in ids {
        n += tx.execute("DELETE FROM translate_history WHERE id = ?1", [id])?;
        fts_delete(&tx, "translate_history_fts", *id)?;
    }
    tx.commit()?;
    Ok(n)
}

fn delete_where(conn: &mut Connection, cond: &str, arg: i64) -> AppResult<usize> {
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare(&format!("SELECT id FROM translate_history WHERE {cond}"))?;
        let rows = stmt.query_map([arg], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    delete(conn, &ids)
}

/// 清空：收藏的留着（用户特意留下的，和剪贴板"清空"的规则一样）
pub fn clear(conn: &mut Connection) -> AppResult<usize> {
    delete_where(conn, "favorite = 0 AND updated_at < ?1", i64::MAX)
}

/// 按保留天数清理（收藏的不清）；`days` = 0 表示永久保留
pub fn prune(conn: &mut Connection, days: u32) -> AppResult<usize> {
    if days == 0 {
        return Ok(0);
    }
    let cutoff = now_ms().saturating_sub(i64::from(days.min(3650)) * 86_400_000);
    delete_where(conn, "favorite = 0 AND updated_at < ?1", cutoff)
}

// ───────────────────────── 术语表 ─────────────────────────

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlossaryEntry {
    pub id: i64,
    pub source: String,
    pub target: String,
    /// 目标语言；空 = 翻成什么语言都用
    pub lang: String,
    pub case_sensitive: bool,
    pub enabled: bool,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlossaryInput {
    /// 空 = 新加
    pub id: Option<i64>,
    pub source: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: usize,
    pub updated: usize,
    /// 认不出的行、超长的
    pub skipped: usize,
}

fn map_entry(r: &Row<'_>) -> rusqlite::Result<GlossaryEntry> {
    Ok(GlossaryEntry {
        id: r.get(0)?,
        source: r.get(1)?,
        target: r.get(2)?,
        lang: r.get(3)?,
        case_sensitive: r.get(4)?,
        enabled: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

pub fn glossary_list(conn: &Connection) -> AppResult<Vec<GlossaryEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, source, target, lang, case_sensitive, enabled, updated_at
         FROM translate_glossary ORDER BY source COLLATE NOCASE, lang",
    )?;
    let list = stmt.query_map([], map_entry)?.collect::<Result<_, _>>()?;
    Ok(list)
}

/// 翻成 `to` 时生效的术语（开着的、语言对得上或不限语言的）
pub fn glossary_terms(conn: &Connection, to: &str) -> AppResult<Vec<Term>> {
    let mut stmt = conn.prepare(
        "SELECT source, target, case_sensitive FROM translate_glossary
         WHERE enabled = 1 AND (lang = '' OR lang = ?1)",
    )?;
    let list = stmt
        .query_map([to], |r| {
            Ok(Term {
                source: r.get(0)?,
                target: r.get(1)?,
                case_sensitive: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(list)
}

/// 检查一条术语，返回整理好的 (原词, 译法, 语言)
fn checked(source: &str, target: &str, lang: &str) -> AppResult<(String, String, String)> {
    let source = source.trim();
    let target = target.trim();
    if source.is_empty() {
        return Err(AppError::msg("原词不能为空"));
    }
    if source.chars().count() > MAX_TERM_CHARS || target.chars().count() > MAX_TARGET_CHARS {
        return Err(AppError::msg("术语太长"));
    }
    let lang = lang.trim();
    let lang = if lang == "auto" { "" } else { lang };
    Ok((source.into(), target.into(), lang.into()))
}

fn count(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM translate_glossary", [], |r| r.get(0))?)
}

/// 新加或修改一条。原词 + 语言和别的条目重了：新加时更新那一条，修改时报错
pub fn glossary_save(conn: &Connection, input: &GlossaryInput) -> AppResult<i64> {
    let (source, target, lang) = checked(&input.source, &input.target, &input.lang)?;
    let now = now_ms();
    let dup: Option<i64> = conn
        .query_row(
            "SELECT id FROM translate_glossary WHERE source = ?1 AND lang = ?2",
            params![source, lang],
            |r| r.get(0),
        )
        .optional()?;
    match input.id {
        Some(id) => {
            if dup.is_some_and(|d| d != id) {
                return Err(AppError::msg("术语表里已经有这个词了"));
            }
            let n = conn.execute(
                "UPDATE translate_glossary SET source = ?1, target = ?2, lang = ?3, case_sensitive = ?4,
                    enabled = ?5, updated_at = ?6 WHERE id = ?7",
                params![source, target, lang, input.case_sensitive, input.enabled, now, id],
            )?;
            if n == 0 {
                return Err(AppError::NotFound(format!("术语 {id}")));
            }
            Ok(id)
        }
        None => {
            if let Some(id) = dup {
                conn.execute(
                    "UPDATE translate_glossary SET target = ?1, case_sensitive = ?2, enabled = ?3, updated_at = ?4
                     WHERE id = ?5",
                    params![target, input.case_sensitive, input.enabled, now, id],
                )?;
                return Ok(id);
            }
            if count(conn)? >= MAX_GLOSSARY {
                return Err(AppError::msg("术语表已满"));
            }
            conn.execute(
                "INSERT INTO translate_glossary(source, target, lang, case_sensitive, enabled, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![source, target, lang, input.case_sensitive, input.enabled, now],
            )?;
            Ok(conn.last_insert_rowid())
        }
    }
}

pub fn glossary_delete(conn: &Connection, ids: &[i64]) -> AppResult<usize> {
    let mut n = 0;
    for id in ids {
        n += conn.execute("DELETE FROM translate_glossary WHERE id = ?1", [id])?;
    }
    Ok(n)
}

/// 批量导入（已经解析好的 原词 → 译法）：同一语言下已有的词更新译法
pub fn glossary_import(
    conn: &mut Connection,
    items: &[(String, String)],
    lang: &str,
    case_sensitive: bool,
) -> AppResult<ImportResult> {
    let tx = conn.transaction()?;
    let mut res = ImportResult::default();
    let mut total = count(&tx)?;
    let now = now_ms();
    for (source, target) in items {
        let Ok((source, target, lang)) = checked(source, target, lang) else {
            res.skipped += 1;
            continue;
        };
        let updated = tx.execute(
            "UPDATE translate_glossary SET target = ?1, case_sensitive = ?2, updated_at = ?3
             WHERE source = ?4 AND lang = ?5",
            params![target, case_sensitive, now, source, lang],
        )?;
        if updated > 0 {
            res.updated += 1;
            continue;
        }
        if total >= MAX_GLOSSARY {
            res.skipped += 1;
            continue;
        }
        tx.execute(
            "INSERT INTO translate_glossary(source, target, lang, case_sensitive, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
            params![source, target, lang, case_sensitive, now],
        )?;
        total += 1;
        res.added += 1;
    }
    tx.commit()?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Db;

    fn rec(source: &str, result: &str, provider: &str) -> NewHistory {
        NewHistory {
            source: source.into(),
            result: result.into(),
            from: "en".into(),
            to: "zh".into(),
            provider: provider.into(),
            origin: "selection".into(),
        }
    }

    #[test]
    fn translate_history_dedupes_searches_and_prunes() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let a = save(c, &rec("Hello world", "你好世界", "bing"))?;
            set_favorite(c, a, true)?;
            // 同一原文 + 目标语言 + 源：只更新，收藏保留
            let again = save(c, &rec("Hello world", "世界你好", "bing"))?;
            assert_eq!(a, again);
            let b = save(c, &rec("Hello world", "你好，世界", "google"))?;
            assert_ne!(a, b);
            save(c, &rec("Good morning", "早上好", "bing"))?;

            let all = query(c, &HistoryQuery { limit: 50, ..Default::default() })?;
            assert_eq!(all.total, 3);
            let first = all.items.iter().find(|i| i.id == a).unwrap();
            assert_eq!(first.result, "世界你好");
            assert!(first.favorite);

            let hit = query(c, &HistoryQuery { keyword: Some("早上".into()), limit: 50, ..Default::default() })?;
            assert_eq!(hit.total, 1);
            let fav = query(c, &HistoryQuery { favorite_only: true, limit: 50, ..Default::default() })?;
            assert_eq!(fav.total, 1);

            // 原文太长：截断存
            let long = "a".repeat(MAX_SOURCE_CHARS + 10);
            let id = save(c, &rec(&long, "x", "bing"))?;
            let full = get(c, id)?;
            assert!(full.truncated);
            assert_eq!(full.source_chars as usize, MAX_SOURCE_CHARS);

            // 清理：旧的、没收藏的删掉
            c.execute("UPDATE translate_history SET updated_at = 0", [])?;
            assert_eq!(prune(c, 0)?, 0);
            assert_eq!(prune(c, 30)?, 3);
            let left = query(c, &HistoryQuery { limit: 50, ..Default::default() })?;
            assert_eq!(left.total, 1);
            assert_eq!(clear(c)?, 0);
            assert_eq!(delete(c, &[a])?, 1);
            assert!(query(c, &HistoryQuery { keyword: Some("hello".into()), limit: 5, ..Default::default() })?.items.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn glossary_crud_and_import() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let input = |source: &str, target: &str, lang: &str| GlossaryInput {
                id: None,
                source: source.into(),
                target: target.into(),
                lang: lang.into(),
                case_sensitive: false,
                enabled: true,
            };
            let a = glossary_save(c, &input(" Apple ", "苹果", ""))?;
            let b = glossary_save(c, &input("Apple", "アップル", "ja"))?;
            assert_ne!(a, b);
            // 同一个词再加一次 = 更新
            assert_eq!(glossary_save(c, &input("Apple", "苹果公司", ""))?, a);
            assert!(glossary_save(c, &input("  ", "x", "")).is_err());
            // 改成和别的条目重复
            assert!(glossary_save(c, &GlossaryInput { id: Some(b), ..input("Apple", "x", "") }).is_err());

            let zh = glossary_terms(c, "zh")?;
            assert_eq!(zh.len(), 1);
            assert_eq!(zh[0].target, "苹果公司");
            assert_eq!(glossary_terms(c, "ja")?.len(), 2);

            let r = glossary_import(
                c,
                &[("Apple".into(), "苹果".into()), ("Google".into(), "谷歌".into()), ("".into(), "x".into())],
                "",
                true,
            )?;
            assert_eq!((r.added, r.updated, r.skipped), (1, 1, 1));
            assert_eq!(glossary_list(c)?.len(), 3);

            glossary_save(c, &GlossaryInput { id: Some(b), enabled: false, ..input("Apple", "アップル", "ja") })?;
            assert_eq!(glossary_terms(c, "ja")?.len(), 2);
            assert_eq!(glossary_delete(c, &[a, b])?, 2);
            assert_eq!(glossary_list(c)?.len(), 1);
            Ok(())
        })
        .unwrap();
    }
}
