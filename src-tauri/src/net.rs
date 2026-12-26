//! 联网用的 HTTP 客户端：按设置里的网络选项（系统代理 / 直连 / 自定义代理）构建，设置变了才重建。

use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

use parking_lot::Mutex;
use tauri::AppHandle;

use crate::error::{AppError, AppResult};
use crate::state::state;

// 每次进入离线模式都使旧请求失效。即使用户马上重新联网，也不重发原来的内容。
static DISCONNECT: LazyLock<tokio::sync::watch::Sender<()>> =
    LazyLock::new(|| tokio::sync::watch::channel(()).0);

pub fn disconnect() {
    DISCONNECT.send_replace(());
}

fn offline_error() -> AppError {
    AppError::msg("已开启完全离线模式，请先在通用设置中关闭后再试")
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
    static CACHE: Mutex<Vec<(Purpose, String, reqwest::Client)>> = Mutex::new(Vec::new());
    let net = state(app).settings.read().network.clone();
    let key = format!("{}|{}", net.proxy_mode, net.proxy_url);
    let mut cache = CACHE.lock();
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
        // 只跟同一主机内的跳转，跨主机的停下（把 3xx 原样交回去，当作出错）
        builder = builder.redirect(reqwest::redirect::Policy::custom(|attempt| {
            let same_host = attempt
                .previous()
                .last()
                .is_some_and(|prev| prev.host_str() == attempt.url().host_str());
            if same_host && attempt.previous().len() < 5 {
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
        assert!(matches!(result, Ok(Err(_))));
    }
}
