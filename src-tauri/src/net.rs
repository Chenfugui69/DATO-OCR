//! 联网用的 HTTP 客户端：按设置里的网络选项（系统代理 / 直连 / 自定义代理）构建，设置变了才重建。

use std::convert::Infallible;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use axum::body::Bytes;
use parking_lot::Mutex;
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, COOKIE, LOCATION, PROXY_AUTHORIZATION};
use reqwest::Method;
use tauri::AppHandle;

use crate::error::{AppError, AppResult};
use crate::state::state;

// 每次进入离线模式都使旧请求失效。即使用户马上重新联网，也不重发原来的内容。
static DISCONNECT: LazyLock<tokio::sync::watch::Sender<()>> =
    LazyLock::new(|| tokio::sync::watch::channel(()).0);

/// 建好的客户端，按用途各留一个
static CLIENTS: Mutex<Vec<(Purpose, String, reqwest::Client)>> = Mutex::new(Vec::new());

pub fn disconnect() {
    DISCONNECT.send_replace(());
    // 用过的连接会在客户端里空着等下一次：不丢掉的话，离线了还和翻译、AI 的服务器连着
    CLIENTS.lock().clear();
}

fn offline_error() -> AppError {
    AppError::Offline("已开启完全离线模式，请先在通用设置中关闭后再试")
}

pub fn require_online(app: &AppHandle) -> AppResult<()> {
    if state(app).settings.read().general.offline_mode {
        return Err(offline_error());
    }
    Ok(())
}

/// 先订阅再读设置，避免切换时漏掉通知。离线时不会轮询请求，切换后丢弃进行中的网络 future。
pub async fn while_online<T>(app: &AppHandle, work: impl Future<Output = AppResult<T>>) -> AppResult<T> {
    let interrupted = DISCONNECT.subscribe();
    guarded(interrupted, require_online(app), work).await
}

async fn guarded<T>(
    mut interrupted: tokio::sync::watch::Receiver<()>,
    permission: AppResult<()>,
    work: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    permission?;
    tokio::select! {
        biased;
        _ = interrupted.changed() => Err(offline_error()),
        result = work => result,
    }
}

/// 多大的内容要分片发，一片多大
const WHOLE_MAX: usize = 256 * 1024;
const SLICE: usize = 64 * 1024;

/// 把 `body` 发出去。**传图片这类大块内容一律走这里**，别直接 `.body(...)`。
///
/// 整块交出去的内容，丢掉请求也停不下来：底层先把手上的写完才断，切到离线、点了停止之后整张图还是传完了。
/// 切成小片一片一片给，停下时手上只剩几片。
pub(crate) async fn send(request: reqwest::RequestBuilder, body: impl Into<Bytes>) -> AppResult<reqwest::Response> {
    let body: Bytes = body.into();
    if body.len() <= WHOLE_MAX {
        return Ok(request.body(body).send().await?);
    }
    // 自己写明长度：不写就成了分块编码，很多图床、网盘不收
    let mut request = request.header(CONTENT_LENGTH, body.len());
    for _ in 0..MAX_HOPS {
        let again = request.try_clone();
        let resp = request.body(sliced(body.clone())).send().await?;
        let Some(again) = again else { return Ok(resp) };
        let (client, built) = again.build_split();
        let mut built = built?;
        // 要把内容原样再发一遍的跳转，切了片的 reqwest 不会替我们重发。301 / 302 只有 POST 是改成 GET 不带内容的
        // （那种它自己会跟），PUT 照样得重发，不少网盘这么换路径
        let resend = match resp.status().as_u16() {
            307 | 308 => true,
            301 | 302 => built.method() != Method::POST,
            _ => false,
        };
        let from = resp.url();
        let next = resend
            .then(|| resp.headers().get(LOCATION)?.to_str().ok())
            .flatten()
            .and_then(|to| from.join(to).ok())
            .filter(|to| same_host(from, to) && !loses_tls(from, to));
        let Some(next) = next else { return Ok(resp) };
        // 端口变了就是另一个服务，账号密码不带过去，和 reqwest 自己跟的时候一样
        if from.port_or_known_default() != next.port_or_known_default() {
            for name in [AUTHORIZATION, COOKIE, PROXY_AUTHORIZATION] {
                built.headers_mut().remove(name);
            }
        }
        *built.url_mut() = next;
        request = reqwest::RequestBuilder::from_parts(client, built);
    }
    Err(AppError::Network("跳转太多次".into()))
}

