//! 程序崩溃（panic）时往日志里补一行。
//!
//! 正式版一 panic 整个程序当场结束（panic = "abort"），日志里原来一个字都没有，「突然没了」没法查。
//! 这里赶在结束之前记下崩在哪一行代码、哪条线程、哪个版本。
//!
//! 直接写文件，不经过 tracing：平时的日志是另一条线程写的，程序一结束，还没写的就没了；要是正好崩在写日志的
//! 当口，那边的锁和缓冲还被这条线程拿着，再进去就等到死，或者又崩一次。
//!
//! 这里的中文只进日志，不给用户看，`scripts/backend-strings.mjs` 跳过这个文件。

use std::io::Write;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::logging::{PREFIX, SUFFIX};

/// 日志初始化好之后调一次。`dir`：日志文件夹
pub fn install(dir: PathBuf) {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_panic(&dir, info);
        before(info);
        // 崩之前的最后几行日志可能还在写日志的线程手里，等它写完
        std::thread::sleep(Duration::from_millis(100));
    }));
}

/// 这里面出错一律不管：程序正在崩，写不进去也没有别的办法。交给系统的那一刻内容就不会丢了，不用等写进磁盘
fn write_panic(dir: &Path, info: &PanicHookInfo) {
    // 文件名和时间都按 UTC，和 tracing 写的一致
    let now = chrono::Utc::now();
    let file = dir.join(format!("{PREFIX}.{}.{SUFFIX}", now.format("%Y-%m-%d")));
    let Ok(mut file) = std::fs::OpenOptions::new().append(true).create(true).open(file) else {
        return;
    };
    let at = info.location().map(ToString::to_string).unwrap_or_default();
    // 是 &'static str 的只有代码里写死的整句话；拼过运行时数据的都是 String，里面可能有用户的文字，不写
    let what = info
        .payload()
        .downcast_ref::<&'static str>()
        .copied()
        .unwrap_or("（内容带着运行时的数据，不记）");
    let _ = file.write_all(
        format!(
            "{} ERROR 程序崩溃（panic）version={} at={at} {what}",
            now.to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            env!("CARGO_PKG_VERSION"),
        )
        .as_bytes(),
    );
    // 线程名另写：线程正在收尾时崩的，问它叫什么会再崩一次，前面那半行得已经写进去了
    let thread = std::thread::current();
    let _ = file.write_all(format!(" thread={}\n", thread.name().unwrap_or("没有名字")).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = "CHENOCR_TEST_CRASH_DIR";
    const HOW: &str = "CHENOCR_TEST_CRASH_HOW";

    /// 用户的文字，不许出现在日志里
    const SECRET: &str = "用户复制的一段话";

    /// 一写进日志就崩：崩的时候日志库正忙着
    struct Bomb;
    impl std::fmt::Debug for Bomb {
        fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            panic!("写日志写到一半")
        }
    }

    /// 被 [`crash`] 在另一个进程里叫起来，真的崩一次
    #[test]
    #[ignore]
    fn crash_here() {
        let Some(dir) = std::env::var_os(DIR) else { return };
        let _guard = crate::logging::init(Path::new(&dir), false);
        // 测试是按能接住 panic 编的，正式版不是：记完马上结束进程，和正式版一样什么都来不及收拾
        let ours = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            ours(info);
            std::process::exit(134);
        }));
        tracing::info!("崩之前的一行");
        let how = std::env::var(HOW).unwrap();
        let _ = std::thread::Builder::new()
            .name("要崩的线程".into())
            .spawn(move || match how.as_str() {
                "fixed" => panic!("写死的一句话"),
                "data" => panic!("读不了 {}", std::env::var(DIR).map(|_| SECRET).unwrap()),
                "expect" => Err::<(), _>(SECRET.to_string()).expect("取不到"),
                "logging" => tracing::info!(bomb = ?Bomb, "这一行写不完"),
                _ => {}
            })
            .unwrap()
            .join();
    }

    /// 崩一次，返回日志里的所有内容
    fn crash(how: &str) -> String {
        let dir = std::env::temp_dir().join(format!("dato-crash-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash_log::tests::crash_here", "--ignored", "--nocapture"])
            .env(DIR, &dir)
            .env(HOW, how)
            .env_remove("CHENOCR_LOG")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let from = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if from.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                panic!("{how}：记崩溃的时候卡住了");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(134), "{how}");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        // 记进的就是平时那个日志文件，没有另起一个
        assert_eq!(files.len(), 1, "{files:?}");
        let log = std::fs::read_to_string(&files[0]).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        log
    }

    #[test]
    fn a_crash_leaves_one_line_in_the_log() {
        let log = crash("fixed");
        let line = log.lines().find(|l| l.contains("程序崩溃")).unwrap();
        assert!(line.contains(" ERROR ") && line.contains("crash_log.rs:"), "{line}");
        assert!(line.contains(concat!("version=", env!("CARGO_PKG_VERSION"))), "{line}");
        assert!(line.contains("写死的一句话") && line.ends_with("thread=要崩的线程"), "{line}");
        assert!(log.contains("崩之前的一行"), "{log}");
    }

    #[test]
    fn a_crash_never_writes_runtime_data() {
        for how in ["data", "expect"] {
            let log = crash(how);
            assert!(log.contains("程序崩溃") && log.contains("不记") && log.contains("crash_log.rs:"), "{log}");
            assert!(!log.contains(SECRET), "{log}");
        }
    }

    /// 正写着日志的时候崩：不经过日志库，照样记得下来，也不会卡住
    #[test]
    fn a_crash_inside_logging_is_still_recorded() {
        let log = crash("logging");
        assert!(log.contains("写日志写到一半"), "{log}");
    }
}
