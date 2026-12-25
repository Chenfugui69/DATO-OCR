//! SQLite 存储（规格 07 §7）。
//!
//! 桌面应用的写入量很小，一个连接 + 互斥锁足够；查询都走索引，持锁时间是毫秒级。
//! **禁止在持锁时做 IO 以外的慢操作**（图片编码、网络请求之类先做完再进锁）。

pub mod ai;
pub mod clipboard;
pub mod ocr;
pub mod screenshots;
pub mod secrets;
pub mod sync;
pub mod tokenize;
pub mod translate;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use rusqlite::{ffi, params, Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior};

use crate::error::{AppError, AppResult};

const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/001_init.sql")),
    (2, include_str!("../../migrations/002_sync.sql")),
    (3, include_str!("../../migrations/003_otp.sql")),
    (4, include_str!("../../migrations/004_device_kind.sql")),
    (5, include_str!("../../migrations/005_ai_chats.sql")),
    (6, include_str!("../../migrations/006_translate_history.sql")),
    (7, include_str!("../../migrations/007_clip_privacy_snippets.sql")),
    (8, include_str!("../../migrations/008_totp.sql")),
];

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> AppResult<Self> {
        let existed = path.exists();
        let conn = Connection::open(path)?;
        apply_pragmas(&conn)?;
        migrate(&conn, existed.then_some(path))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 启动时用：别的进程正占着就等一等再试，最多十来秒。更新后重启时，上一个可能还没退干净。
    /// 光靠 `busy_timeout` 不够：两边都想从读换成写时，SQLite 不等，当场就报「占着」。
    /// 磁盘的问题只多试两秒（杀毒软件扫文件那种一会儿就好）：真满了等再久也没用，早点告诉用户
    pub fn open_waiting(path: &Path) -> AppResult<Self> {
        let from = Instant::now();
        loop {
            match Self::open(path) {
                Err(err)
                    if trouble(&err).is_some_and(|t| {
                        from.elapsed() < Duration::from_secs(if t == Trouble::Busy { 12 } else { 2 })
                    }) =>
                {
                    tracing::warn!("数据库这会儿打不开，再等等：{err}");
                    std::thread::sleep(Duration::from_millis(300));
                }
                done => return done,
            }
        }
    }

    #[cfg(test)]
    pub fn open_in_memory() -> AppResult<Self> {
        let conn = Connection::open_in_memory()?;
        apply_pragmas(&conn)?;
        migrate(&conn, None)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> AppResult<T>) -> AppResult<T> {
        let mut conn = self.conn.lock();
        f(&mut conn)
    }

    pub fn kv_get(&self, key: &str) -> AppResult<Option<String>> {
        self.with(|c| {
            Ok(
                c.query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
                    .optional()?,
            )
        })
    }

    pub fn kv_set(&self, key: &str, value: &str) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO kv(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }
}

/// 库本身没坏，只是这会儿打不开
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// 别的进程正占着（两个版本同时开着、上一个还没退干净）
    Busy,
    /// 磁盘满了、不让写
    Disk,
}

/// 打不开是不是只因为这会儿不行。是的话不能当成坏库挪走重建：那边正写着的库会被抽走，
/// 用户看到的是历史、两步验证全没了。None = 库真的坏了（或者不是数据库的错）。
///
/// 磁盘满了 SQLite 很少直说：开库要先建 -shm，在 APFS 上报的是「读写错误」，在 HFS+ 上是「打不开文件」（都实测过）
pub fn trouble(err: &AppError) -> Option<Trouble> {
    let AppError::Db(err) = err else { return None };
    let err = err.sqlite_error()?;
    match err.code {
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => Some(Trouble::Busy),
        ErrorCode::DiskFull | ErrorCode::CannotOpen | ErrorCode::ReadOnly | ErrorCode::PermissionDenied => Some(Trouble::Disk),
        // 读出来的内容不对的，照坏库处理；别的都是写不进去
        ErrorCode::SystemIoFailure => (!matches!(
            err.extended_code,
            ffi::SQLITE_IOERR_READ | ffi::SQLITE_IOERR_SHORT_READ | ffi::SQLITE_IOERR_DATA | ffi::SQLITE_IOERR_CORRUPTFS
        ))
        .then_some(Trouble::Disk),
        _ => None,
    }
}

fn apply_pragmas(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA cache_size = -20000;
         PRAGMA temp_store = MEMORY;",
    )?;
    Ok(())
}

