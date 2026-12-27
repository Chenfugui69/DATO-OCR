//! 换了新的一版以后，提前把系统识字要用的模型编译好；用着用着被系统清掉了，就重新备好。
//!
//! 系统给每个程序各存一份编译好的识字模型（认签名里的标识）。新装的、系统升级过的都要现编，换了新的一版有时也要
//! （真机上等过 27.9 秒），这时第一次识字要等二三十秒，界面一直停在「正在识别」。所以启动一会儿之后，
//! 在后台拿一张带几个字的小图识一次，把缓存建好；缓存本来就在的话半秒就完。同一个程序只做一次。
//! 真正识字用的是一套固定的参数（`ocr.rs`，和界面语言、识字设置都无关），这里走的是同一个函数，
//! 实测小图建好的缓存，大图、长图、扁条都能用。
//!
//! 磁盘快满时，系统会在后台把编好的模型清掉（剩 13GB 的一台 Mac 上，一天清了 24 次）。识过字的进程从那以后每次几毫秒就报错，
//! 自己好不了；另起一个进程重新编好，它马上就能接着用（macOS 27.2.1）。所以识字报错时也走这里，见 [`revive`]。
//!
//! 放在子进程里做，有两个原因：
//! - 坏掉的进程自己编不出来，只能靠另一个进程。
//! - 识过一次字，进程就一直多占约 50MB，放不掉，而多数时候开着并不识字。
//!
//! 子进程就是这个程序自己（缓存认签名，别的程序建的用不上），带一个内部参数，见 [`run_if_asked`]。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use image::RgbaImage;
use objc2_foundation::NSProcessInfo;
use parking_lot::Mutex;

const ARG: &str = "--warm-ocr";
/// 跟在后面：用户点了识字正等着，不降优先级，也不顺带做别的
const HURRY: &str = "now";
/// 启动后先让出这么久：窗口、同步这些都在忙
const START_DELAY: Duration = Duration::from_secs(18);
/// 开着低电量模式时，隔这么久再看
const TRY_AGAIN: Duration = Duration::from_secs(30);
/// 子进程最多做这么久，点了识字的也最多等这么久。平常二三十秒，机器很忙时见过九十多秒
const LIMIT: Duration = Duration::from_secs(180);
/// 同一个程序失败这么多次就不再试，免得每次启动都白忙一场
const MAX_FAILURES: u32 = 3;
/// 重备也没救回来，隔这么久才再试，免得一批图每张都白等二十来秒
const REST: Duration = Duration::from_secs(60);

extern "C" {
    fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    fn _exit(code: i32) -> !;
}
const QOS_CLASS_UTILITY: u32 = 0x11;

/// 这一版还没备过，备完往哪儿记
struct Todo {
    stamp: PathBuf,
    program: String,
    /// 之前失败过几次
    failures: u32,
}

struct State {
    /// 备过了、用不着备就是空的
    todo: Option<Todo>,
    /// 上一次重备没救回来是什么时候
    failed: Option<Instant>,
}

/// 备的时候一直锁着，点了识字的都在这里等
static STATE: Mutex<State> = Mutex::new(State { todo: None, failed: None });

// ───────────────────────── 主进程 ─────────────────────────

/// 启动时调一次，马上返回。`stamp`：记着给哪个程序做过了的小文件；写不进去也只是下次启动再做一遍
pub fn start(stamp: PathBuf, version: String) {
    let Some(program) = program(&version) else { return };
    let saved = std::fs::read_to_string(&stamp).ok();
    let Some(failures) = failures(saved.as_deref(), &program) else { return };
    STATE.lock().todo = Some(Todo { stamp, program, failures });
    let _ = std::thread::Builder::new().name("ocr-warm".into()).spawn(|| {
        std::thread::sleep(START_DELAY);
        // 开着低电量就先放着，用户点了识字再做
        while NSProcessInfo::processInfo().isLowPowerModeEnabled() && STATE.lock().todo.is_some() {
            std::thread::sleep(TRY_AGAIN);
        }
        warm_once(&STATE, || this_program(&[ARG]));
    });
}

