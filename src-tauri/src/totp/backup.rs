//! 两步验证的备份。两种：
//!
//! - **备份文件**（用户在设置里导出）：用密码加密，换电脑、重装系统都能用它恢复。这台电脑的加密绑定本机，
//!   本机的密钥一丢就再也解不开，所以这是唯一真正保险的一份
//! - **本机副本** `totp.bak`（自动）：整张表原样写一份，里面仍是本机密文。数据库坏了被重建、
//!   断电丢了最后几笔、被换成了旧的那份时，靠它把少了的补回来

use std::path::Path;

use base64::Engine;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::code::{digits_ok, period_ok, secret_ok, Algorithm, Kind, Secret};
use super::sites;
use super::store::{self, Account, Added, NewAccount, Sealer};
use super::uri::{tidy, Entry};
use crate::error::{AppError, AppResult};
use crate::storage::{now_ms, Db};
use crate::sync::crypto::{self, KdfParams};

/// 备份文件的扩展名
pub const EXTENSION: &str = "datototp";
/// 本机副本的文件名（在数据目录里）
pub const LOCAL_COPY: &str = "totp.bak";
/// 密码至少几位。文件可能被放到网盘、发给自己，密码太短等于没加密
pub const MIN_PASSWORD: usize = 8;
/// 备份文件最大多少：几千个账号也到不了 1 MB
const MAX_FILE: u64 = 4 * 1024 * 1024;

const FORMAT: &str = "dato-ocr-totp";
/// 绑定用途：别的功能加密的东西挪过来解不开
const AAD: &[u8] = b"dato-ocr/totp-backup/1";
const WRONG: &str = "密码不对，或文件坏了";
const NOT_OURS: &str = "这不是 DATO OCR 的两步验证备份文件";

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

// ───────────────────────── 备份文件 ─────────────────────────

/// 外面这层是明的：怎么从密码算出密钥、什么时候导出的。账号名、密钥都在 `data` 里，加密的
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    format: String,
    version: u32,
    created_at: i64,
    kdf: KdfParams,
    salt: String,
    data: String,
}

#[derive(Serialize, Deserialize)]
struct Contents {
    accounts: Vec<Item>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    #[serde(default)]
    uid: String,
    issuer: String,
    account: String,
    kind: Kind,
    algorithm: Algorithm,
    digits: u32,
    period: u32,
    #[serde(default)]
    counter: u64,
    secret: String,
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default)]
    apps: Vec<String>,
    #[serde(default)]
    last_used_at: Option<i64>,
    #[serde(default)]
    created_at: Option<i64>,
}

impl Drop for Item {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.secret);
    }
}

/// 导出的结果
#[derive(Debug, PartialEq, Eq)]
pub struct Exported {
    pub text: String,
    /// 写进去几个
    pub count: usize,
    /// 打不开、没能写进去的有几个（一定要告诉用户）
    pub locked: usize,
}

/// 全部没删的加密成一份文件的内容
pub fn export(db: &Db, sealer: &dyn Sealer, password: &str) -> AppResult<Exported> {
    export_with(db, sealer, password, KdfParams::default())
}

fn export_with(db: &Db, sealer: &dyn Sealer, password: &str, kdf: KdfParams) -> AppResult<Exported> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(AppError::msg("密码至少 8 位"));
    }
    let rows = db.with(|c| store::all(c))?;
    let mut accounts = Vec::new();
    let mut locked = 0;
    for row in rows.into_iter().filter(|a| a.deleted_at.is_none()) {
        match store::unseal(sealer, &row) {
            Ok(secret) => accounts.push(Item {
                uid: row.uid,
                issuer: row.issuer,
                account: row.account,
                kind: row.kind,
                algorithm: row.algorithm,
                digits: row.digits,
                period: row.period,
                counter: row.counter,
                secret: b64().encode(secret.bytes()),
                hosts: row.hosts,
                apps: row.apps,
                last_used_at: row.last_used_at,
                created_at: Some(row.created_at),
            }),
            Err(_) => locked += 1,
        }
    }
    let count = accounts.len();
    if count == 0 {
        return Err(AppError::msg(if locked > 0 {
            "这台电脑打不开以前存的密钥，没有能导出的"
        } else {
            "还没有两步验证，没有能导出的"
        }));
    }
    let salt = crypto::random_bytes(16);
    let key = Zeroizing::new(derive(password, &salt, kdf)?);
    let plain = Zeroizing::new(serde_json::to_vec(&Contents { accounts })?);
    let envelope = Envelope {
        format: FORMAT.into(),
        version: 1,
        created_at: now_ms(),
        kdf,
        salt: b64().encode(&salt),
        data: b64().encode(crypto::seal(&key, &plain, AAD)),
    };
    // 当场解一遍：导出的文件用不了，用户要到换电脑那天才会发现
    decrypt(&envelope, password)?;
    Ok(Exported {
        text: serde_json::to_string_pretty(&envelope)?,
        count,
        locked,
    })
}