/// 逐个应用未执行的迁移。升级 schema 前先把旧库备份一份（只保留最近一份）。
fn migrate(conn: &Connection, existing_file: Option<&Path>) -> AppResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version (
           version INTEGER PRIMARY KEY,
           applied_at INTEGER NOT NULL
         );",
    )?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version",
        [],
        |r| r.get(0),
    )?;

    let pending: Vec<_> = MIGRATIONS.iter().filter(|(v, _)| *v > current).collect();
    if pending.is_empty() {
        return Ok(());
    }

    if let (Some(file), true) = (existing_file, current > 0) {
        let backup = file.with_extension(format!("db.bak.v{current}"));
        // VACUUM INTO 得到的是一致的快照，比直接拷文件（还有 WAL）可靠
        let _ = std::fs::remove_file(&backup);
        match conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()]) {
            Ok(_) => remove_older_backups(file, &backup),
            Err(err) => {
                tracing::warn!("迁移前备份数据库失败：{err}");
                // 磁盘满了：写了一半的不能留着占地方，下面升级还要用
                if err.sqlite_error_code() == Some(ErrorCode::DiskFull) {
                    let _ = std::fs::remove_file(&backup);
                }
            }
        }
    }

    for (version, sql) in pending {
        // 一开始就占住写锁，占到了再看一眼：两个进程同时第一次打开新版本时，另一个可能刚升级完。
        // 不看的话会报「表已经存在」，那个错会让整个库被当成坏的挪走
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let done = tx
            .query_row("SELECT 1 FROM schema_version WHERE version = ?1", [version], |_| Ok(()))
            .optional()?
            .is_some();
        if done {
            continue;
        }
        tx.execute_batch(sql)?;
        tx.execute(
            "INSERT INTO schema_version(version, applied_at) VALUES (?1, ?2)",
            params![version, now_ms()],
        )?;
        tx.commit()?;
        tracing::info!(version, "已应用数据库迁移");
    }
    Ok(())
}

/// 升级前留下的备份，和 [`migrate`] 起的名字一样：`chenocr.db.bak.v` 后面只有版本号。坏库改名留下的
/// `.broken.…`、用户自己拷的一份（`…bak.v7 副本`）都不算
fn backups(db_file: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(name)) = (db_file.parent(), db_file.file_stem()) else {
        return Vec::new();
    };
    let prefix = format!("{}.db.bak.v", name.to_string_lossy());
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .strip_prefix(&prefix)
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect()
}

/// 前几次升级留下的备份：文件名带着版本号，不会自己顶掉。不删的话每升一次就多占一个库那么大
fn remove_older_backups(db_file: &Path, latest: &Path) {
    for file in backups(db_file) {
        if file != latest {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// 升级前的备份留多久。新版有问题的话，这么久早该发现了
const KEEP_BACKUP: Duration = Duration::from_secs(30 * 86_400);

/// 满 30 天的升级备份删掉，返回删了几份。里面是升级前的剪贴板历史，用户在界面上清空历史清不到它，不能一直留着
pub fn remove_expired_backups(db_file: &Path, now: SystemTime) -> usize {
    backups(db_file)
        .into_iter()
        .filter(|file| {
            std::fs::metadata(file)
                .and_then(|m| m.modified())
                // 文件时间在「以后」（系统时间往回调过）：算不出多久，先留着
                .is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age >= KEEP_BACKUP))
        })
        .filter(|file| std::fs::remove_file(file).is_ok())
        .count()
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// 往 contentless FTS 表写一行（先删后插，等价于 upsert）。
pub(crate) fn fts_upsert(conn: &Connection, table: &str, rowid: i64, text: &str) -> AppResult<()> {
    conn.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), [rowid])?;
    let tokens = tokenize::index_tokens(text);
    if !tokens.trim().is_empty() {
        conn.execute(
            &format!("INSERT INTO {table}(rowid, tokens) VALUES (?1, ?2)"),
            params![rowid, tokens],
        )?;
    }
    Ok(())
}

