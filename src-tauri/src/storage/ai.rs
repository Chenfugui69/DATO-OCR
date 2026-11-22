//! AI 对话历史表（迁移 005）。
//!
//! 一段对话每答完一轮就整段重存一次（页面手里就是完整的一段，增量地对齐哪条改了、哪条删了
//! ——重新生成会把最后一问一答换掉——比整段重写麻烦得多，对话也不大）。
//! 图片不进库：存成数据目录 `ai/` 下的文件，库里只记相对路径（见 `commands::ai::persist_image`）。
//! 搜索用简单的 LIKE（标题 + 正文）：对话不多，用不着再维护一份全文索引，中文子串也天然能搜。

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::ai::ChatImage;
use crate::error::{AppError, AppResult};

/// 标题从第一条提问里取多少个字
const TITLE_CHARS: usize = 40;
/// 用户自己改的标题最长多少个字
const MAX_TITLE_CHARS: usize = 200;
/// 列表里每段对话的预览取多少个字
const PREVIEW_CHARS: i64 = 120;

/// 对话里的一条。页面存进来、载入时原样还回去。
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AiChatMessage {
    /// user | assistant
    pub role: String,
    pub content: String,
    /// 实际发给模型的正文；空 = 和 content 一样
    pub sent: Option<String>,
    pub reasoning: Option<String>,
    pub images: Vec<ChatImage>,
    pub model: Option<String>,
    pub error: Option<String>,
    pub template: Option<String>,
    /// 这一条是什么时候说的（毫秒）；页面没给就用保存的时刻
    pub at: Option<i64>,
}