/// 从密码算密钥。`crypto::password_key` 的报错说的是网盘、同步密码，换成这里的话
fn derive(password: &str, salt: &[u8], kdf: KdfParams) -> AppResult<crypto::SecretKey> {
    crypto::password_key(password, salt, kdf).map_err(|_| AppError::msg(WRONG))
}

fn decrypt(envelope: &Envelope, password: &str) -> AppResult<Contents> {
    let wrong = || AppError::msg(WRONG);
    let salt = b64().decode(&envelope.salt).map_err(|_| wrong())?;
    let data = b64().decode(&envelope.data).map_err(|_| wrong())?;
    let key = Zeroizing::new(derive(password, &salt, envelope.kdf)?);
    let plain = Zeroizing::new(crypto::open(&key, &data, AAD).map_err(|_| wrong())?);
    // 不带解析错误：里面可能有原文的一截
    serde_json::from_slice(&plain).map_err(|_| wrong())
}

/// 选了一个文件：先看是不是我们的，别等用户输完密码才说
pub fn check(text: &str) -> AppResult<()> {
    let envelope: Envelope = serde_json::from_str(text).map_err(|_| AppError::msg(NOT_OURS))?;
    if envelope.format != FORMAT {
        return Err(AppError::msg(NOT_OURS));
    }
    if envelope.version != 1 {
        return Err(AppError::msg("这个备份文件是更新的版本导出的，先更新 DATO OCR"));
    }
    Ok(())
}

/// 读备份文件
pub fn read_file(path: &Path) -> AppResult<String> {
    if std::fs::metadata(path)?.len() > MAX_FILE {
        return Err(AppError::msg(NOT_OURS));
    }
    let text = std::fs::read_to_string(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::InvalidData => AppError::msg(NOT_OURS),
        _ => err.into(),
    })?;
    check(&text)?;
    Ok(text)
}

/// 恢复的结果：每一个是新加的还是本来就有
pub fn import(db: &Db, sealer: &dyn Sealer, text: &str, password: &str) -> AppResult<Vec<Added>> {
    check(text)?;
    let envelope: Envelope = serde_json::from_str(text).map_err(|_| AppError::msg(NOT_OURS))?;
    let contents = decrypt(&envelope, password)?;
    let items = contents
        .accounts
        .iter()
        .map(|item| {
            let secret = b64().decode(&item.secret).map(Secret::new).map_err(|_| AppError::msg(WRONG))?;
            // 密码对得上说明没被改过，这里防的是以后的版本写了现在不认识的值
            if !secret_ok(&secret) || !digits_ok(item.digits) || !period_ok(item.period) {
                return Err(AppError::msg(WRONG));
            }
            Ok(NewAccount {
                entry: Entry {
                    issuer: tidy(&item.issuer),
                    account: tidy(&item.account),
                    kind: item.kind,
                    algorithm: item.algorithm,
                    digits: item.digits,
                    period: item.period,
                    counter: item.counter,
                    secret,
                },
                hosts: sites::normalize_hosts(&item.hosts),
                apps: sites::normalize_apps(&item.apps),
                last_used_at: item.last_used_at,
                created_at: item.created_at,
                uid: Some(item.uid.clone()).filter(|u| !u.is_empty()),
            })
        })
        .collect::<AppResult<Vec<_>>>()?;
    store::add(db, sealer, items)
}