fn sliced(body: Bytes) -> reqwest::Body {
    let parts = (0..body.len())
        .step_by(SLICE)
        .map(move |at| Ok::<_, Infallible>(body.slice(at..(at + SLICE).min(body.len()))));
    reqwest::Body::wrap_stream(futures_util::stream::iter(parts))
}

/// 最多跟几次跳转
const MAX_HOPS: usize = 5;

fn same_host(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.host_str() == to.host_str()
}

/// 从加密的跳到不加密的：跟过去的话，图和 `x-api-key` 这类密钥就在网上明着传了
fn loses_tls(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.scheme() == "https" && to.scheme() != "https"
}

pub(crate) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36 Edg/130.0";

/// 翻译请求的兜底超时：比 `translate::time_limit` 给得最多的（90 秒）再长一点，平时轮不到它
const TRANSLATE_BACKSTOP: Duration = Duration::from_secs(100);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// 翻译：5 秒还连不上就算了。整个一次翻译等多久由 `translate::time_limit` 管
    Translate,
    /// AI 对话：流式输出可能持续几分钟，不设总超时，由用户随时停止
    Ai,
    /// WebDAV 网盘同步：传图片可能要一会儿
    Sync,
    /// 检查更新：拿一个小 JSON
    Update,
    /// 下载安装包：几十 MB，不设总超时，只要一直有数据进来就行
    Download,
    /// 截图上传到用户配置的图床：传一张图（长截图、GIF 可能几十 MB），给足总时间；不跟跨主机的重定向
    Upload,
}

pub fn client(app: &AppHandle, purpose: Purpose) -> reqwest::Client {
    let net = state(app).settings.read().network.clone();
    let key = format!("{}|{}", net.proxy_mode, net.proxy_url);
    let mut cache = CLIENTS.lock();
    if let Some((_, _, c)) = cache.iter().find(|(p, k, _)| *p == purpose && *k == key) {
        return c.clone();
    }
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(if purpose == Purpose::Translate {
            5
        } else {
            15
        }));
    builder = match purpose {
        Purpose::Translate => builder.timeout(TRANSLATE_BACKSTOP),
        Purpose::Ai => builder.read_timeout(Duration::from_secs(120)),
        Purpose::Sync => builder.timeout(Duration::from_secs(90)),
        Purpose::Update => builder.timeout(Duration::from_secs(20)),
        Purpose::Download => builder.read_timeout(Duration::from_secs(60)),
        Purpose::Upload => builder.timeout(Duration::from_secs(180)),
    };
    // 上传的请求头里也带着用户填的令牌（`Authorization`、`X-API-Key`……），同样只跟同主机的跳转
    if purpose == Purpose::Ai || purpose == Purpose::Upload {
        // 自定义接口地址跳到别的主机时，reqwest 只会去掉 Authorization，`x-api-key` 这类自定义头会跟着带过去：
        // 只跟同一主机内的跳转，跨主机的、从 https 掉到 http 的停下（把 3xx 原样交回去，当作出错）
        builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            let stays = attempt
                .previous()
                .last()
                .is_some_and(|prev| same_host(prev, attempt.url()) && !loses_tls(prev, attempt.url()));
            if stays && attempt.previous().len() < MAX_HOPS {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    }
    builder = match net.proxy_mode.as_str() {
        "none" => builder.no_proxy(),
        "custom" if !net.proxy_url.is_empty() => {
            let url = if net.proxy_url.contains("://") {
                net.proxy_url.clone()
            } else {
                format!("http://{}", net.proxy_url)
            };
            match reqwest::Proxy::all(&url) {
                Ok(proxy) => builder.proxy(proxy),
                Err(err) => {
                    tracing::warn!("代理地址无效，改用系统代理：{err}");
                    builder
                }
            }
        }
        // system：reqwest 默认读 HTTP(S)_PROXY 环境变量和系统的代理设置（Windows / macOS）
        _ => builder,
    };
    // 构建失败（多半是系统的 TLS / 代理配置有问题）时不能退回 `Client::default()`：那个没有任何超时，
    // 翻译换源、AI 流式读都靠超时兜底，请求挂住就一直挂着。退回一个只带同样超时、不配代理的最简客户端
    let client = match builder.build() {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!("按网络设置构建 HTTP 客户端失败，改用最简配置：{err}");
            fallback_client(purpose)
        }
    };
    cache.retain(|(p, _, _)| *p != purpose);
    cache.push((purpose, key, client.clone()));
    client
}