pub(crate) fn fts_delete(conn: &Connection, table: &str, rowid: i64) -> AppResult<()> {
    conn.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), [rowid])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_version(last: i64) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE schema_version (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);")
            .unwrap();
        for (version, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= last) {
            conn.execute_batch(sql).unwrap();
            conn.execute("INSERT INTO schema_version VALUES (?1, 0)", [version]).unwrap();
        }
        conn
    }

    /// 上一版（第 7 号）的库升上来：两步验证的表有了，原来的记录还在；再开一次什么都不做
    #[test]
    fn a_version_7_database_gains_the_totp_table() {
        let conn = at_version(7);
        conn.execute("INSERT INTO kv(key, value) VALUES ('留着', '1')", []).unwrap();
        for _ in 0..2 {
            migrate(&conn, None).unwrap();
            let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
            assert_eq!(count("SELECT MAX(version) FROM schema_version"), 8);
            assert_eq!(count("SELECT COUNT(*) FROM totp_accounts"), 0);
            assert_eq!(count("SELECT COUNT(*) FROM kv"), 1);
        }
    }

    fn temp_db(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("dato-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("chenocr.db");
        (dir, file)
    }

    /// 线上的 0.3.5 是第 4 号，一次跨四号升上来：历史、索引、密钥的密文原样都在，备份只留这一次的
    #[test]
    fn the_released_version_4_database_keeps_everything() {
        let (dir, file) = temp_db("v4");
        {
            let conn = Connection::open(&file).unwrap();
            conn.execute_batch("CREATE TABLE schema_version (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);")
                .unwrap();
            for (version, sql) in &MIGRATIONS[..4] {
                conn.execute_batch(sql).unwrap();
                conn.execute("INSERT INTO schema_version VALUES (?1, 0)", [version]).unwrap();
            }
            conn.execute_batch(
                "INSERT INTO clipboard_items(id, type, content_text, preview, hash, favorite, created_at, last_used_at)
                   VALUES (7, 'text', '会议纪要', '会议纪要', 'h', 1, 1, 2);
                 INSERT INTO ocr_records(engine, raw_blocks, plain_text, created_at) VALUES ('rapid', '[]', '识字', 1);
                 INSERT INTO screenshots(file_path, width, height, size_bytes, kind, created_at)
                   VALUES ('screenshots/2026/11/a.png', 1, 1, 1, 'normal', 1);
                 INSERT INTO secrets VALUES ('ai_key:p1', x'444331', 5);
                 INSERT INTO kv VALUES ('update.notified', '0.3.5');",
            )
            .unwrap();
            fts_upsert(&conn, "clipboard_fts", 7, "会议纪要").unwrap();
        }
        std::fs::write(dir.join("chenocr.db.bak.v3"), "更早那次留下的").unwrap();

        // 再开一次，什么都不多做
        for _ in 0..2 {
            let db = Db::open(&file).unwrap();
            db.with(|c| {
                let one = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
                assert_eq!(one("SELECT MAX(version) FROM schema_version"), MIGRATIONS.len() as i64);
                // 后加的几列：旧记录不是片段、也不是隐藏内容
                assert_eq!(
                    one("SELECT COUNT(*) FROM clipboard_items WHERE favorite = 1 AND concealed = 0 AND snippet = 0"),
                    1
                );
                assert_eq!(one("SELECT rowid FROM clipboard_fts WHERE clipboard_fts MATCH '\"纪要\"'"), 7);
                assert_eq!(one("SELECT COUNT(*) FROM ocr_records"), 1);
                assert_eq!(one("SELECT COUNT(*) FROM screenshots"), 1);
                assert_eq!(one("SELECT COUNT(*) FROM secrets WHERE key = 'ai_key:p1' AND cipher = x'444331'"), 1);
                Ok(())
            })
            .unwrap();
            assert_eq!(db.kv_get("update.notified").unwrap().as_deref(), Some("0.3.5"));
        }
        assert!(dir.join("chenocr.db.bak.v4").exists());
        assert!(!dir.join("chenocr.db.bak.v3").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 升级备份满 30 天才删；只认我们自己起的名字，坏库、库本身、别的文件再旧也不动
    #[test]
    fn upgrade_backups_go_after_thirty_days() {
        let (dir, file) = temp_db("bak");
        let now = SystemTime::now();
        let days = |d: u64| now - Duration::from_secs(d * 86_400);
        let make = |name: &str, at: SystemTime| {
            let f = std::fs::File::create(dir.join(name)).unwrap();
            f.set_modified(at).unwrap();
        };
        for (name, age) in [("chenocr.db.bak.v4", 31), ("chenocr.db.bak.v12", 30), ("chenocr.db.bak.v7", 29)] {
            make(name, days(age));
        }
        make("chenocr.db.bak.v9", now + Duration::from_secs(3600));
        let kept = [
            "chenocr.db",
            "chenocr.db-wal",
            "chenocr.db.broken.20260101000000",
            "chenocr.db.bak.v",
            "chenocr.db.bak.v7.old",
            "chenocr.db.bak.v7 副本",
            "chenocr.db.bak.vv7",
            "my-chenocr.db.bak.v7",
            "other.db.bak.v7",
            "totp.bak",
        ];
        for name in kept {
            make(name, days(400));
        }
        // 正好也叫这个名字的文件夹
        std::fs::create_dir(dir.join("chenocr.db.bak.v3")).unwrap();

        assert_eq!(remove_expired_backups(&file, now), 2);
        assert_eq!(remove_expired_backups(&file, now), 0);
        for name in kept.into_iter().chain(["chenocr.db.bak.v7", "chenocr.db.bak.v9", "chenocr.db.bak.v3"]) {
            assert!(dir.join(name).exists(), "{name}");
        }
        assert!(!dir.join("chenocr.db.bak.v4").exists() && !dir.join("chenocr.db.bak.v12").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 几个进程同时把同一个库升上来（正式版和测试版一起开）：都打得开，每一号只跑一次
    #[test]
    fn several_processes_can_upgrade_at_once() {
        for _ in 0..5 {
            let (dir, file) = temp_db("race");
            let gate = std::sync::Barrier::new(4);
            std::thread::scope(|s| {
                let all: Vec<_> = (0..4)
                    .map(|_| {
                        s.spawn(|| {
                            gate.wait();
                            Db::open_waiting(&file).map(|_| ())
                        })
                    })
                    .collect();
                for one in all {
                    one.join().unwrap().unwrap();
                }
            });
            let db = Db::open(&file).unwrap();
            let count: i64 = db
                .with(|c| Ok(c.query_row("SELECT COUNT(*) FROM schema_version", [], |r| r.get(0))?))
                .unwrap();
            assert_eq!(count, MIGRATIONS.len() as i64);
            drop(db);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// 别的进程占着，和真的坏了，要分得开：前一种绝不能把库挪走重建
    #[test]
    fn a_busy_database_is_not_a_broken_one() {
        let (dir, file) = temp_db("busy");
        drop(Db::open(&file).unwrap());
        let other = Connection::open(&file).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let mine = Connection::open(&file).unwrap();
        mine.busy_timeout(Duration::ZERO).unwrap();
        let busy = mine.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(trouble(&busy.into()), Some(Trouble::Busy));

        let junk = dir.join("junk.db");
        std::fs::write(&junk, "这不是数据库".repeat(200)).unwrap();
        let broken = Db::open(&junk).map(|_| ()).unwrap_err();
        assert_eq!(trouble(&broken), None, "{broken}");
        assert_eq!(trouble(&AppError::msg("别的错")), None);
        // 磁盘满了时真的会报的三种，和内容读坏了的一种
        for (code, want) in [
            (ffi::SQLITE_FULL, Some(Trouble::Disk)),
            (ffi::SQLITE_IOERR_SHMSIZE, Some(Trouble::Disk)),
            (ffi::SQLITE_CANTOPEN, Some(Trouble::Disk)),
            (ffi::SQLITE_IOERR_SHORT_READ, None),
        ] {
            let err = rusqlite::Error::SqliteFailure(ffi::Error::new(code), None);
            assert_eq!(trouble(&err.into()), want, "{code}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 磁盘真的满了，也绝不能当成坏库：打得开就打开，打不开报的必须是「这会儿不行」。
    /// 要给一个很小的盘：`CHENOCR_TINY_DISK=/Volumes/某个小盘 cargo test --lib -- --ignored a_full_disk`
    #[test]
    #[ignore]
    fn a_full_disk_is_not_a_broken_database() {
        let disk = std::path::PathBuf::from(std::env::var_os("CHENOCR_TINY_DISK").expect("CHENOCR_TINY_DISK"));
        let old = disk.join("old.db");
        {
            let conn = Connection::open(&old).unwrap();
            conn.execute_batch("CREATE TABLE schema_version (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);")
                .unwrap();
            for (version, sql) in &MIGRATIONS[..4] {
                conn.execute_batch(sql).unwrap();
                conn.execute("INSERT INTO schema_version VALUES (?1, 0)", [version]).unwrap();
            }
        }
        let now = disk.join("now.db");
        drop(Db::open(&now).unwrap());
        // 整盘塞满：先大块，再一个字节一个字节地补
        let mut filler = std::fs::File::create(disk.join("filler")).unwrap();
        for size in [65536, 4096, 512, 1] {
            while std::io::Write::write_all(&mut filler, &vec![7u8; size]).is_ok() {}
        }
        let _ = filler.sync_all();
        for file in [&now, &old, &disk.join("brand-new.db")] {
            match Db::open(file) {
                Ok(_) => eprintln!("{} 打得开", file.display()),
                Err(err) => {
                    let AppError::Db(rusqlite::Error::SqliteFailure(code, _)) = &err else { panic!("{err}") };
                    eprintln!("{} 打不开：{err}（{:?} / {}）", file.display(), code.code, code.extended_code);
                    assert_eq!(trouble(&err), Some(Trouble::Disk), "{err}");
                }
            }
        }
    }

    /// 退回旧版本：库里的编号比它认识的大，没有要跑的，照常打开，多出来的表不碰
    #[test]
    fn an_older_app_opens_a_newer_database() {
        let conn = at_version(8);
        conn.execute("INSERT INTO schema_version VALUES (99, 0)", []).unwrap();
        migrate(&conn, None).unwrap();
        let last: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(last, 99);
    }
}
