//! 两步验证的表（`totp_accounts`）和加解密。
//!
//! 规矩（丢了密钥，用户就登不进自己的账号）：
//! - **加解密都在数据库锁外面做**：macOS 上可能要等用户点钥匙串的弹框，拿着锁等的话整个程序都跟着卡。
//!   所以凡是要解密的函数收 `Db` 不收连接，也不能在 `db.with` 里调它们（锁不可重入，会当场锁死）
//! - 解不开的那一行标成打不开，**不删、不覆盖**，要让用户看见
//! - 明文只在用的那一下存在，丢掉时抹掉

use std::collections::HashSet;

use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension, Row as SqlRow};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::code::{self, Algorithm, Kind, Secret};
use super::uri::Entry;
use crate::error::{AppError, AppResult};
use crate::storage::{now_ms, Db};

/// 加解密。平时是系统的（[`System`]），测试换成假的，不碰用户的钥匙串
pub trait Sealer {
    fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>>;
    fn open(&self, sealed: &[u8]) -> AppResult<Vec<u8>>;
}

/// 系统的加密：macOS 是钥匙串里的主密钥，Windows 是 DPAPI。都绑定这台电脑、这个用户
pub struct System;

impl Sealer for System {
    fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>> {
        crate::platform::protect(plain)
    }
    fn open(&self, sealed: &[u8]) -> AppResult<Vec<u8>> {
        crate::platform::unprotect(sealed)
    }
}

/// 表里的一行。`secret` 是密文，明文要用 [`unseal`] 取
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: i64,
    pub uid: String,
    pub issuer: String,
    pub account: String,
    pub kind: Kind,
    pub algorithm: Algorithm,
    pub digits: u32,
    pub period: u32,
    pub counter: u64,
    pub sealed: Vec<u8>,
    pub hosts: Vec<String>,
    pub apps: Vec<String>,
    pub sort_order: i64,
    pub last_used_at: Option<i64>,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
}

const COLUMNS: &str = "id, uid, issuer, account, kind, algorithm, digits, period, counter, secret, hosts, apps, sort_order, last_used_at, created_at, deleted_at";

fn read(row: &SqlRow) -> rusqlite::Result<Account> {
    let list = |text: String| serde_json::from_str::<Vec<String>>(&text).unwrap_or_default();
    // 表里只会是自己写进去的值；真读到认不得的（以后的版本加了新种类又退回来），按最常见的算，
    // 至少名字还看得见、删得掉
    let kind: String = row.get(4)?;
    let algorithm: String = row.get(5)?;
    Ok(Account {
        id: row.get(0)?,
        uid: row.get(1)?,
        issuer: row.get(2)?,
        account: row.get(3)?,
        kind: Kind::parse(&kind).unwrap_or(Kind::Totp),
        algorithm: Algorithm::parse(&algorithm).unwrap_or(Algorithm::Sha1),
        digits: row.get(6)?,
        period: row.get(7)?,
        counter: row.get::<_, i64>(8)?.unsigned_abs(),
        sealed: row.get(9)?,
        hosts: list(row.get(10)?),
        apps: list(row.get(11)?),
        sort_order: row.get(12)?,
        last_used_at: row.get(13)?,
        created_at: row.get(14)?,
        deleted_at: row.get(15)?,
    })
}

/// 全部，连「最近删除」里的一起，按显示的顺序
pub fn all(conn: &Connection) -> AppResult<Vec<Account>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM totp_accounts ORDER BY sort_order, id"
    ))?;
    let rows = stmt.query_map([], read)?.collect::<Result<_, _>>()?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: i64) -> AppResult<Account> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM totp_accounts WHERE id = ?1"),
        [id],
        read,
    )
    .optional()?
    .ok_or_else(|| AppError::NotFound("两步验证".into()))
}

/// 有没有没删的（输入框旁边的提示靠它决定要不要盯着焦点）
pub fn any(conn: &Connection) -> AppResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM totp_accounts WHERE deleted_at IS NULL)",
        [],
        |r| r.get(0),
    )?)
}