/// 和上面同样的超时，别的都不配。还失败就只能用默认客户端了（再记一笔）
fn fallback_client(purpose: Purpose) -> reqwest::Client {
    let connect = Duration::from_secs(if purpose == Purpose::Translate { 5 } else { 15 });
    let builder = reqwest::Client::builder().connect_timeout(connect);
    let builder = match purpose {
        Purpose::Translate => builder.timeout(TRANSLATE_BACKSTOP),
        Purpose::Ai => builder.read_timeout(Duration::from_secs(120)),
        Purpose::Sync => builder.timeout(Duration::from_secs(90)),
        Purpose::Update => builder.timeout(Duration::from_secs(20)),
        Purpose::Download => builder.read_timeout(Duration::from_secs(60)),
        Purpose::Upload => builder.timeout(Duration::from_secs(180)),
    };
    // 退回的最简客户端也不能跟着跨主机跳转把令牌带过去：上传干脆不跟任何跳转
    let builder = if purpose == Purpose::Upload {
        builder.redirect(reqwest::redirect::Policy::none())
    } else {
        builder
    };
    builder.build().unwrap_or_else(|err| {
        tracing::error!("最简 HTTP 客户端也建不出来，用默认的（没有超时）：{err}");
        reqwest::Client::default()
    })
}

