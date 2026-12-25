use std::collections::VecDeque;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, Response};
use parking_lot::Mutex;

use super::super::tests::{scratch, TEST_PUBKEY};
use super::*;

const VERSION: &str = "9.9.9";
const SIZE: usize = 1_000_000;
/// 用测试钥匙给 [`payload`] 签的，签的时候文件名是 `DATO-OCR_9.9.9_big.bin`
const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUZXBrOHpVcjRRUmQ3TkxINy9yTWVROFZSb2F3c0lYZWZab05mTnZWalE4RVBNMXArMzkzdEx6WXl6cVZqMlZmQUdWSWxOSklXTDJINjhoSHp1M2JRY2x0NGY2b1NHT3c0PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MDQ0MjU2CWZpbGU6REFUTy1PQ1JfOS45LjlfYmlnLmJpbgpPT0RwOVFTZGZtVkJDWW1XT1N2aU5DbG96bW1BV01lNHhEdFVCVEJTSnpXajM1SHQ1eUpIOS9WWHliVmpDQ0xETlY5VzFtbHNUV1IvcWRnVFdCSFFCUT09Cg==";
const ETAG_A: &str = "\"a\"";

fn payload() -> Vec<u8> {
    (0..SIZE).map(|i| (i * 31 + i / 251) as u8).collect()
}

/// 服务器对一次请求怎么答
#[derive(Clone, Debug)]
enum Reply {
    /// 正常：带 Range 就给 206
    Good,
    /// 正常，但发了这么多字节就断线
    CutAfter(usize),
    /// 不认 Range，总是从头整个发
    Full,
    /// 不认 Range，发了这么多字节就断线
    FullCut(usize),
    Status(u16),
    /// 206，但给的不是要的那一段
    WrongRange,
    /// 内容被改过
    Tampered,
    /// 上网登录页：200，内容完全不相干
    Portal,
    /// 发一点就一直不动
    Hang,
}

#[derive(Default)]
struct Server {
    replies: Mutex<VecDeque<Reply>>,
    /// 每次请求带的 (Range, If-Range, Accept-Encoding)
    seen: Mutex<Vec<(Option<String>, Option<String>, Option<String>)>>,
}

impl Server {
    fn hits(&self) -> usize {
        self.seen.lock().len()
    }

    fn range(&self, n: usize) -> Option<String> {
        self.seen.lock()[n].0.clone()
    }
}