// ───────────────────────── 加解密 ─────────────────────────

/// 密文里装的东西。带着这一行的 uid：两行的密文对调了，解出来 uid 对不上，不会拿错密钥算出别人的码
#[derive(Serialize, Deserialize)]
struct Payload {
    v: u32,
    uid: String,
    secret: String,
}

pub fn seal(sealer: &dyn Sealer, uid: &str, secret: &Secret) -> AppResult<Vec<u8>> {
    let payload = Payload {
        v: 1,
        uid: uid.to_string(),
        secret: base64::engine::general_purpose::STANDARD.encode(secret.bytes()),
    };
    let text = Zeroizing::new(serde_json::to_vec(&payload)?);
    drop(Zeroizing::new(payload.secret));
    sealer.seal(&text)
}

/// 解不开的原因只分「解不开」一种，细节进日志；要告诉用户为什么，见 [`refused`]
pub fn unseal(sealer: &dyn Sealer, account: &Account) -> Result<Secret, Locked> {
    let plain = sealer
        .open(&account.sealed)
        .map(Zeroizing::new)
        .map_err(|err| {
            tracing::warn!(id = account.id, "两步验证的密钥解不开：{err}");
            Locked
        })?;
    let payload: Payload = serde_json::from_slice(&plain).map_err(|_| {
        // 不印解析错误：里面可能带着原文的一截
        tracing::warn!(id = account.id, "两步验证的密文解开了，内容不对");
        Locked
    })?;
    let text = Zeroizing::new(payload.secret);
    if payload.uid != account.uid {
        tracing::warn!(id = account.id, "两步验证的密文不是这一条的");
        return Err(Locked);
    }
    base64::engine::general_purpose::STANDARD
        .decode(text.as_bytes())
        .map(Secret::new)
        .map_err(|_| Locked)
}

/// 这一条的密钥打不开（换了电脑、钥匙串重置过、文件坏了）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locked;

impl From<Locked> for AppError {
    fn from(_: Locked) -> Self {
        AppError::msg("这台电脑打不开它的密钥。用备份文件恢复，或到网站上重新绑定")
    }
}

/// 有打不开的时候：是系统这会儿不肯给（用户在钥匙串弹框里点了拒绝，过会儿还能再试），
/// 还是那份密文真的解不开了。能加密新东西 = 系统是肯给的
pub fn refused(sealer: &dyn Sealer) -> bool {
    sealer.seal(b"probe").is_err()
}

// ───────────────────────── 加 ─────────────────────────

/// 要加进来的一个
#[derive(Clone, Debug)]
pub struct NewAccount {
    pub entry: Entry,
    pub hosts: Vec<String>,
    pub apps: Vec<String>,
    /// 从备份里来的才有：上次什么时候用过、什么时候加的
    pub last_used_at: Option<i64>,
    pub created_at: Option<i64>,
    /// 从备份里来的才有：当时那一行的编号。打不开的那一行就靠它认出来
    pub uid: Option<String>,
}

impl NewAccount {
    pub fn new(entry: Entry, hosts: Vec<String>) -> Self {
        Self {
            entry,
            hosts,
            apps: Vec::new(),
            last_used_at: None,
            created_at: None,
            uid: None,
        }
    }
}

/// 加完的结果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    New(i64),
    /// 密钥一样的已经有了，没动它
    Exists(i64),
    /// 密钥一样的在「最近删除」里，放回来了
    Restored(i64),
}

impl Added {
    pub fn id(self) -> i64 {
        match self {
            Self::New(id) | Self::Exists(id) | Self::Restored(id) => id,
        }
    }
    pub fn is_change(self) -> bool {
        !matches!(self, Self::Exists(_))
    }
}