/// 先写到旁边、再改名过去：写到一半断电、磁盘满了，原来那份还是好的
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    // 带上进程号：两个程序共用一个数据目录、同时在写时，不能写进同一个临时文件里搅成一团
    name.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(name);
    let written = std::fs::File::create(&temp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

// ───────────────────────── 本机副本 ─────────────────────────

#[derive(Serialize, Deserialize)]
struct LocalCopy {
    version: u32,
    rows: Vec<LocalRow>,
}

/// 表里的一行原样（`secret` 仍是本机的密文）
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalRow {
    uid: String,
    issuer: String,
    account: String,
    kind: Kind,
    algorithm: Algorithm,
    digits: u32,
    period: u32,
    counter: u64,
    secret: String,
    hosts: Vec<String>,
    apps: Vec<String>,
    sort_order: i64,
    last_used_at: Option<i64>,
    created_at: i64,
    deleted_at: Option<i64>,
}

impl From<Account> for LocalRow {
    fn from(a: Account) -> Self {
        Self {
            uid: a.uid,
            issuer: a.issuer,
            account: a.account,
            kind: a.kind,
            algorithm: a.algorithm,
            digits: a.digits,
            period: a.period,
            counter: a.counter,
            secret: b64().encode(&a.sealed),
            hosts: a.hosts,
            apps: a.apps,
            sort_order: a.sort_order,
            last_used_at: a.last_used_at,
            created_at: a.created_at,
            deleted_at: a.deleted_at,
        }
    }
}

/// 把整张表写一份。每次增删改之后调。不解密，不碰钥匙串
pub fn write_local(db: &Db, path: &Path) -> AppResult<()> {
    let rows: Vec<LocalRow> = db.with(|c| store::all(c))?.into_iter().map(Into::into).collect();
    if rows.is_empty() {
        // 用户把最后一个也彻底删了：副本里也不能留着，不然下次启动又冒出来
        return match std::fs::remove_file(path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        };
    }
    write_atomic(path, &serde_json::to_vec(&LocalCopy { version: 1, rows })?)?;
    Ok(())
}

/// 副本里有、表里没有的，补回表里；表里有的不动。返回补了几个。每次启动做一次。
///
/// 副本是每次增删改之后写的，正常时两边一样。副本里多出来，就是表丢了东西：数据库坏了被重建、
/// 刚加完就断电（数据库平时不逐笔刷到盘上，副本是刷的）、数据库文件被换成了以前的一份。
/// 反过来的代价很小：彻底删掉之后副本没写成（磁盘满了），下次启动会再冒出来一次
pub fn restore_local(db: &Db, path: &Path) -> AppResult<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let copy: LocalCopy = match serde_json::from_slice(&std::fs::read(path)?) {
        Ok(copy) => copy,
        Err(err) => {
            // 读不懂（文件坏了、以后的版本写的）：挪到旁边留着。不挪的话，用户再加一个就把它盖掉了
            let mut aside = path.as_os_str().to_os_string();
            aside.push(".broken");
            let _ = std::fs::rename(path, &aside);
            return Err(err.into());
        }
    };
    db.with(|conn| {
        let tx = conn.transaction()?;
        let mut count = 0;
        for row in &copy.rows {
            let counter = i64::try_from(row.counter).unwrap_or(i64::MAX);
            // 按次数的只会往上走：表里的比副本旧，说明最后几次没存住，不跟上会把用过的码再给一遍
            tx.execute(
                "UPDATE totp_accounts SET counter = ?2 WHERE uid = ?1 AND counter < ?2",
                rusqlite::params![row.uid, counter],
            )?;
            let Ok(sealed) = b64().decode(&row.secret) else {
                continue;
            };
            count += tx.execute(
                "INSERT OR IGNORE INTO totp_accounts(uid, issuer, account, kind, algorithm, digits, period, counter,
                     secret, hosts, apps, sort_order, last_used_at, created_at, updated_at, deleted_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                rusqlite::params![
                    row.uid,
                    row.issuer,
                    row.account,
                    row.kind.name(),
                    row.algorithm.name(),
                    row.digits,
                    row.period,
                    counter,
                    sealed,
                    serde_json::to_string(&row.hosts)?,
                    serde_json::to_string(&row.apps)?,
                    row.sort_order,
                    row.last_used_at,
                    row.created_at,
                    now_ms(),
                    row.deleted_at,
                ],
            )?;
        }
        tx.commit()?;
        Ok(count)
    })
}

#[cfg(test)]
mod tests {
    use super::super::store::tests::{entry, ELSEWHERE, HERE, KEY_A, KEY_B, KEY_C};
    use super::*;

    /// 真的参数一次要半秒，测试里用最小的
    const QUICK: KdfParams = KdfParams { m: 8, t: 1, p: 1 };
    const PASSWORD: &str = "correct horse";