/// 起一个本地服务器：依次照 `replies` 答，答完了都按正常的来
async fn serve(replies: &[Reply]) -> (Arc<Server>, Platform) {
    let server = Arc::new(Server {
        replies: Mutex::new(replies.iter().cloned().collect()),
        ..Default::default()
    });
    let shared = server.clone();
    let app = axum::Router::new().route(
        "/pkg",
        axum::routing::get(move |headers: HeaderMap| {
            let shared = shared.clone();
            async move { answer(&shared, &headers) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let package = Platform {
        url: format!("http://127.0.0.1:{port}/pkg"),
        signature: SIGNATURE.into(),
        size: Some(SIZE as u64),
    };
    (server, package)
}

fn answer(server: &Server, headers: &HeaderMap) -> Response<Body> {
    let get = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
    let range = get("range");
    server.seen.lock().push((range.clone(), get("if-range"), get("accept-encoding")));
    let reply = server.replies.lock().pop_front().unwrap_or(Reply::Good);
    let start: usize = range
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse().ok())
        .unwrap_or(0);
    let mut data = payload();
    let (from, status, cut) = match reply {
        Reply::Status(code) => {
            return Response::builder().status(code).body(Body::empty()).unwrap();
        }
        Reply::Portal => return Response::new(Body::from("<html>请先登录</html>")),
        Reply::Good => (start, if start > 0 { 206 } else { 200 }, None),
        Reply::CutAfter(n) => (start, if start > 0 { 206 } else { 200 }, Some(n)),
        Reply::Full => (0, 200, None),
        Reply::FullCut(n) => (0, 200, Some(n)),
        Reply::WrongRange => (start + 1, 206, None),
        Reply::Tampered => {
            data[SIZE - 1] ^= 1;
            (start, if start > 0 { 206 } else { 200 }, None)
        }
        Reply::Hang => (start, if start > 0 { 206 } else { 200 }, Some(300_000)),
    };
    let rest = data.split_off(from);
    let length = rest.len();
    let hang = matches!(reply, Reply::Hang);
    // 一块块发；要断的发够了就出错，hyper 会直接掐掉连接
    let mut chunks: Vec<Result<Bytes, std::io::Error>> = Vec::new();
    for chunk in rest[..cut.unwrap_or(length)].chunks(50_000) {
        chunks.push(Ok(Bytes::copy_from_slice(chunk)));
    }
    let body = futures_util::stream::unfold((chunks.into_iter(), cut.is_some()), move |(mut it, broken)| async move {
        // 让前面的先真的发出去
        tokio::time::sleep(Duration::from_millis(2)).await;
        match it.next() {
            Some(chunk) => Some((chunk, (it, broken))),
            None if hang => std::future::pending().await,
            None if broken => Some((Err(std::io::Error::other("断线")), (it, false))),
            None => None,
        }
    });
    let mut res = Response::new(Body::from_stream(body));
    *res.status_mut() = axum::http::StatusCode::from_u16(status).unwrap();
    let h = res.headers_mut();
    h.insert("etag", HeaderValue::from_static(ETAG_A));
    h.insert("content-length", HeaderValue::from(length));
    if status == 206 {
        let text = format!("bytes {from}-{}/{SIZE}", SIZE - 1);
        h.insert("content-range", HeaderValue::from_str(&text).unwrap());
    }
    res
}

const QUICK: [Duration; 4] = [Duration::from_millis(5); 4];

struct Run {
    dir: PathBuf,
    epoch: watch::Sender<u64>,
    progress: Vec<Option<f32>>,
}

impl Run {
    fn new(name: &str) -> Self {
        Self {
            dir: scratch(name),
            epoch: watch::Sender::new(1),
            progress: Vec::new(),
        }
    }

    async fn fetch(&mut self, package: &Platform) -> Result<PathBuf, Stop> {
        self.fetch_waiting(package, &QUICK).await
    }

    async fn fetch_waiting(&mut self, package: &Platform, waits: &[Duration]) -> Result<PathBuf, Stop> {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mine = *self.epoch.borrow();
        let mut cancel = Cancel::new(self.epoch.subscribe(), mine);
        let req = Request {
            version: VERSION,
            package,
            pubkey: TEST_PUBKEY,
            waits,
        };
        let progress = &mut self.progress;
        fetch(&client, &self.dir, &req, &mut cancel, &mut |p| progress.push(p)).await
    }

    fn part(&self) -> PathBuf {
        self.dir.join(format!("{}.part", package_name(VERSION)))
    }

    /// 假装上次下了一半：内容 + 来历
    fn leave_part(&self, data: &[u8], package: &Platform) {
        std::fs::write(self.part(), data).unwrap();
        let info = PartInfo {
            version: VERSION.into(),
            url: package.url.clone(),
            signature: package.signature.clone(),
            etag: Some(ETAG_A.into()),
            size: Some(SIZE as u64),
        };
        write_json(&self.dir.join(format!("{}.part.json", package_name(VERSION))), &info).unwrap();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn check_file(file: &Path) {
    assert!(std::fs::read(file).unwrap() == payload(), "下下来的内容不对");
    assert_eq!(file.file_name().unwrap().to_str().unwrap(), package_name(VERSION));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn downloads_and_reports_progress() {
    let (server, package) = serve(&[]).await;
    let mut run = Run::new("plain");
    let file = run.fetch(&package).await.unwrap();
    check_file(&file);
    assert_eq!(server.hits(), 1);
    // 不要压缩，压缩过的没法按字节续
    assert_eq!(server.seen.lock()[0].2.as_deref(), Some("identity"));
    assert_eq!(run.progress.last(), Some(&Some(1.0)));
    assert!(run.progress.windows(2).all(|w| w[0] <= w[1]));
    // 半截的和它的来历都收走了
    let left: Vec<_> = std::fs::read_dir(&run.dir).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(left, vec![file]);
}

/// 断线两次，都从断的地方接着下
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumes_after_the_connection_drops() {
    let (server, package) = serve(&[Reply::CutAfter(400_000), Reply::CutAfter(200_000)]).await;
    let mut run = Run::new("resume");
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.hits(), 3);
    let start = |n: usize| -> usize {
        server.range(n).unwrap().trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap()
    };
    assert!(start(1) > 0 && start(1) <= 400_000);
    assert!(start(2) > start(1));
    // 带着标记，服务器上的文件换了就会整个重发
    assert_eq!(server.seen.lock()[1].1.as_deref(), Some(ETAG_A));
}

/// 关掉软件再打开：上次剩下的半截接着用
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumes_the_part_left_by_last_run() {
    let (server, package) = serve(&[]).await;
    let mut run = Run::new("reopen");
    run.leave_part(&payload()[..600_000], &package);
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.range(0).as_deref(), Some("bytes=600000-"));

    // 剩下的正好是完整的（下完、还没验签就退出了）：不用再连
    let (server, package) = serve(&[]).await;
    let mut run = Run::new("whole");
    run.leave_part(&payload(), &package);
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.hits(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn part_of_another_build_is_thrown_away() {
    let (server, package) = serve(&[]).await;
    let mut run = Run::new("other");
    let other = Platform {
        signature: "另一次签的".into(),
        ..package.clone()
    };
    run.leave_part(&[7; 1000], &other);
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.range(0), None);
}

/// 服务器不支持续传、续传的位置不对、说范围不对：都能退回从头下
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn falls_back_to_a_full_download() {
    for (name, second) in [
        ("norange", Reply::Full),
        ("badrange", Reply::WrongRange),
        ("416", Reply::Status(416)),
    ] {
        let (_server, package) = serve(&[Reply::CutAfter(400_000), second]).await;
        let mut run = Run::new(name);
        check_file(&run.fetch(&package).await.unwrap_or_else(|e| panic!("{name}：{e:?}")));
    }
}

/// 半截的内容和服务器上的对不上（中途换过文件）：验签没过，从头再下一次
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_splice_is_downloaded_again() {
    let (server, package) = serve(&[]).await;
    let mut run = Run::new("splice");
    run.leave_part(&vec![0; 500_000], &package);
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.hits(), 2);
    assert_eq!(server.range(1), None, "第二次是从头下的");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tampered_package_is_refused() {
    let (server, package) = serve(&[Reply::Tampered, Reply::Tampered, Reply::Tampered]).await;
    let mut run = Run::new("tampered");
    let Err(Stop::Failed(err)) = run.fetch(&package).await else {
        panic!("改过的包不该通过");
    };
    assert!(err.to_string().contains("签名校验失败"), "{err}");
    assert_eq!(server.hits(), 1, "是完整下的，不用再来一遍");
    assert!(!run.part().exists(), "坏的不留");
    assert!(!run.dir.join(package_name(VERSION)).exists());
}

/// 没有这个文件：马上去看另一个渠道，不干等；服务器忙：等几次再说
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_errors() {
    let (server, package) = serve(&[Reply::Status(404)]).await;
    let mut run = Run::new("404");
    let Err(Stop::Unreachable(err)) = run.fetch(&package).await else {
        panic!("404 该换个地址试");
    };
    assert!(err.to_string().contains("404"), "{err}");
    assert_eq!(server.hits(), 1);

    let busy = vec![Reply::Status(503); 9];
    let (server, package) = serve(&busy).await;
    assert!(matches!(run.fetch(&package).await, Err(Stop::Unreachable(_))));
    assert_eq!(server.hits(), 1 + QUICK.len());

    let (_, package) = serve(&[Reply::Status(503), Reply::Status(429)]).await;
    check_file(&run.fetch(&package).await.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_listening() {
    // 占一个端口再放掉，保证没人在听
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let package = Platform {
        url: format!("http://127.0.0.1:{port}/pkg"),
        signature: SIGNATURE.into(),
        size: None,
    };
    let mut run = Run::new("refused");
    let Err(Stop::Unreachable(err)) = run.fetch(&package).await else {
        panic!("连不上");
    };
    assert!(err.to_string().contains("连不上"), "{err}");
    assert!(!err.to_string().contains("127.0.0.1"), "报错里不带网址");
}

/// 慢而断断续续的网：每次只来得及收 30 万字节，重试次数会清零，最后还是下得完
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steady_progress_resets_the_retries() {
    let (server, package) = serve(&[Reply::CutAfter(300_000), Reply::CutAfter(300_000), Reply::CutAfter(300_000)]).await;
    let mut run = Run::new("steady");
    check_file(&run.fetch_waiting(&package, &QUICK[..1]).await.unwrap());
    assert_eq!(server.hits(), 4);
}

/// 不支持续传、又总在同一个地方断：每次都"收到了很多"，但没有进展，不能没完没了
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gives_up_when_there_is_no_progress() {
    let (server, package) = serve(&vec![Reply::FullCut(400_000); 50]).await;
    let mut run = Run::new("stuck");
    assert!(matches!(run.fetch(&package).await, Err(Stop::Unreachable(_))));
    assert!(server.hits() <= 2 + QUICK.len(), "试了 {} 次", server.hits());
}

/// 酒店上网登录页之类的顶替了下载：不能把已经下好的半截盖掉
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn captive_portal_does_not_eat_the_part() {
    let (_, package) = serve(&[Reply::Portal]).await;
    let mut run = Run::new("portal");
    run.leave_part(&payload()[..600_000], &package);
    assert!(matches!(run.fetch(&package).await, Err(Stop::Unreachable(_))));
    assert_eq!(std::fs::metadata(run.part()).unwrap().len(), 600_000);
    check_file(&run.fetch(&package).await.unwrap());
}

/// 取消：马上停，不等数据；半截的留着，下次接着下
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_stops_at_once_and_keeps_the_part() {
    let (server, package) = serve(&[Reply::Hang]).await;
    let mut run = Run::new("cancel");
    let epoch = run.epoch.clone();
    let asked = Arc::new(Mutex::new(None));
    let mark = asked.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        *mark.lock() = Some(std::time::Instant::now());
        epoch.send_replace(2);
    });
    assert!(matches!(run.fetch(&package).await, Err(Stop::Cancelled)));
    let waited = asked.lock().unwrap().elapsed();
    assert!(waited < Duration::from_millis(500), "{waited:?}");
    let got = std::fs::metadata(run.part()).unwrap().len();
    assert!(got > 0);
    check_file(&run.fetch(&package).await.unwrap());
    assert_eq!(server.range(1), Some(format!("bytes={got}-")));
}

/// 这个渠道下不动，换另一个渠道的同版本地址；半截的接着用
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switches_to_the_other_channel() {
    let (_, broken) = serve(&[Reply::CutAfter(400_000), Reply::Status(404)]).await;
    let (server, good) = serve(&[]).await;
    let run = Run::new("channels");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let go = |package: Platform, others: Vec<Platform>| {
        let (client, dir, epoch) = (client.clone(), run.dir.clone(), run.epoch.subscribe());
        async move {
            let req = Request {
                version: VERSION,
                package: &package,
                pubkey: TEST_PUBKEY,
                waits: &QUICK,
            };
            fetch_first(&client, &dir, &req, async { others }, &mut Cancel::new(epoch, 1), &mut |_| {}).await
        }
    };
    let (file, from) = go(broken, vec![good.clone()]).await.unwrap();
    check_file(&file);
    assert_eq!(from.url, good.url);
    let seen = server.seen.lock()[0].clone();
    assert!(seen.0.is_some(), "签名一样就是同一个文件，接着下");
    assert!(seen.1.is_none(), "换了服务器，原来的标记不能带过去");

    // 哪边都没有：说最后一个的原因
    let (_, a) = serve(&[Reply::Status(404)]).await;
    let (_, b) = serve(&[Reply::Status(410)]).await;
    let _ = std::fs::remove_file(&file);
    let Err(Stop::Unreachable(err)) = go(a, vec![b]).await else {
        panic!("都没有");
    };
    assert!(err.to_string().contains("410"), "{err}");

    // 验签没过就停，不去别处碰运气
    let (_, bad) = serve(&[Reply::Tampered]).await;
    assert!(matches!(go(bad, vec![good]).await, Err(Stop::Failed(_))));
}

// ── 重开软件后认出下好的包 ──

fn staged(dir: &Path, change: impl FnOnce(&mut Staged)) -> PathBuf {
    let file = dir.join(package_name(VERSION));
    std::fs::write(&file, payload()).unwrap();
    let mut s = Staged {
        version: VERSION.into(),
        file: package_name(VERSION),
        url: "https://x".into(),
        signature: SIGNATURE.into(),
        size: SIZE as u64,
        info: UpdateInfo {
            version: VERSION.into(),
            notes: Some("简介".into()),
            ..Default::default()
        },
        source: "https://m".into(),
    };
    change(&mut s);
    save_staged(dir, &s).unwrap();
    file
}

#[test]
fn staged_package_survives_reopen() {
    let dir = scratch("staged");
    let file = staged(&dir, |_| {});
    let (s, found) = load_staged(&dir, "0.3.5", TEST_PUBKEY).unwrap();
    assert_eq!(found, file);
    assert_eq!((s.version.as_str(), s.source.as_str()), (VERSION, "https://m"));
    assert_eq!(s.info.notes.as_deref(), Some("简介"));

    // 已经是这个版本了、或者更新
    assert!(load_staged(&dir, VERSION, TEST_PUBKEY).is_none());
    assert!(load_staged(&dir, "10.0.0", TEST_PUBKEY).is_none());
    // 大小不对
    staged(&dir, |s| s.size += 1);
    assert!(load_staged(&dir, "0.3.5", TEST_PUBKEY).is_none());
    // 想指到别的文件去
    staged(&dir, |s| s.file = "../../x".into());
    assert!(load_staged(&dir, "0.3.5", TEST_PUBKEY).is_none());
    // 大小一样、内容被改过
    staged(&dir, |_| {});
    let mut data = payload();
    data[0] ^= 1;
    std::fs::write(&file, data).unwrap();
    assert!(load_staged(&dir, "0.3.5", TEST_PUBKEY).is_none());
    // 文件没了
    std::fs::remove_file(&file).unwrap();
    assert!(load_staged(&dir, "0.3.5", TEST_PUBKEY).is_none());
    // 记的东西坏了、目录都没有
    std::fs::write(dir.join(STAGED), "{").unwrap();
    assert!(load_staged(&dir, "0.3.5", TEST_PUBKEY).is_none());
    assert!(load_staged(&dir.join("none"), "0.3.5", TEST_PUBKEY).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clear_keeps_only_the_wanted_version() {
    let dir = scratch("clear");
    let names = |dir: &Path| {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    staged(&dir, |_| {});
    let old = package_name("9.0.0");
    for f in [old.clone(), format!("{old}.part"), format!("{old}.part.json"), "别的".into()] {
        std::fs::write(dir.join(f), "x").unwrap();
    }
    std::fs::create_dir(dir.join("DATO-OCR_9.0.0_unpacked")).unwrap();
    clear(&dir, Some(VERSION));
    let mut want = vec![package_name(VERSION), STAGED.to_string()];
    want.sort();
    assert_eq!(names(&dir), want);
    // 换成更新的版本：旧的下好的不要了
    clear(&dir, Some("10.0.0"));
    assert!(names(&dir).is_empty());

    // 下了一半的留给下次
    let part = package_name(VERSION);
    let info = PartInfo {
        version: VERSION.into(),
        ..Default::default()
    };
    std::fs::write(dir.join(format!("{part}.part")), "x").unwrap();
    write_json(&dir.join(format!("{part}.part.json")), &info).unwrap();
    assert_eq!(unfinished(&dir, "0.3.5").as_deref(), Some(VERSION));
    assert_eq!(unfinished(&dir, VERSION), None);
    clear(&dir, Some(VERSION));
    assert_eq!(names(&dir).len(), 2);
    clear(&dir, None);
    assert!(names(&dir).is_empty());
    clear(&dir.join("none"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disk_full_is_told_apart() {
    let full = if cfg!(windows) { 112 } else { 28 };
    let Stop::Failed(err) = disk_stop(std::io::Error::from_raw_os_error(full)) else {
        panic!("磁盘满了换地址也没用");
    };
    assert!(err.to_string().contains("磁盘空间不够"), "{err}");
    let Stop::Failed(err) = disk_stop(std::io::Error::from_raw_os_error(5)) else {
        panic!("写不了盘换地址也没用");
    };
    assert!(!err.to_string().contains("磁盘空间不够"), "{err}");
}

#[test]
fn content_range_parsing() {
    assert_eq!(parse_range("bytes 100-199/200"), Some((100, Some(200))));
    assert_eq!(parse_range("bytes 0-9/*"), Some((0, None)));
    assert_eq!(parse_range("bytes */200"), None);
    assert_eq!(parse_range("items 1-2/3"), None);
}