/// 加几个。密钥字节一样就算同一个：不重复加，也不改已有的。要么全加进去，要么一个都不加
pub fn add(db: &Db, sealer: &dyn Sealer, items: Vec<NewAccount>) -> AppResult<Vec<Added>> {
    let rows = db.with(|c| all(c))?;
    // 锁已经放开，下面才解密、加密
    let known: Vec<(&Account, Result<Secret, Locked>)> =
        rows.iter().map(|a| (a, unseal(sealer, a))).collect();
    enum Plan {
        Insert { item: Box<NewAccount>, uid: String, sealed: Vec<u8>, replaces: Option<i64>, sort: Option<i64> },
        Keep(i64),
        Restore(i64),
        /// 这一批里前面第几个就是它（一张码里同一个密钥写了两遍）
        Same(usize),
    }
    let mut plans: Vec<Plan> = Vec::with_capacity(items.len());
    let mut fresh: Vec<(Secret, usize)> = Vec::new();
    // 这一批里已经顶掉的打不开的行、已经用掉的编号
    let mut replaced: HashSet<i64> = HashSet::new();
    let mut taken: HashSet<String> = rows.iter().map(|a| a.uid.clone()).collect();
    for mut item in items {
        let same = |deleted: bool| {
            known.iter().find(|(a, s)| {
                a.deleted_at.is_some() == deleted && s.as_ref().is_ok_and(|s| *s == item.entry.secret)
            })
        };
        if let Some((a, _)) = same(false) {
            plans.push(Plan::Keep(a.id));
        } else if let Some((a, _)) = same(true) {
            plans.push(Plan::Restore(a.id));
        } else if let Some((_, at)) = fresh.iter().find(|(s, _)| *s == item.entry.secret) {
            plans.push(Plan::Same(*at));
        } else {
            // 备份里的这一个，在表里还有一行打不开的：新加一行顶上它的位置，打不开的那行挪进
            // 「最近删除」。不直接覆盖它的密文：万一哪天又打得开了，30 天内还找得回来
            let stale = item
                .uid
                .as_deref()
                .and_then(|uid| locked_twin(&known, &replaced, uid, &item.entry));
            if let Some(old) = stale {
                replaced.insert(old.id);
                // 计数是明着存的，比备份那时新：接着它走，不然会把用过的码再给一遍，网站不认
                item.entry.counter = item.entry.counter.max(old.counter);
            }
            // 编号能沿用备份里的就沿用：下次钥匙串又坏了，还拿这份文件恢复时认得出是同一个
            let uid = item
                .uid
                .take()
                .filter(|uid| !taken.contains(uid))
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            taken.insert(uid.clone());
            let sealed = seal(sealer, &uid, &item.entry.secret)?;
            fresh.push((item.entry.secret.clone(), plans.len()));
            plans.push(Plan::Insert {
                item: Box::new(item),
                uid,
                sealed,
                replaces: stale.map(|a| a.id),
                sort: stale.map(|a| a.sort_order),
            });
        }
    }
    db.with(|conn| {
        let tx = conn.transaction()?;
        let now = now_ms();
        let mut out: Vec<Added> = Vec::with_capacity(plans.len());
        for plan in &plans {
            out.push(match plan {
                // 解密的这会儿（可能在等用户点钥匙串的框）那一行可能刚被删了：不能告诉用户「已经有了」
                Plan::Keep(id) | Plan::Restore(id) => match is_deleted(&tx, *id)? {
                    Some(false) => Added::Exists(*id),
                    Some(true) => {
                        restore(&tx, *id)?;
                        Added::Restored(*id)
                    }
                    None => return Err(AppError::msg("没加进去，再试一次")),
                },
                Plan::Same(at) => Added::Exists(out.get(*at).map_or(0, |a: &Added| a.id())),
                Plan::Insert { item, uid, sealed, replaces, sort } => {
                    let sort = match sort {
                        Some(sort) => *sort,
                        None => next_sort(&tx)?,
                    };
                    let id = insert(&tx, item, uid, sealed, sort, now)?;
                    if let Some(old) = replaces {
                        remove(&tx, *old)?;
                    }
                    Added::New(id)
                }
            });
        }
        tx.commit()?;
        Ok(out)
    })
}

/// 这一行在「最近删除」里没有。没有这一行是 None
fn is_deleted(conn: &Connection, id: i64) -> AppResult<Option<bool>> {
    Ok(conn
        .query_row("SELECT deleted_at IS NOT NULL FROM totp_accounts WHERE id = ?1", [id], |r| r.get(0))
        .optional()?)
}