    fn filled() -> Db {
        let db = Db::open_in_memory().unwrap();
        let mut hotp = entry("银行", KEY_B);
        hotp.kind = Kind::Hotp;
        hotp.counter = 9;
        let items = vec![
            NewAccount::new(entry("GitHub", KEY_A), vec!["github.com".into()]),
            NewAccount::new(hotp, vec![]),
        ];
        store::add(&db, &HERE, items).unwrap();
        db
    }

    fn live(db: &Db) -> Vec<Account> {
        db.with(|c| store::all(c)).unwrap().into_iter().filter(|a| a.deleted_at.is_none()).collect()
    }

    #[test]
    fn a_backup_opens_on_another_computer() {
        let file = export_with(&filled(), &HERE, PASSWORD, QUICK).unwrap();
        assert_eq!((file.count, file.locked), (2, 0));
        // 文件里看不到任何一个名字、密钥
        for leak in ["GitHub", "银行", "github.com", KEY_A, "SGVsbG8h"] {
            assert!(!file.text.contains(leak), "{leak}");
        }
        let there = Db::open_in_memory().unwrap();
        let added = import(&there, &ELSEWHERE, &file.text, PASSWORD).unwrap();
        assert!(added.iter().all(|a| matches!(a, Added::New(_))));
        let rows = live(&there);
        assert_eq!((rows[0].issuer.as_str(), rows[0].hosts.as_slice()), ("GitHub", &["github.com".to_string()][..]));
        assert_eq!((rows[1].kind, rows[1].counter), (Kind::Hotp, 9));
        assert_eq!(store::unseal(&ELSEWHERE, &rows[0]).unwrap(), entry("", KEY_A).secret);
        // 再恢复一次：都有了，一个不多
        let again = import(&there, &ELSEWHERE, &file.text, PASSWORD).unwrap();
        assert!(again.iter().all(|a| !a.is_change()));
        assert_eq!(live(&there).len(), 2);
    }

    #[test]
    fn merging_never_touches_what_is_already_there() {
        let file = export_with(&filled(), &HERE, PASSWORD, QUICK).unwrap();
        let db = Db::open_in_memory().unwrap();
        store::add(
            &db,
            &HERE,
            vec![
                NewAccount::new(entry("自己起的名字", KEY_A), vec![]),
                NewAccount::new(entry("别的", KEY_C), vec![]),
            ],
        )
        .unwrap();
        import(&db, &HERE, &file.text, PASSWORD).unwrap();
        let names: Vec<_> = live(&db).into_iter().map(|a| a.issuer).collect();
        assert_eq!(names, ["自己起的名字", "别的", "银行"]);
    }

    #[test]
    fn wrong_password_or_damaged_file() {
        let file = export_with(&filled(), &HERE, PASSWORD, QUICK).unwrap();
        let db = Db::open_in_memory().unwrap();
        let fails = |text: &str, password: &str| import(&db, &HERE, text, password).unwrap_err().to_string();
        assert_eq!(fails(&file.text, "wrong horse"), WRONG);
        assert_eq!(fails(&file.text, ""), WRONG);
        // 改了密文里的一个字节、换了盐、把参数改成天文数字
        let change = |f: &dyn Fn(&mut Envelope)| {
            let mut e: Envelope = serde_json::from_str(&file.text).unwrap();
            f(&mut e);
            serde_json::to_string(&e).unwrap()
        };
        let flipped = change(&|e| {
            let mut data = b64().decode(&e.data).unwrap();
            *data.last_mut().unwrap() ^= 1;
            e.data = b64().encode(data);
        });
        assert_eq!(fails(&flipped, PASSWORD), WRONG);
        assert_eq!(fails(&change(&|e| e.salt = b64().encode([0u8; 16])), PASSWORD), WRONG);
        assert_eq!(fails(&change(&|e| e.kdf.m = u32::MAX), PASSWORD), WRONG);
        assert_eq!(fails(&change(&|e| e.data = "*".into()), PASSWORD), WRONG);
        assert_eq!(fails("{}", PASSWORD), NOT_OURS);
        assert_eq!(fails("随便一个文件", PASSWORD), NOT_OURS);
        assert_eq!(fails(&change(&|e| e.format = "x".into()), PASSWORD), NOT_OURS);
        assert!(fails(&change(&|e| e.version = 2), PASSWORD).contains("更新"));
        assert!(live(&db).is_empty());
    }