/// 一次保存：整段对话。
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveChat {
    pub id: String,
    pub model: Option<String>,
    /// window | selection | ocr
    pub source: String,
    /// 打开对话时带进来的内容（`{ text, images, source }`），原样存
    pub context: Option<serde_json::Value>,
    pub messages: Vec<AiChatMessage>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AiChatSummary {
    pub id: String,
    pub title: String,
    pub model: Option<String>,
    pub source: String,
    pub message_count: i64,
    /// 最后一条的开头几个字
    pub preview: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatDetail {
    #[serde(flatten)]
    pub summary: AiChatSummary,
    pub context: Option<serde_json::Value>,
    pub messages: Vec<AiChatMessage>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiChatQuery {
    pub keyword: Option<String>,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatPage {
    pub items: Vec<AiChatSummary>,
    pub total: i64,
}

/// 从第一条提问里取标题：空白压成一个空格，按字符截（按字节截会把汉字截成半个）。
pub fn make_title(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(TITLE_CHARS).collect();
    if flat.chars().count() > TITLE_CHARS {
        out.push('…');
    }
    out
}

fn images_json(images: &[ChatImage]) -> AppResult<Option<String>> {
    if images.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::to_string(images)?))
}

/// 存一段对话（没有就新建，有了就整段替换消息）。标题只在新建时取，之后不动（用户可能改过）；
/// 来源也只认第一次的（划词面板里开的头，挪到独立窗口接着聊，还算划词）。
pub fn save(conn: &mut Connection, chat: &SaveChat, now: i64) -> AppResult<()> {
    if chat.id.trim().is_empty() {
        return Err(AppError::msg("对话 id 为空"));
    }
    let title = chat
        .messages
        .iter()
        .find(|m| m.role == "user" && !m.content.trim().is_empty())
        .map(|m| make_title(&m.content))
        .unwrap_or_default();
    let context = chat
        .context
        .as_ref()
        .filter(|v| !v.is_null())
        .map(serde_json::to_string)
        .transpose()?;
    let created = chat
        .messages
        .iter()
        .filter_map(|m| m.at)
        .min()
        .unwrap_or(now)
        .min(now);
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO ai_chats(id, title, model, source, context, message_count, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
           model = excluded.model,
           context = COALESCE(excluded.context, ai_chats.context),
           message_count = excluded.message_count,
           updated_at = excluded.updated_at",
        params![
            chat.id,
            title,
            chat.model.as_deref().filter(|m| !m.is_empty()),
            chat.source,
            context,
            chat.messages.len() as i64,
            created,
            now
        ],
    )?;
    tx.execute("DELETE FROM ai_messages WHERE chat_id = ?1", [&chat.id])?;
    {
        let mut stmt = tx.prepare(
            "INSERT INTO ai_messages(chat_id, seq, role, content, sent, reasoning, images, model, error,
                template, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?;
        for (seq, m) in chat.messages.iter().enumerate() {
            stmt.execute(params![
                chat.id,
                seq as i64,
                m.role,
                m.content,
                m.sent.as_deref().filter(|s| *s != m.content),
                m.reasoning.as_deref().filter(|s| !s.is_empty()),
                images_json(&m.images)?,
                m.model.as_deref().filter(|s| !s.is_empty()),
                m.error.as_deref().filter(|s| !s.is_empty()),
                m.template.as_deref().filter(|s| !s.is_empty()),
                m.at.unwrap_or(now),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// LIKE 的通配符转义（`\` 作转义字符）
fn like_pattern(term: &str) -> String {
    let mut out = String::with_capacity(term.len() + 2);
    out.push('%');
    for c in term.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

const SUMMARY_COLUMNS: &str = "c.id, c.title, c.model, c.source, c.message_count,
    COALESCE((SELECT substr(m.content, 1, ?P) FROM ai_messages m WHERE m.chat_id = c.id
              ORDER BY m.seq DESC LIMIT 1), ''),
    c.created_at, c.updated_at";

fn summary_columns() -> String {
    SUMMARY_COLUMNS.replace("?P", &PREVIEW_CHARS.to_string())
}

fn map_summary(r: &rusqlite::Row<'_>) -> rusqlite::Result<AiChatSummary> {
    Ok(AiChatSummary {
        id: r.get(0)?,
        title: r.get(1)?,
        model: r.get(2)?,
        source: r.get(3)?,
        message_count: r.get(4)?,
        preview: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
    })
}

/// 按最后聊的时间倒序列出对话。关键词按空白拆开，每个词都要在标题或某条正文里出现。
pub fn list(conn: &Connection, q: &AiChatQuery) -> AppResult<AiChatPage> {
    let limit = q.limit.clamp(1, 200);
    let terms: Vec<String> = q
        .keyword
        .as_deref()
        .unwrap_or("")
        .split_whitespace()
        .take(8)
        .map(like_pattern)
        .collect();
    let where_sql = if terms.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = (1..=terms.len())
            .map(|i| {
                format!(
                    "(c.title LIKE ?{i} ESCAPE '\\' OR EXISTS (SELECT 1 FROM ai_messages m
                       WHERE m.chat_id = c.id AND m.content LIKE ?{i} ESCAPE '\\'))"
                )
            })
            .collect();
        format!("WHERE {}", parts.join(" AND "))
    };
    let args = rusqlite::params_from_iter(terms.iter());
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM ai_chats c {where_sql}"),
        args,
        |r| r.get(0),
    )?;
    let sql = format!(
        "SELECT {} FROM ai_chats c {where_sql}
         ORDER BY c.updated_at DESC, c.id DESC LIMIT {limit} OFFSET {}",
        summary_columns(),
        q.offset
    );
    let mut stmt = conn.prepare(&sql)?;
    let items = stmt
        .query_map(rusqlite::params_from_iter(terms.iter()), map_summary)?
        .collect::<Result<_, _>>()?;
    Ok(AiChatPage { items, total })
}

fn parse_images(json: Option<String>) -> Vec<ChatImage> {
    json.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn get(conn: &Connection, id: &str) -> AppResult<AiChatDetail> {
    let summary = conn
        .query_row(
            &format!("SELECT {} FROM ai_chats c WHERE c.id = ?1", summary_columns()),
            [id],
            map_summary,
        )
        .optional()?
        .ok_or_else(|| AppError::NotFound(format!("AI 对话 {id}")))?;
    let context: Option<String> =
        conn.query_row("SELECT context FROM ai_chats WHERE id = ?1", [id], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT role, content, sent, reasoning, images, model, error, template, created_at
         FROM ai_messages WHERE chat_id = ?1 ORDER BY seq",
    )?;
    let messages = stmt
        .query_map([id], |r| {
            Ok(AiChatMessage {
                role: r.get(0)?,
                content: r.get(1)?,
                sent: r.get(2)?,
                reasoning: r.get(3)?,
                images: parse_images(r.get(4)?),
                model: r.get(5)?,
                error: r.get(6)?,
                template: r.get(7)?,
                at: r.get(8)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(AiChatDetail {
        summary,
        context: context.and_then(|s| serde_json::from_str(&s).ok()),
        messages,
    })
}

pub fn rename(conn: &Connection, id: &str, title: &str) -> AppResult<()> {
    let title: String = title.trim().chars().take(MAX_TITLE_CHARS).collect();
    if title.is_empty() {
        return Err(AppError::msg("标题不能为空"));
    }
    conn.execute(
        "UPDATE ai_chats SET title = ?1 WHERE id = ?2",
        params![title, id],
    )?;
    Ok(())
}

/// 一段 JSON 里（消息的图片列表 / 带进来的内容）引用到的数据目录内的文件（相对路径）。
fn files_in(json: &serde_json::Value, out: &mut Vec<String>) {
    let list = match json {
        serde_json::Value::Array(list) => list,
        serde_json::Value::Object(map) => match map.get("images") {
            Some(serde_json::Value::Array(list)) => list,
            _ => return,
        },
        _ => return,
    };
    for img in list {
        if img["kind"] == "file" {
            if let Some(path) = img["path"].as_str() {
                // 绝对路径是数据目录外的文件（剪贴板里复制的图片之类），不归这里管
                if !path.is_empty() && !std::path::Path::new(path).is_absolute() {
                    out.push(path.replace('\\', "/"));
                }
            }
        }
    }
}

fn files_where(conn: &Connection, filter: &str, arg: Option<&str>) -> AppResult<Vec<String>> {
    let mut jsons: Vec<String> = Vec::new();
    for sql in [
        format!("SELECT images FROM ai_messages WHERE images IS NOT NULL {filter}"),
        format!(
            "SELECT context FROM ai_chats WHERE context IS NOT NULL {}",
            filter.replace("chat_id", "id")
        ),
    ] {
        let mut stmt = conn.prepare(&sql)?;
        let rows = match arg {
            Some(a) => stmt
                .query_map([a], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?,
            None => stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?,
        };
        jsons.extend(rows);
    }
    let mut out = Vec::new();
    for s in jsons {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
            files_in(&v, &mut out);
        }
    }
    Ok(out)
}

/// 孤儿文件清理用：历史对话里引用到的所有文件
pub fn referenced_files(conn: &Connection) -> AppResult<Vec<String>> {
    let mut files = files_where(conn, "", None)?;
    files.sort();
    files.dedup();
    Ok(files)
}

/// 删掉几段对话。返回删完以后没人再用的 `ai/` 下的图片文件（同一张图可能被几段对话共用：
/// 同一张截图开了两次新对话），调用方删文件。别的目录下的文件不归对话历史所有，不返回。
pub fn delete(conn: &mut Connection, ids: &[String]) -> AppResult<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.transaction()?;
    let mut candidates: HashSet<String> = HashSet::new();
    for id in ids {
        candidates.extend(files_where(&tx, "AND chat_id = ?1", Some(id))?);
        // 消息靠外键级联删（连接上开着 foreign_keys）；保险起见也显式删一遍
        tx.execute("DELETE FROM ai_messages WHERE chat_id = ?1", [id])?;
        tx.execute("DELETE FROM ai_chats WHERE id = ?1", [id])?;
    }
    let still: HashSet<String> = files_where(&tx, "", None)?.into_iter().collect();
    tx.commit()?;
    let mut out: Vec<String> = candidates
        .into_iter()
        .filter(|f| f.starts_with("ai/") && !still.contains(f))
        .collect();
    out.sort();
    Ok(out)
}

/// 最后聊的时间早于 `cutoff`（毫秒）的对话
pub fn older_than(conn: &Connection, cutoff: i64) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare("SELECT id FROM ai_chats WHERE updated_at < ?1")?;
    let ids = stmt
        .query_map([cutoff], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

/// 全部对话的 id（清空用）
pub fn all_ids(conn: &Connection) -> AppResult<Vec<String>> {
    older_than(conn, i64::MAX)
}

#[cfg(test)]
pub fn count(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM ai_chats", [], |r| r.get(0))?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::storage::Db;

    fn msg(role: &str, content: &str) -> AiChatMessage {
        AiChatMessage {
            role: role.into(),
            content: content.into(),
            ..Default::default()
        }
    }

    fn chat(id: &str, messages: Vec<AiChatMessage>) -> SaveChat {
        SaveChat {
            id: id.into(),
            model: Some("p1/gpt".into()),
            source: "window".into(),
            context: None,
            messages,
        }
    }

    fn file(path: &str) -> ChatImage {
        ChatImage::File { path: path.into() }
    }

    #[test]
    fn migration_creates_tables() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            assert_eq!(count(c)?, 0);
            let n: i64 = c.query_row("SELECT COUNT(*) FROM ai_messages", [], |r| r.get(0))?;
            assert_eq!(n, 0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn title_cuts_by_chars() {
        let long = "汉".repeat(50);
        let t = make_title(&long);
        assert_eq!(t.chars().count(), TITLE_CHARS + 1);
        assert!(t.ends_with('…'));
        assert_eq!(make_title("  你好\n\n 世界  "), "你好 世界");
    }

    #[test]
    fn save_get_update_rename() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let mut first = msg("user", "第一个问题是什么");
            first.sent = Some("<context>…</context>\n\n第一个问题是什么".into());
            first.images = vec![file("ai/a.png")];
            first.at = Some(500);
            let mut reply = msg("assistant", "回答");
            reply.reasoning = Some("想了想".into());
            reply.model = Some("OpenAI · gpt".into());
            let mut c1 = chat("c1", vec![first.clone(), reply.clone()]);
            c1.context = Some(serde_json::json!({ "text": "上下文", "images": [], "source": "selection" }));
            save(c, &c1, 1_000)?;

            let d = get(c, "c1")?;
            assert_eq!(d.summary.title, "第一个问题是什么");
            assert_eq!(d.summary.message_count, 2);
            assert_eq!(d.summary.created_at, 500);
            assert_eq!(d.summary.preview, "回答");
            assert_eq!(d.messages[0].images, vec![file("ai/a.png")]);
            assert_eq!(d.messages[0].sent, first.sent);
            assert_eq!(d.messages[1].reasoning.as_deref(), Some("想了想"));
            assert_eq!(d.messages[1].at, Some(1_000));
            assert_eq!(d.context.as_ref().unwrap()["text"], "上下文");

            // 改名之后再存：标题不被覆盖，消息整段换掉
            rename(c, "c1", "  我的对话  ")?;
            let mut c1b = chat("c1", vec![first, reply, msg("user", "追问"), msg("assistant", "再答")]);
            c1b.source = "window".into();
            save(c, &c1b, 2_000)?;
            let d = get(c, "c1")?;
            assert_eq!(d.summary.title, "我的对话");
            assert_eq!(d.summary.message_count, 4);
            assert_eq!(d.summary.updated_at, 2_000);
            assert_eq!(d.messages[3].content, "再答");
            // 第二次没带上下文：保留第一次的
            assert!(d.context.is_some());
            assert!(rename(c, "c1", "   ").is_err());
            assert!(get(c, "nope").is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn list_orders_and_searches() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            save(c, &chat("a", vec![msg("user", "怎么煮咖啡"), msg("assistant", "先磨豆子")]), 100)?;
            save(c, &chat("b", vec![msg("user", "Rust lifetime"), msg("assistant", "借用检查")]), 300)?;
            save(c, &chat("c", vec![msg("user", "100% 纯_度"), msg("assistant", "ok")]), 200)?;

            let all = list(c, &AiChatQuery { limit: 50, ..Default::default() })?;
            assert_eq!(all.total, 3);
            let ids: Vec<_> = all.items.iter().map(|i| i.id.as_str()).collect();
            assert_eq!(ids, ["b", "c", "a"]);

            let find = |k: &str| {
                list(c, &AiChatQuery { keyword: Some(k.into()), limit: 50, offset: 0 })
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|i| i.id)
                    .collect::<Vec<_>>()
            };
            // 标题、回答正文都能搜，中文子串、英文大小写不敏感
            assert_eq!(find("咖啡"), ["a"]);
            assert_eq!(find("磨豆"), ["a"]);
            assert_eq!(find("LIFETIME"), ["b"]);
            assert_eq!(find("借用 rust"), ["b"]);
            assert!(find("借用 咖啡").is_empty());
            // 通配符按字面搜
            assert_eq!(find("%"), ["c"]);
            assert_eq!(find("_"), ["c"]);
            assert_eq!(find("   ").len(), 3);

            let page = list(c, &AiChatQuery { limit: 1, offset: 1, keyword: None })?;
            assert_eq!(page.total, 3);
            assert_eq!(page.items[0].id, "c");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn delete_keeps_shared_files() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            let mut a1 = msg("user", "图一");
            a1.images = vec![file("ai/shared.png"), file("ai/only-a.png"), file("ocr/x.png")];
            let mut b1 = msg("user", "图二");
            b1.images = vec![file("ai/shared.png")];
            let mut ca = chat("a", vec![a1]);
            ca.context = Some(serde_json::json!({ "images": [{ "kind": "file", "path": "ai/ctx.png" }] }));
            save(c, &ca, 100)?;
            save(c, &chat("b", vec![b1]), 100)?;

            let refs = referenced_files(c)?;
            assert_eq!(refs, ["ai/ctx.png", "ai/only-a.png", "ai/shared.png", "ocr/x.png"]);

            let gone = delete(c, &["a".to_string()])?;
            // 共用的留着；ocr/ 下的不归对话历史，不删
            assert_eq!(gone, ["ai/ctx.png", "ai/only-a.png"]);
            assert_eq!(count(c)?, 1);
            let n: i64 = c.query_row("SELECT COUNT(*) FROM ai_messages WHERE chat_id = 'a'", [], |r| r.get(0))?;
            assert_eq!(n, 0);

            let rest = all_ids(c)?;
            let gone = delete(c, &rest)?;
            assert_eq!(gone, ["ai/shared.png"]);
            assert_eq!(count(c)?, 0);
            assert!(referenced_files(c)?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn clean_by_age() {
        let db = Db::open_in_memory().unwrap();
        db.with(|c| {
            save(c, &chat("old", vec![msg("user", "旧的")]), 1_000)?;
            save(c, &chat("new", vec![msg("user", "新的")]), 5_000)?;
            let ids = older_than(c, 3_000)?;
            assert_eq!(ids, ["old"]);
            delete(c, &ids)?;
            let left = list(c, &AiChatQuery { limit: 10, ..Default::default() })?;
            assert_eq!(left.items.len(), 1);
            assert_eq!(left.items[0].id, "new");
            // 旧对话后来又聊过：按最后聊的时间算，不删
            save(c, &chat("new", vec![msg("user", "新的"), msg("assistant", "嗯")]), 9_000)?;
            assert!(older_than(c, 6_000)?.is_empty());
            Ok(())
        })
        .unwrap();
    }
}