/// 按设置里的网络选项，访问 `url` 该走哪个代理（给只认环境变量的外部程序用）。
/// 直连、没设代理的返回 None
pub fn proxy_for(app: &AppHandle, url: &str) -> Option<String> {
    let net = state(app).settings.read().network.clone();
    match net.proxy_mode.as_str() {
        "none" => None,
        "custom" if !net.proxy_url.is_empty() => Some(if net.proxy_url.contains("://") {
            net.proxy_url
        } else {
            format!("http://{}", net.proxy_url)
        }),
        _ => {
            let matcher = hyper_util::client::proxy::matcher::Matcher::from_system();
            let hit = matcher.intercept(&url.parse().ok()?)?;
            Some(hit.uri().to_string().trim_end_matches('/').to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offline_never_polls_the_request_or_replays_it_after_reconnect() {
        let (tx, rx) = tokio::sync::watch::channel(());
        let mut started = 0;
        let work = async { started += 1; Ok(()) };
        assert!(guarded(rx, Err(offline_error()), work).await.is_err());
        assert_eq!(started, 0);
        let old = tx.subscribe();
        tx.send_replace(());
        assert!(guarded(old, Ok(()), async { started += 1; Ok(()) }).await.is_err());
        assert_eq!(started, 0);
        assert_eq!(guarded(tx.subscribe(), Ok(()), async { Ok(7) }).await.unwrap(), 7);
    }

    #[tokio::test]
    async fn switching_offline_cancels_an_in_progress_request() {
        let (tx, rx) = tokio::sync::watch::channel(());
        let pending = guarded(rx, Ok(()), async {
            tx.send_replace(());
            std::future::pending::<AppResult<()>>().await
        });
        let result = tokio::time::timeout(Duration::from_secs(1), pending).await;
        assert!(matches!(result, Ok(Err(AppError::Offline(_)))));
    }

    /// 图传到一半切到离线：服务器那边一秒内就断，剩下的没传出去
    #[tokio::test(flavor = "multi_thread")]
    async fn switching_offline_cuts_an_upload_in_the_middle() {
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        use std::sync::Arc;
        use tokio::io::AsyncReadExt;
        const TOTAL: usize = 40 << 20;
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        // 收得少、收得慢，像家里的上行：不然本机回环一眨眼就传完了
        socket.set_recv_buffer_size(64 * 1024).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let server = socket.listen(1).unwrap();
        let port = server.local_addr().unwrap().port();
        let got = Arc::new(AtomicU64::new(0));
        let count = got.clone();
        let hung_up = tokio::spawn(async move {
            let (mut conn, _) = server.accept().await.unwrap();
            let mut buf = vec![0u8; 64 * 1024];
            let mut head = String::new();
            while let Ok(n @ 1..) = conn.read(&mut buf).await {
                if head.is_empty() {
                    head = String::from_utf8_lossy(&buf[..n.min(1024)]).to_lowercase();
                }
                count.fetch_add(n as u64, SeqCst);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            head
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let interrupted = DISCONNECT.subscribe();
        let upload = tokio::spawn(async move {
            let request = client.post(format!("http://127.0.0.1:{port}/up"));
            guarded(interrupted, Ok(()), send(request, vec![7u8; TOTAL])).await
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        let before = got.load(SeqCst);
        assert!(before > 0 && !hung_up.is_finished(), "还没传到一半");

        disconnect();
        let started = std::time::Instant::now();
        let head = tokio::time::timeout(Duration::from_secs(1), hung_up).await.expect("一秒了还没断开").unwrap();
        let after = got.load(SeqCst) - before;
        println!("切离线前收到 {} KB，之后又收到 {} KB，{:?} 断开", before >> 10, after >> 10, started.elapsed());
        assert!(matches!(upload.await.unwrap(), Err(AppError::Offline(_))));
        assert!(got.load(SeqCst) < TOTAL as u64 / 2, "停下之后还在传：又收到 {after} 字节");
        // 很多图床、网盘不收分块编码
        assert!(head.contains(&format!("content-length: {TOTAL}")) && !head.contains("transfer-encoding"), "{head}");
    }

    /// 大块内容遇到 307 / 308：同一主机上照样重发一遍，跳到别的主机就停下，不把内容和令牌带过去
    #[tokio::test]
    async fn sliced_bodies_follow_redirects_on_the_same_host_only() {
        use axum::extract::DefaultBodyLimit;
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::{post, put};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        // 先把内容收完再回：没收完就回的话 axum 会直接断开连接，那边还在发就报错，测试时好时坏
        let to = |code: StatusCode, url: String| move |_: Bytes| async move { (code, [(LOCATION, url)]) };
        let app = axum::Router::new()
            .route("/moved", put(to(StatusCode::PERMANENT_REDIRECT, "/kept".into())))
            .route("/away", put(to(StatusCode::TEMPORARY_REDIRECT, format!("http://localhost:{port}/kept"))))
            .route("/loop", put(to(StatusCode::PERMANENT_REDIRECT, "/loop".into())))
            .route("/seen", post(to(StatusCode::SEE_OTHER, "/done".into())))
            .route("/done", axum::routing::get(|| async { "done" }))
            .route(
                "/kept",
                put(|headers: HeaderMap, body: Bytes| async move {
                    let token = headers["x-api-key"].to_str().unwrap().to_string();
                    format!("{token} {} {}", headers["content-length"].to_str().unwrap(), body.len())
                }),
            )
            .layer(DefaultBodyLimit::disable());
        tokio::spawn(async move { axum::serve(listener, app).await });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let big = Bytes::from(vec![1u8; WHOLE_MAX + 12_345]);
        let put = |path: &str| send(client.put(format!("http://127.0.0.1:{port}/{path}")).header("x-api-key", "k"), big.clone());
        let kept = put("moved").await.unwrap();
        assert_eq!(kept.text().await.unwrap(), format!("k {0} {0}", big.len()));
        assert_eq!(put("away").await.unwrap().status(), 307);
        assert!(put("loop").await.is_err());
        // 303 是叫人去看结果，不带内容，和小的一样照跟
        let seen = send(client.post(format!("http://127.0.0.1:{port}/seen")), big.clone()).await.unwrap();
        assert_eq!(seen.text().await.unwrap(), "done");
    }

    /// 大的和小的走的是两条路（小的由 reqwest 跟跳转，大的自己跟），结果要一样：PUT 遇到 301 / 302 带着内容重发；
    /// 同一台机器换了端口就不带账号密码
    #[tokio::test]
    async fn big_and_small_bodies_follow_redirects_alike() {
        use axum::extract::DefaultBodyLimit;
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::{any, put};
        /// 收到的是什么方法、多长、带没带账号密码和自己加的头
        async fn seen(method: axum::http::Method, headers: HeaderMap, body: Bytes) -> String {
            let has = |name: &str| headers.contains_key(name);
            format!("{method} {} {} {} {}", body.len(), has("authorization"), has("cookie"), has("x-api-key"))
        }
        let here = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, other_port) = (here.local_addr().unwrap().port(), other.local_addr().unwrap().port());
        // 先把内容收完再回：没收完就回的话 axum 会直接断开连接
        let to = |code: u16, url: String| {
            any(move |_: Bytes| async move { (StatusCode::from_u16(code).unwrap(), [(LOCATION, url)]) })
        };
        let app = axum::Router::new()
            .route("/301", to(301, "/seen".into()))
            .route("/302", to(302, "/seen".into()))
            .route("/307", to(307, "/seen".into()))
            .route("/port", to(307, format!("http://127.0.0.1:{other_port}/seen")))
            .route("/seen", any(seen))
            .layer(DefaultBodyLimit::disable());
        let elsewhere = axum::Router::new().route("/seen", put(seen)).layer(DefaultBodyLimit::disable());
        tokio::spawn(async move { axum::serve(here, app).await });
        tokio::spawn(async move { axum::serve(other, elsewhere).await });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for len in [100_000, 3_000_000] {
            let ask = |method: reqwest::Method, path: &str| {
                let request = client
                    .request(method, format!("http://127.0.0.1:{port}/{path}"))
                    .basic_auth("me", Some("secret"))
                    .header("cookie", "a=b")
                    .header("x-api-key", "k");
                send(request, vec![1u8; len])
            };
            for path in ["301", "302", "307"] {
                let got = ask(reqwest::Method::PUT, path).await.unwrap();
                assert_eq!(got.status(), 200, "{path} {len}");
                assert_eq!(got.text().await.unwrap(), format!("PUT {len} true true true"), "{path}");
            }
            // POST 遇到 301 / 302 改成 GET，内容不再带
            let got = ask(reqwest::Method::POST, "302").await.unwrap();
            assert_eq!(got.text().await.unwrap(), "GET 0 true true true");
            let got = ask(reqwest::Method::PUT, "port").await.unwrap();
            assert_eq!(got.text().await.unwrap(), format!("PUT {len} false false true"));
        }
    }

    /// 从 https 掉到 http 的不跟，反过来、同样加密的照跟
    #[test]
    fn redirects_never_drop_encryption() {
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(loses_tls(&url("https://nas.lan/up"), &url("http://nas.lan/up/")));
        assert!(!loses_tls(&url("https://nas.lan/up"), &url("https://nas.lan/up/")));
        assert!(!loses_tls(&url("http://nas.lan/up"), &url("https://nas.lan/up/")));
        assert!(!loses_tls(&url("http://nas.lan/up"), &url("http://nas.lan/up/")));
    }
}