/// 识字之前调。这一版还没备过就马上备（刚启动、低电量也做），正在备就等它做完，
/// 免得同一份模型两边各编一遍。会等很久，只能在工作线程上调
pub fn ready() {
    warm_once(&STATE, || this_program(&[ARG, HURRY]));
}

/// 识字报错时调：模型被系统清掉了就重备一次，不管记录里是不是备过。返回还要不要再认一遍。
/// 和 [`ready`] 一样会等很久
pub fn revive() -> bool {
    revive_with(&STATE, || this_program(&[ARG, HURRY]), reads)
}

/// `reads`：这个进程现在认不认得出自己那张小图
fn revive_with(state: &Mutex<State>, child: impl Fn() -> Option<Command>, reads: impl Fn() -> bool) -> bool {
    let mut state = state.lock();
    // 认得出来：等锁的时候别人已经备好了，或者只是那一张图有毛病
    if reads() {
        return true;
    }
    if state.failed.is_some_and(|at| at.elapsed() < REST) {
        return false;
    }
    let ok = prepare(child) && reads();
    state.failed = (!ok).then(Instant::now);
    ok
}

#[cfg(test)]
use tests::this_program;

#[cfg(not(test))]
fn this_program(args: &[&str]) -> Option<Command> {
    let mut command = Command::new(std::env::current_exe().ok()?);
    command.args(args);
    Some(command)
}

/// 这一份程序：换了版本、重新打包、系统升级，都可能要重编
fn program(version: &str) -> Option<String> {
    let file = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    let changed = file.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    let system = NSProcessInfo::processInfo().operatingSystemVersionString();
    Some(format!("{version}|{}|{}|{system}", file.len(), changed.as_nanos()))
}

/// 之前失败过几次；None = 不用做了（做好了，或者失败太多次）
fn failures(saved: Option<&str>, program: &str) -> Option<u32> {
    let Some((_, result)) = saved.and_then(|s| s.split_once('\n')).filter(|(who, _)| *who == program) else {
        return Some(0);
    };
    match result.trim() {
        "ok" => None,
        times => Some(times.parse().unwrap_or(0)).filter(|times| *times < MAX_FAILURES),
    }
}

fn save(stamp: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = stamp.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(stamp, text)
}

/// 还没备过就用 `child` 给的子进程备一次，记下结果；备过了马上返回
fn warm_once(state: &Mutex<State>, child: impl Fn() -> Option<Command>) {
    let mut state = state.lock();
    let Some(Todo { stamp, program, failures }) = state.todo.take() else { return };
    let result = if prepare(child) { "ok".into() } else { (failures + 1).to_string() };
    if let Err(err) = save(&stamp, &format!("{program}\n{result}")) {
        tracing::debug!("识字预热的记录写不进去：{err}");
    }
}

/// 用 `child` 给的子进程备一次，返回备好没有
fn prepare(child: impl Fn() -> Option<Command>) -> bool {
    let from = Instant::now();
    // 子进程刚编好也可能马上被清掉，再起一个
    let ok = (0..2).any(|_| {
        let left = LIMIT.saturating_sub(from.elapsed());
        !left.is_zero() && child().is_some_and(|command| finishes(command, left))
    });
    let elapsed_ms = from.elapsed().as_millis() as u64;
    if ok {
        tracing::info!(elapsed_ms, "识字模型已备好");
    } else {
        tracing::warn!(elapsed_ms, "识字模型没备好");
    }
    ok
}

/// 起子进程，等它做完；超时就结束它。返回是不是顺利做完
fn finishes(mut command: Command, limit: Duration) -> bool {
    // 标准输入这根管道一直留在手里不放：我们退出、崩溃、被强制结束，它都会断，子进程看到就走，不会剩下没人管
    let spawned = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => {
            tracing::warn!("识字预热的子进程起不来：{err}");
            return false;
        }
    };
    let from = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if from.elapsed() < limit => std::thread::sleep(Duration::from_millis(200)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

// ───────────────────────── 子进程 ─────────────────────────

/// 是 [`start`] 叫起来预热的话，做完就在这里退出，不返回。要放在程序最前面：
/// 不走单实例，不建窗口，不开日志，不碰数据目录
pub fn run_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == ARG) {
        work(args.next().is_some_and(|arg| arg == HURRY));
    }
}