    #[test]
    fn export_says_what_it_left_out() {
        let db = filled();
        store::add(&db, &ELSEWHERE, vec![NewAccount::new(entry("打不开的", KEY_C), vec![])]).unwrap();
        let file = export_with(&db, &HERE, PASSWORD, QUICK).unwrap();
        assert_eq!((file.count, file.locked), (2, 1));
        // 删掉的不导出
        let first = live(&db)[0].id;
        db.with(|c| store::remove(c, first)).unwrap();
        assert_eq!(export_with(&db, &HERE, PASSWORD, QUICK).unwrap().count, 1);

        assert!(export_with(&db, &HERE, "1234567", QUICK).is_err());
        assert!(export_with(&Db::open_in_memory().unwrap(), &HERE, PASSWORD, QUICK).is_err());
        let locked = Db::open_in_memory().unwrap();
        store::add(&locked, &ELSEWHERE, vec![NewAccount::new(entry("x", KEY_A), vec![])]).unwrap();
        assert!(export_with(&locked, &HERE, PASSWORD, QUICK).unwrap_err().to_string().contains("打不开"));
    }

    /// 刚加完就断电、数据库被换成了旧的一份：表里不是空的，可是少了。少的补回来，剩下的不动
    #[test]
    fn rows_missing_from_the_table_come_back() {
        let dir = std::env::temp_dir().join(format!("dato-totp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOCAL_COPY);
        let db = filled();
        let old = live(&db);
        store::add(&db, &HERE, vec![NewAccount::new(entry("刚加的", KEY_C), vec![])]).unwrap();
        db.with(|c| Ok(c.execute("UPDATE totp_accounts SET counter = 12 WHERE issuer = '银行'", [])?)).unwrap();
        write_local(&db, &path).unwrap();
        // 最后那两笔没存住；这期间用户在旧的里改过名字
        db.with(|c| {
            c.execute("DELETE FROM totp_accounts WHERE issuer = '刚加的'", [])?;
            c.execute("UPDATE totp_accounts SET counter = 9, issuer = '我的银行' WHERE issuer = '银行'", [])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(restore_local(&db, &path).unwrap(), 1);
        let rows = live(&db);
        assert_eq!(rows.iter().map(|a| a.issuer.as_str()).collect::<Vec<_>>(), ["GitHub", "我的银行", "刚加的"]);
        assert_eq!(rows[1].counter, 12, "计数跟上副本");
        assert_eq!(rows[0].uid, old[0].uid);
        assert_eq!(store::unseal(&HERE, &rows[2]).unwrap(), entry("", KEY_C).secret);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 两个程序共用一个数据目录、同时在写：写完的一定是完整的一份
    #[test]
    fn writers_do_not_trip_over_each_other() {
        let dir = std::env::temp_dir().join(format!("dato-totp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOCAL_COPY);
        write_atomic(&path, b"first").unwrap();
        // 别的进程写到一半的临时文件在旁边，不影响我们，也不动它
        let theirs = dir.join(format!("{LOCAL_COPY}.1.tmp"));
        std::fs::write(&theirs, b"half").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"half");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "自己的临时文件不留下");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_local_copy_brings_everything_back() {
        let dir = std::env::temp_dir().join(format!("dato-totp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(LOCAL_COPY);
        let db = filled();
        let id = live(&db)[1].id;
        db.with(|c| store::remove(c, id)).unwrap();
        write_local(&db, &path).unwrap();

        let fresh = Db::open_in_memory().unwrap();
        assert_eq!(restore_local(&fresh, &path).unwrap(), 2);
        let strip = |db: &Db| {
            let mut rows = db.with(|c| store::all(c)).unwrap();
            rows.iter_mut().for_each(|a| a.id = 0);
            rows
        };
        assert_eq!(strip(&fresh), strip(&db));
        // 都在就什么也不做
        assert_eq!(restore_local(&fresh, &path).unwrap(), 0);
        assert_eq!(strip(&fresh), strip(&db));

        // 彻底删光了，副本也跟着没了，不会在下次启动时冒出来
        let empty = Db::open_in_memory().unwrap();
        write_local(&empty, &path).unwrap();
        assert!(!path.exists());
        assert_eq!(restore_local(&empty, &path).unwrap(), 0);
        write_local(&empty, &path).unwrap();
        // 读不懂的副本挪到旁边，之后再写也盖不到它
        let odd = br#"{"version":1,"rows":[{"#;
        std::fs::write(&path, odd).unwrap();
        assert!(restore_local(&empty, &path).is_err());
        write_local(&db, &path).unwrap();
        assert_eq!(std::fs::read(dir.join(format!("{LOCAL_COPY}.broken"))).unwrap(), odd);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
