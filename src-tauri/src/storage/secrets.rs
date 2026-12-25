//! 密钥表：存的是平台加密后的密文（Windows DPAPI），绝不存明文（规格 04 §6.3）。
//!
//! **加密、解密都在数据库锁外面做。** macOS 上第一次加解密要去钥匙串取主密钥，系统可能弹框等用户点；
//! 拿着数据库锁等的话，整个程序里要用数据库的地方都会跟着卡住。所以 `get` / `set` 收的是 `Db`
//! 而不是连接，锁只在读写那一行密文时拿一下。
//!
//! 反过来，**不要在 `db.with(…)` 里调 `get` / `set`**：那把锁不可重入，会当场锁死。
//! 事务里要顺手删密钥用 `remove`，只想知道存没存过用 `exists` / `stored`，这几个收连接、不碰加解密。

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};

use super::{now_ms, Db};
use crate::error::AppResult;
use crate::platform;

/// 存一个密钥；`None` 或空白 = 删掉
pub fn set(db: &Db, key: &str, plain: Option<&str>) -> AppResult<()> {
    set_many(db, &[(key, plain)])
}

/// 一起存几个密钥：先全部加密好，再进一次锁、一个事务写完，不会只写进去一半
pub fn set_many(db: &Db, items: &[(&str, Option<&str>)]) -> AppResult<()> {
    seal_and_store(db, items, platform::protect)
}

/// 取一个密钥；没存过、解不开都是 `None`
pub fn get(db: &Db, key: &str) -> AppResult<Option<String>> {
    load_and_open(db, key, platform::unprotect)
}

fn seal_and_store(
    db: &Db,
    items: &[(&str, Option<&str>)],
    protect: impl Fn(&[u8]) -> AppResult<Vec<u8>>,
) -> AppResult<()> {
    let sealed = items
        .iter()
        .map(|(key, plain)| {
            let cipher = plain
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|value| protect(value.as_bytes()))
                .transpose()?;
            Ok((*key, cipher))
        })
        .collect::<AppResult<Vec<_>>>()?;
    db.with(|conn| {
        let tx = conn.transaction()?;
        for (key, cipher) in &sealed {
            match cipher {
                Some(cipher) => {
                    tx.execute(
                        "INSERT INTO secrets(key, cipher, updated_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT(key) DO UPDATE SET cipher = excluded.cipher, updated_at = excluded.updated_at",
                        params![key, cipher, now_ms()],
                    )?;
                }
                None => remove(&tx, key)?,
            }
        }
        tx.commit()?;
        Ok(())
    })
}

fn load_and_open(
    db: &Db,
    key: &str,
    unprotect: impl Fn(&[u8]) -> AppResult<Vec<u8>>,
) -> AppResult<Option<String>> {
    // 锁在这一句结束时就放开了，下面解密时别的地方照常用数据库
    let cipher: Option<Vec<u8>> = db.with(|conn| {
        Ok(conn
            .query_row("SELECT cipher FROM secrets WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    })?;
    let Some(cipher) = cipher else {
        return Ok(None);
    };
    match unprotect(&cipher) {
        Ok(plain) => Ok(String::from_utf8(plain).ok()),
        Err(err) => {
            // 换了机器/用户后 DPAPI 解不开，视为未设置
            tracing::warn!(key, "密钥解密失败：{err}");
            Ok(None)
        }
    }
}

/// 删掉一个密钥（不碰加解密，可以在 `db.with` 里、事务里调）
pub fn remove(conn: &Connection, key: &str) -> AppResult<()> {
    conn.execute("DELETE FROM secrets WHERE key = ?1", [key])?;
    Ok(())
}

/// 存过这个密钥（不管现在解不解得开）
pub fn exists(conn: &Connection, key: &str) -> AppResult<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM secrets WHERE key = ?1", [key], |_| Ok(()))
        .optional()?
        .is_some())
}

/// 存过的全部密钥的名字（同样不管解不解得开）。一次要看很多项有没有时用，不用一项一项问
pub fn stored(conn: &Connection) -> AppResult<HashSet<String>> {
    let mut stmt = conn.prepare_cached("SELECT key FROM secrets")?;
    let keys = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(keys)
}

/// 脱敏显示：`sk-••••••••1234`（前 3 后 4）
pub fn masked(plain: &str) -> String {
    let chars: Vec<char> = plain.chars().collect();
    if chars.len() <= 8 {
        return "•".repeat(chars.len().max(4));
    }
    let head: String = chars[..3].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••••••{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;

    #[test]
    fn mask_keeps_head_and_tail() {
        assert_eq!(masked("sk-abcdefghijkl1234"), "sk-••••••••1234");
        assert_eq!(masked("short"), "•••••");
    }

    /// 假的加解密（不碰钥匙串），顺便检查这时候数据库锁是放开的
    fn flip(db: &Db, data: &[u8]) -> AppResult<Vec<u8>> {
        assert!(db.conn.try_lock().is_some(), "加解密时还拿着数据库锁");
        Ok(data.iter().map(|b| b ^ 0x5a).collect())
    }

    #[test]
    fn the_database_is_not_locked_while_sealing_or_opening() {
        let db = Db::open_in_memory().unwrap();
        let store = |items: &[(&str, Option<&str>)]| seal_and_store(&db, items, |d| flip(&db, d)).unwrap();
        let load = |key: &str| load_and_open(&db, key, |d| flip(&db, d)).unwrap();

        store(&[("a", Some("  sk-1  ")), ("b", Some("密钥二"))]);
        assert_eq!(load("a").as_deref(), Some("sk-1"));
        assert_eq!(load("b").as_deref(), Some("密钥二"));
        assert_eq!(load("没存过"), None);
        // 存的是密文
        let raw: Vec<u8> = db
            .with(|c| Ok(c.query_row("SELECT cipher FROM secrets WHERE key = 'a'", [], |r| r.get(0))?))
            .unwrap();
        assert_ne!(raw, b"sk-1");

        // 换值、清掉（None 和空白都算）
        store(&[("a", Some("sk-2")), ("b", Some("  "))]);
        assert_eq!(load("a").as_deref(), Some("sk-2"));
        assert!(!db.with(|c| exists(c, "b")).unwrap());
        store(&[("a", None)]);
        assert_eq!(load("a"), None);
    }

    #[test]
    fn failing_to_seal_writes_nothing_and_failing_to_open_reads_as_unset() {
        let db = Db::open_in_memory().unwrap();
        // 第二个加密失败（用户在钥匙串弹框里点了拒绝）：第一个也不写，不留半套
        let second_fails = |d: &[u8]| {
            if d == b"2" {
                Err(AppError::msg("读取钥匙串失败"))
            } else {
                Ok(d.to_vec())
            }
        };
        assert!(seal_and_store(&db, &[("a", Some("1")), ("b", Some("2"))], second_fails).is_err());
        assert!(!db.with(|c| exists(c, "a")).unwrap());

        seal_and_store(&db, &[("a", Some("1"))], |d| Ok(d.to_vec())).unwrap();
        let locked = load_and_open(&db, "a", |_| Err(AppError::msg("解密失败"))).unwrap();
        assert_eq!(locked, None);
        // 解不开不等于没存过：靠这个区分「没填密钥」和「钥匙串没给」
        assert!(db.with(|c| exists(c, "a")).unwrap());
        assert_eq!(db.with(|c| stored(c)).unwrap(), HashSet::from(["a".to_string()]));
        db.with(|c| remove(c, "a")).unwrap();
        assert!(!db.with(|c| exists(c, "a")).unwrap());
    }
}