fn work(hurry: bool) -> ! {
    leave_with_parent();
    if !hurry {
        // SAFETY: 只改当前线程的优先级，Vision 和它叫起来的系统服务都跟着这个走。
        // 不用更低的「后台」档：那样要做一分多钟，用户更容易撞上
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
    }
    let ok = warm(hurry);
    leave(if ok { 0 } else { 1 })
}

fn warm(hurry: bool) -> bool {
    // 编完马上被清掉的，第一遍是好的，第二遍才报错
    let ok = reads() && reads();
    // 扫二维码用的是另外两个小模型，第一次要一秒多；每次截图都会扫，顺便也备好
    if let Some(image) = sample().filter(|_| !hurry) {
        let _ = super::codes::scan(&image);
    }
    ok
}

/// 带几个字的小图
fn sample() -> Option<RgbaImage> {
    Some(image::load_from_memory(include_bytes!("ocr_warm.png")).ok()?.to_rgba8())
}

/// 认一遍小图，认不认得出来
fn reads() -> bool {
    sample().is_some_and(|image| super::ocr::reads(&image))
}

/// 主程序不在了就跟着退出
fn leave_with_parent() {
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        leave(2)
    });
}

/// 马上走，不做退出前的收尾：别的线程可能还在 Vision 里，收尾会把它正在用的东西拆掉、崩在系统里
fn leave(code: i32) -> ! {
    // SAFETY: 没有要保存的东西。
    unsafe { _exit(code) }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

    use super::*;

    #[test]
    fn each_program_is_warmed_once() {
        let done = |result: &str| format!("1.0|5|7|27.2\n{result}");
        let ask = |saved: Option<String>| failures(saved.as_deref(), "1.0|5|7|27.2");
        assert_eq!(ask(None), Some(0));
        assert_eq!(ask(Some(done("ok"))), None);
        assert_eq!(ask(Some(done("ok\n"))), None);
        // 失败过几次还试，太多次就算了
        assert_eq!(ask(Some(done("1"))), Some(1));
        assert_eq!(ask(Some(done("3"))), None);
        // 文件坏了、是别的版本的：当没做过
        assert_eq!(ask(Some(done("?"))), Some(0));
        assert_eq!(ask(Some("ok".into())), Some(0));
        assert_eq!(ask(Some("1.0|5|8|27.2\nok".into())), Some(0));
    }

    #[test]
    fn this_program_is_told_apart() {
        let me = program("1.0").unwrap();
        assert_eq!(program("1.0").as_deref(), Some(me.as_str()));
        assert_ne!(program("1.1").unwrap(), me);
        // 记下来再读回来还认得
        let dir = std::env::temp_dir().join(format!("dato-warm-{}", uuid::Uuid::new_v4()));
        let stamp = dir.join("没有的目录/ocr-warm");
        save(&stamp, &format!("{me}\nok")).unwrap();
        assert_eq!(failures(std::fs::read_to_string(&stamp).ok().as_deref(), &me), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn todo(failures: u32) -> (PathBuf, Mutex<State>) {
        let stamp = std::env::temp_dir().join(format!("dato-warm-{}", uuid::Uuid::new_v4()));
        let todo = Todo { stamp: stamp.clone(), program: "甲".into(), failures };
        (stamp, Mutex::new(State { todo: Some(todo), failed: None }))
    }

    fn command(program: &str, arg: &str) -> Option<Command> {
        let mut command = Command::new(program);
        command.arg(arg);
        Some(command)
    }

    /// 还没备过就点了识字：当场备，一起点的都等它做完，只备一次；做完以后不再等
    #[test]
    fn the_first_click_warms_and_the_others_wait() {
        let (stamp, todo) = todo(0);
        let started = AtomicU32::new(0);
        let slow = || {
            started.fetch_add(1, SeqCst);
            command("/bin/sleep", "0.5")
        };
        let from = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    warm_once(&todo, slow);
                    assert!(from.elapsed() >= Duration::from_millis(500), "没等它做完就去识字了");
                });
            }
        });
        assert_eq!(started.load(SeqCst), 1);
        assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "甲\nok");
        warm_once(&todo, || panic!("备过了还备"));
        std::fs::remove_file(&stamp).unwrap();
    }

    /// 子进程没做成就再起一个；两个都没成记一次失败，这次启动不再试
    #[test]
    fn a_failed_child_gets_one_more_try() {
        for (second, saved) in [("/usr/bin/true", "甲\nok"), ("/usr/bin/false", "甲\n3")] {
            let (stamp, todo) = todo(2);
            let started = AtomicU32::new(0);
            let child = || command(if started.fetch_add(1, SeqCst) == 0 { "/usr/bin/false" } else { second }, "");
            warm_once(&todo, child);
            warm_once(&todo, child);
            assert_eq!(started.load(SeqCst), 2);
            assert_eq!(std::fs::read_to_string(&stamp).unwrap(), saved);
            std::fs::remove_file(&stamp).unwrap();
        }
    }

    /// 模型被系统清掉，几张图同时报错：只重备一次，都等到能认了再走。清多少次都照样重备
    #[test]
    fn a_purged_model_comes_back_every_time() {
        let state = Mutex::new(State { todo: None, failed: None });
        let (works, started) = (AtomicBool::new(false), AtomicU32::new(0));
        let child = || {
            started.fetch_add(1, SeqCst);
            works.store(true, SeqCst);
            command("/bin/sleep", "0.1")
        };
        for times in 1..=MAX_FAILURES + 2 {
            works.store(false, SeqCst);
            std::thread::scope(|s| {
                for _ in 0..3 {
                    s.spawn(|| assert!(revive_with(&state, child, || works.load(SeqCst))));
                }
            });
            assert_eq!(started.load(SeqCst), times);
        }
        // 自己的小图认得出来，是那张图有毛病：不用备
        assert!(revive_with(&state, || panic!("好好的还备"), || true));
    }

    /// 重备了还是认不出来：歇一会儿再试，不让每张图都白等
    #[test]
    fn a_model_that_stays_broken_is_left_for_a_while() {
        let state = Mutex::new(State { todo: None, failed: None });
        let started = AtomicU32::new(0);
        let revive = || {
            let child = || {
                started.fetch_add(1, SeqCst);
                command("/usr/bin/true", "")
            };
            assert!(!revive_with(&state, child, || false));
            started.load(SeqCst)
        };
        assert_eq!((revive(), revive()), (1, 1));
        state.lock().failed = Instant::now().checked_sub(REST);
        assert_eq!(revive(), 2);
    }

    const ROLE: &str = "CHENOCR_WARM_TEST";

    /// 测试程序不认正式的参数，换成叫起下面这一条
    pub(super) fn this_program(args: &[&str]) -> Option<Command> {
        Some(child(if args.contains(&HURRY) { "now" } else { "warm" }))
    }

    /// 被下面几条测试当子进程叫起来的
    #[test]
    #[ignore]
    fn child_here() {
        match std::env::var(ROLE).as_deref() {
            Ok("warm") => work(false),
            Ok("now") => work(true),
            Ok("idle") => {
                leave_with_parent();
                std::thread::sleep(Duration::from_secs(60));
            }
            _ => {}
        }
    }

    fn child(role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "platform::macos::ocr_warm::tests::child_here", "--ignored", "--nocapture"])
            .env(ROLE, role);
        command
    }

    #[test]
    fn a_stuck_child_is_stopped() {
        let run = |program: &str, arg: &str, limit: u64| {
            let mut command = Command::new(program);
            command.arg(arg);
            finishes(command, Duration::from_millis(limit))
        };
        assert!(run("/bin/sleep", "0", 20_000));
        assert!(!run("/bin/test", "", 20_000));
        assert!(!run("/没有这个程序", "", 20_000));
        let from = Instant::now();
        assert!(!run("/bin/sleep", "30", 300));
        assert!(from.elapsed() < Duration::from_secs(10));
    }

    /// 主程序那头的管道一断，子进程自己就走
    #[test]
    fn the_child_leaves_with_its_parent() {
        let mut child = child("idle").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(800));
        assert!(child.try_wait().unwrap().is_none(), "管道还在就不该走");
        drop(child.stdin.take());
        let from = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if from.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                panic!("主程序没了，子进程还在");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(status.code(), Some(2));
    }

    /// 真机上量：子进程预热一次，这边再识字就不用等。测试程序每编一次都是「新的一版」。
    /// `cargo test -- --ignored smoke_warm --nocapture`；再跑一遍看已经有缓存时的样子
    #[test]
    #[ignore]
    fn smoke_warm() {
        let from = Instant::now();
        let ok = finishes(child("warm"), LIMIT);
        println!("子进程预热：{ok}，{} 毫秒", from.elapsed().as_millis());
        assert!(ok);
        let image = image::load_from_memory(include_bytes!("ocr_warm.png")).unwrap().to_rgba8();
        let big = image::imageops::resize(&image, 1600, 600, image::imageops::FilterType::Triangle);
        let from = Instant::now();
        let lines = crate::platform::macos::ocr::recognize(&big).unwrap();
        println!("这边第一次识字：{} 行，{} 毫秒", lines.len(), from.elapsed().as_millis());
        assert!(lines.len() == 2 && from.elapsed() < Duration::from_secs(5));
    }

    /// 真机上量：预热刚做了 5 秒，用户点了识字。做完预热马上轮到，不会从头再等一遍
    #[test]
    #[ignore]
    fn smoke_click_while_warming() {
        let from = Instant::now();
        let (stamp, todo) = todo(0);
        *STATE.lock() = todo.into_inner();
        let warming = std::thread::spawn(|| warm_once(&STATE, || Some(child("warm"))));
        std::thread::sleep(Duration::from_secs(5));
        let image = image::load_from_memory(include_bytes!("ocr_warm.png")).unwrap().to_rgba8();
        for i in 1..=5 {
            let clicked = Instant::now();
            let lines = crate::platform::macos::ocr::recognize(&image).unwrap();
            println!("第 {i} 次点等了 {} 毫秒，{} 行，离开始预热 {} 毫秒", clicked.elapsed().as_millis(), lines.len(), from.elapsed().as_millis());
            assert_eq!(lines.len(), 2);
        }
        warming.join().unwrap();
        assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "甲\nok");
        std::fs::remove_file(&stamp).unwrap();
    }

    /// 真机上量：识过字以后模型被系统清掉（这里只删测试程序自己那份），再识字先重备一次，照样认得出来。
    /// `cargo test -- --ignored smoke_purged_model --nocapture`
    #[test]
    #[ignore]
    fn smoke_purged_model() {
        let exe = std::env::current_exe().unwrap();
        let me = exe.file_name().unwrap().to_str().unwrap();
        assert!(me.starts_with("chenocr_lib-"), "只许删测试程序的缓存");
        let caches = PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Caches");
        let image = sample().unwrap();
        let read = || {
            let from = Instant::now();
            let lines = crate::platform::macos::ocr::recognize(&image).unwrap().len();
            println!("{lines} 行，{} 毫秒", from.elapsed().as_millis());
            assert_eq!(lines, 2);
        };
        read();
        std::fs::remove_dir_all(caches.join(me).join("com.apple.e5rt.e5bundlecache")).unwrap();
        assert!(!reads(), "没坏，这一趟白测");
        println!("模型清掉了");
        read();
        read();
    }
}