/// 备份里的这一个是表里哪一行打不开的：先看编号；编号对不上的（那一行是在备份之后重新加的、
/// 或者从备份恢复过一次），服务、账号、种类都一样也算
fn locked_twin<'a>(
    known: &[(&'a Account, Result<Secret, Locked>)],
    replaced: &HashSet<i64>,
    uid: &str,
    entry: &Entry,
) -> Option<&'a Account> {
    let locked = || {
        known
            .iter()
            .filter(|(a, s)| s.is_err() && a.deleted_at.is_none() && !replaced.contains(&a.id))
            .map(|(a, _)| *a)
    };
    locked().find(|a| a.uid == uid).or_else(|| {
        locked().find(|a| {
            !(a.issuer.is_empty() && a.account.is_empty())
                && (a.issuer.as_str(), a.account.as_str(), a.kind) == (entry.issuer.as_str(), entry.account.as_str(), entry.kind)
        })
    })
}

fn next_sort(conn: &Connection) -> AppResult<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM totp_accounts",
        [],
        |r| r.get(0),
    )?)
}

fn insert(conn: &Connection, item: &NewAccount, uid: &str, sealed: &[u8], sort: i64, now: i64) -> AppResult<i64> {
    let e = &item.entry;
    conn.execute(
        "INSERT INTO totp_accounts(uid, issuer, account, kind, algorithm, digits, period, counter, secret, hosts, apps,
                                   sort_order, last_used_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            uid,
            e.issuer,
            e.account,
            e.kind.name(),
            e.algorithm.name(),
            e.digits,
            e.period,
            i64::try_from(e.counter).unwrap_or(i64::MAX),
            sealed,
            serde_json::to_string(&item.hosts)?,
            serde_json::to_string(&item.apps)?,
            sort,
            item.last_used_at,
            item.created_at.unwrap_or(now),
            now,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

// ───────────────────────── 改 ─────────────────────────

pub fn update(conn: &Connection, id: i64, issuer: &str, account: &str, hosts: &[String], apps: Option<&[String]>) -> AppResult<()> {
    let changed = conn.execute(
        "UPDATE totp_accounts SET issuer = ?2, account = ?3, hosts = ?4, apps = COALESCE(?5, apps), updated_at = ?6
         WHERE id = ?1",
        params![
            id,
            issuer,
            account,
            serde_json::to_string(hosts)?,
            apps.map(serde_json::to_string).transpose()?,
            now_ms(),
        ],
    )?;
    if changed == 0 {
        return Err(AppError::NotFound("两步验证".into()));
    }
    Ok(())
}

/// 按给的顺序排。没给到的（页面拿到列表之后又加了一个）保持原来的先后，排在后面
pub fn reorder(conn: &mut Connection, ids: &[i64]) -> AppResult<()> {
    let tx = conn.transaction()?;
    let current: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM totp_accounts ORDER BY sort_order, id")?;
        let rows = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        rows
    };
    let listed: HashSet<i64> = ids.iter().copied().collect();
    let order = ids
        .iter()
        .copied()
        .chain(current.into_iter().filter(|id| !listed.contains(id)));
    for (at, id) in order.enumerate() {
        tx.execute(
            "UPDATE totp_accounts SET sort_order = ?2 WHERE id = ?1",
            params![id, at as i64 + 1],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// 挪进「最近删除」
pub fn remove(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE totp_accounts SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
        params![id, now_ms()],
    )?;
    Ok(())
}

pub fn restore(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE totp_accounts SET deleted_at = NULL, updated_at = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// 彻底删掉。只能删已经在「最近删除」里的：误调一次也不会让还在用的没了
pub fn purge(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "DELETE FROM totp_accounts WHERE id = ?1 AND deleted_at IS NOT NULL",
        [id],
    )?;
    Ok(())
}

/// 清掉删了太久的，返回清了几个
pub fn purge_before(conn: &Connection, before: i64) -> AppResult<usize> {
    Ok(conn.execute(
        "DELETE FROM totp_accounts WHERE deleted_at IS NOT NULL AND deleted_at < ?1",
        [before],
    )?)
}

pub fn mark_used(conn: &Connection, id: i64) -> AppResult<()> {
    conn.execute(
        "UPDATE totp_accounts SET last_used_at = ?2 WHERE id = ?1",
        params![id, now_ms()],
    )?;
    Ok(())
}

/// 按次数的：给下一个码。**计数先落库再把码给出去**：反过来的话，写库失败、程序退出会让同一个码用两次，
/// 网站那边不认，用户也不知道为什么
pub fn hotp_next(db: &Db, sealer: &dyn Sealer, id: i64) -> AppResult<String> {
    // 同时点两下：后写的那个会发现计数已经变了，重来一次
    for _ in 0..5 {
        let account = db.with(|c| get(c, id))?;
        if account.kind != Kind::Hotp {
            return Err(AppError::msg("这一个是按时间变的"));
        }
        let secret = unseal(sealer, &account)?;
        let taken = db.with(|c| {
            Ok(c.execute(
                "UPDATE totp_accounts SET counter = counter + 1, last_used_at = ?3 WHERE id = ?1 AND counter = ?2",
                params![id, i64::try_from(account.counter).unwrap_or(i64::MAX), now_ms()],
            )?)
        })?;
        if taken == 1 {
            return Ok(code::hotp(account.algorithm, &secret, account.counter, account.digits));
        }
    }
    Err(AppError::msg("没能取到验证码，再点一次试试"))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::totp::uri::decode_secret;

    /// 假的加解密（不碰钥匙串）。`key` 不一样就解不开，像换了台电脑
    pub struct Fake {
        pub key: u8,
    }

    impl Sealer for Fake {
        fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>> {
            Ok([vec![self.key], plain.iter().map(|b| b ^ 0x5a).collect()].concat())
        }
        fn open(&self, sealed: &[u8]) -> AppResult<Vec<u8>> {
            match sealed.split_first() {
                Some((key, body)) if *key == self.key => Ok(body.iter().map(|b| b ^ 0x5a).collect()),
                _ => Err(AppError::msg("解密失败")),
            }
        }
    }

    pub const HERE: Fake = Fake { key: 1 };
    pub const ELSEWHERE: Fake = Fake { key: 2 };

    pub fn entry(issuer: &str, secret: &str) -> Entry {
        Entry {
            issuer: issuer.into(),
            account: "me".into(),
            kind: Kind::Totp,
            algorithm: Algorithm::Sha1,
            digits: 6,
            period: 30,
            counter: 0,
            secret: decode_secret(secret).unwrap(),
        }
    }

    pub const KEY_A: &str = "JBSWY3DPEHPK3PXP";
    pub const KEY_B: &str = "GEZDGNBVGY3TQOJQ";
    pub const KEY_C: &str = "MFRGGZDFMZTWQ2LK";

    fn plus(db: &Db, sealer: &dyn Sealer, issuer: &str, secret: &str) -> Added {
        add(db, sealer, vec![NewAccount::new(entry(issuer, secret), vec![])]).unwrap()[0]
    }

    fn live(db: &Db) -> Vec<Account> {
        db.with(|c| all(c)).unwrap().into_iter().filter(|a| a.deleted_at.is_none()).collect()
    }

    #[test]
    fn stored_encrypted_and_read_back() {
        let db = Db::open_in_memory().unwrap();
        let id = plus(&db, &HERE, "GitHub", KEY_A).id();
        let row = db.with(|c| get(c, id)).unwrap();
        assert_eq!((row.issuer.as_str(), row.account.as_str()), ("GitHub", "me"));
        assert!(!String::from_utf8_lossy(&row.sealed).contains("SGVsbG8h"), "存的是明文");
        assert_eq!(unseal(&HERE, &row), Ok(decode_secret(KEY_A).unwrap()));
        assert!(db.with(|c| any(c)).unwrap());
    }

    /// 加解密的时候数据库锁是放开的
    #[test]
    fn the_database_is_free_while_sealing() {
        struct Probe<'a>(&'a Db);
        impl Sealer for Probe<'_> {
            fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>> {
                self.0.with(|_| Ok(()))?;
                HERE.seal(plain)
            }
            fn open(&self, sealed: &[u8]) -> AppResult<Vec<u8>> {
                self.0.with(|_| Ok(()))?;
                HERE.open(sealed)
            }
        }
        // 锁不可重入：加解密时还拿着锁的话，这个测试会卡住不动
        let db = Db::open_in_memory().unwrap();
        plus(&db, &Probe(&db), "A", KEY_A);
        plus(&db, &Probe(&db), "B", KEY_B);
        let mut e = entry("C", KEY_C);
        e.kind = Kind::Hotp;
        let id = add(&db, &Probe(&db), vec![NewAccount::new(e, vec![])]).unwrap()[0].id();
        hotp_next(&db, &Probe(&db), id).unwrap();
    }

    #[test]
    fn a_locked_row_stays_and_is_reported() {
        let db = Db::open_in_memory().unwrap();
        let id = plus(&db, &HERE, "GitHub", KEY_A).id();
        let row = db.with(|c| get(c, id)).unwrap();
        // 换了电脑
        assert_eq!(unseal(&ELSEWHERE, &row), Err(Locked));
        // 密文坏了一个字节
        let mut bad = row.clone();
        *bad.sealed.last_mut().unwrap() ^= 0xff;
        assert_eq!(unseal(&HERE, &bad), Err(Locked));
        // 两行的密文对调
        let other = plus(&db, &HERE, "Google", KEY_B).id();
        let mut swapped = db.with(|c| get(c, other)).unwrap();
        swapped.sealed = row.sealed.clone();
        assert_eq!(unseal(&HERE, &swapped), Err(Locked));
        // 一直都在，密文没动过
        assert_eq!(db.with(|c| get(c, id)).unwrap(), row);
        assert!(!refused(&HERE));
    }

    #[test]
    fn the_same_secret_is_added_once() {
        let db = Db::open_in_memory().unwrap();
        let id = plus(&db, &HERE, "GitHub", KEY_A).id();
        // 名字不一样，密钥一样：还是同一个，名字也不改
        assert_eq!(plus(&db, &HERE, "GitHub 2", KEY_A), Added::Exists(id));
        assert_eq!(live(&db)[0].issuer, "GitHub");
        // 一批里重复的
        let twice = vec![
            NewAccount::new(entry("X", KEY_B), vec![]),
            NewAccount::new(entry("X", KEY_B), vec![]),
        ];
        let added = add(&db, &HERE, twice).unwrap();
        assert_eq!(added[1], Added::Exists(added[0].id()));
        assert_eq!(live(&db).len(), 2);
        // 在「最近删除」里的：放回来，不另加一个
        db.with(|c| remove(c, id)).unwrap();
        assert_eq!(live(&db).len(), 1);
        assert_eq!(plus(&db, &HERE, "GitHub", KEY_A), Added::Restored(id));
        assert_eq!(live(&db).len(), 2);
    }

    /// 解密的那会儿，原来那一行被删了、彻底删了：不能说「已经有了」，用户会以为存着呢
    #[test]
    fn a_row_that_vanishes_meanwhile_is_not_called_saved() {
        struct Meddler<'a>(&'a Db, &'a str);
        impl Sealer for Meddler<'_> {
            fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>> {
                HERE.seal(plain)
            }
            fn open(&self, sealed: &[u8]) -> AppResult<Vec<u8>> {
                self.0.with(|c| Ok(c.execute(self.1, [])?))?;
                HERE.open(sealed)
            }
        }
        let again = |db: &Db, sql: &str| add(db, &Meddler(db, sql), vec![NewAccount::new(entry("GitHub", KEY_A), vec![])]);
        let db = Db::open_in_memory().unwrap();
        let id = plus(&db, &HERE, "GitHub", KEY_A).id();
        // 挪进了「最近删除」：放回来
        assert_eq!(again(&db, "UPDATE totp_accounts SET deleted_at = 1").unwrap(), [Added::Restored(id)]);
        assert_eq!(live(&db).len(), 1);
        // 彻底没了：明说没加进去，再点一次就好
        assert!(again(&db, "DELETE FROM totp_accounts").is_err());
        assert!(matches!(plus(&db, &HERE, "GitHub", KEY_A), Added::New(_)));
    }

    #[test]
    fn nothing_is_written_when_sealing_fails() {
        struct Refuses;
        impl Sealer for Refuses {
            fn seal(&self, plain: &[u8]) -> AppResult<Vec<u8>> {
                // 第一个还行，第二个不给了
                if String::from_utf8_lossy(plain).contains("MTIzNDU2Nzg5MA") {
                    return Err(AppError::msg("读取钥匙串失败"));
                }
                HERE.seal(plain)
            }
            fn open(&self, _: &[u8]) -> AppResult<Vec<u8>> {
                Err(AppError::msg("读取钥匙串失败"))
            }
        }
        let db = Db::open_in_memory().unwrap();
        let two = vec![
            NewAccount::new(entry("A", KEY_A), vec![]),
            NewAccount::new(entry("B", KEY_B), vec![]),
        ];
        assert!(add(&db, &Refuses, two).is_err());
        assert!(live(&db).is_empty());
    }

    #[test]
    fn restoring_a_backup_replaces_the_locked_row_without_destroying_it() {
        let db = Db::open_in_memory().unwrap();
        let first = plus(&db, &ELSEWHERE, "GitHub", KEY_A).id();
        plus(&db, &ELSEWHERE, "Google", KEY_B);
        let old = db.with(|c| get(c, first)).unwrap();
        let item = NewAccount {
            uid: Some(old.uid.clone()),
            ..NewAccount::new(entry("GitHub", KEY_A), vec![])
        };
        let added = add(&db, &HERE, vec![item]).unwrap()[0];
        assert!(matches!(added, Added::New(_)));
        let rows = live(&db);
        // 顶在原来的位置上，打不开的那行进了「最近删除」，密文原样留着
        assert_eq!((rows[0].id, rows.len()), (added.id(), 2));
        assert!(unseal(&HERE, &rows[0]).is_ok());
        let kept = db.with(|c| get(c, first)).unwrap();
        assert!(kept.deleted_at.is_some());
        assert_eq!(kept.sealed, old.sealed);
    }

    /// 同一份备份能用不止一次：钥匙串坏了、恢复、又坏了、再恢复，每次都是顶上去，不会越恢复越多
    #[test]
    fn the_same_backup_works_again_after_a_second_reset() {
        let third = Fake { key: 3 };
        let db = Db::open_in_memory().unwrap();
        let mut bank = entry("银行", KEY_B);
        bank.kind = Kind::Hotp;
        let backup = || {
            [entry("GitHub", KEY_A), bank.clone()]
                .into_iter()
                .zip(["aaa", "bbb"])
                .map(|(e, uid)| NewAccount { uid: Some(uid.into()), ..NewAccount::new(e, vec![]) })
                .collect::<Vec<_>>()
        };
        add(&db, &ELSEWHERE, backup()).unwrap();
        // 编号沿用备份里的
        assert_eq!(live(&db).iter().map(|a| a.uid.as_str()).collect::<Vec<_>>(), ["aaa", "bbb"]);
        // 备份之后又用掉了七个码
        db.with(|c| Ok(c.execute("UPDATE totp_accounts SET counter = 7 WHERE uid = 'bbb'", [])?)).unwrap();
        for sealer in [&HERE, &third] {
            let added = add(&db, sealer, backup()).unwrap();
            assert!(added.iter().all(|a| matches!(a, Added::New(_))));
            let rows = live(&db);
            assert_eq!(rows.iter().map(|a| a.issuer.as_str()).collect::<Vec<_>>(), ["GitHub", "银行"]);
            assert!(rows.iter().all(|a| unseal(sealer, a).is_ok()));
            // 接着打不开的那一行往下走，不回到备份那时的计数
            assert_eq!(rows[1].counter, 7);
        }
        // 两行名字一样、都打不开：各顶各的
        let db = Db::open_in_memory().unwrap();
        let two = || {
            [KEY_A, KEY_B]
                .map(|k| NewAccount { uid: Some(format!("x{k}")), ..NewAccount::new(entry("GitHub", k), vec![]) })
                .to_vec()
        };
        plus(&db, &ELSEWHERE, "GitHub", KEY_A);
        plus(&db, &ELSEWHERE, "GitHub", KEY_B);
        add(&db, &HERE, two()).unwrap();
        assert_eq!(live(&db).len(), 2);
        assert!(live(&db).iter().all(|a| unseal(&HERE, a).is_ok()));
        // 文件里两个写着同一个编号：第二个另给一个，不会整份都加不进去
        let db = Db::open_in_memory().unwrap();
        let same = [KEY_A, KEY_B]
            .map(|k| NewAccount { uid: Some("same".into()), ..NewAccount::new(entry(k, k), vec![]) })
            .to_vec();
        add(&db, &HERE, same).unwrap();
        assert_eq!(live(&db).len(), 2);
        assert!(live(&db).iter().all(|a| unseal(&HERE, a).is_ok()));
    }

    #[test]
    fn ordering_editing_and_deleting() {
        let db = Db::open_in_memory().unwrap();
        let [a, b, c] = [("A", KEY_A), ("B", KEY_B), ("C", KEY_C)].map(|(n, k)| plus(&db, &HERE, n, k).id());
        let ids = || live(&db).iter().map(|x| x.id).collect::<Vec<_>>();
        assert_eq!(ids(), [a, b, c]);
        db.with(|conn| reorder(conn, &[c, a])).unwrap();
        assert_eq!(ids(), [c, a, b]);

        db.with(|conn| update(conn, a, "新名字", "acc", &["a.com".into()], None)).unwrap();
        let row = db.with(|conn| get(conn, a)).unwrap();
        assert_eq!((row.issuer.as_str(), row.hosts.as_slice()), ("新名字", &["a.com".to_string()][..]));
        assert!(db.with(|conn| update(conn, 999, "", "", &[], None)).is_err());

        // 还在用的不能直接彻底删
        db.with(|conn| purge(conn, a)).unwrap();
        assert_eq!(ids().len(), 3);
        db.with(|conn| remove(conn, a)).unwrap();
        assert_eq!(ids(), [c, b]);
        // 没到 30 天的不清
        assert_eq!(db.with(|conn| purge_before(conn, now_ms() - 1000)).unwrap(), 0);
        db.with(|conn| restore(conn, a)).unwrap();
        assert_eq!(ids(), [c, a, b]);
        db.with(|conn| remove(conn, a)).unwrap();
        assert_eq!(db.with(|conn| purge_before(conn, now_ms() + 1000)).unwrap(), 1);
        assert!(db.with(|conn| get(conn, a)).is_err());
    }

    #[test]
    fn counter_moves_before_the_code_is_given() {
        let db = Db::open_in_memory().unwrap();
        let mut e = entry("银行", "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        e.kind = Kind::Hotp;
        let id = add(&db, &HERE, vec![NewAccount::new(e, vec![])]).unwrap()[0].id();
        // RFC 4226 的前三个
        for want in ["755224", "287082", "359152"] {
            assert_eq!(hotp_next(&db, &HERE, id).unwrap(), want);
        }
        assert_eq!(db.with(|c| get(c, id)).unwrap().counter, 3);
        // 打不开的时候不动计数
        assert!(hotp_next(&db, &ELSEWHERE, id).is_err());
        assert_eq!(db.with(|c| get(c, id)).unwrap().counter, 3);
        let timed = plus(&db, &HERE, "GitHub", KEY_A).id();
        assert!(hotp_next(&db, &HERE, timed).is_err());
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let item = NewAccount::new(entry("GitHub", KEY_A), vec![]);
        let text = format!("{item:?}");
        assert!(text.contains("GitHub") && !text.contains(KEY_A) && !text.contains("72, 101"), "{text}");
    }
}
