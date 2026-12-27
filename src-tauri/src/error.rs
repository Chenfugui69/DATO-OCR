//! 全局错误类型。
//!
//! 所有 command 返回 `AppResult<T>`。前端拿到的是结构化的 `{ code, message }`，
//! 由 `src/lib/ipc.ts` 统一转成 toast。

use serde::{Serialize, Serializer};

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    Msg(String),
    #[error("文件读写失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("数据库错误：{0}")]
    Db(#[from] rusqlite::Error),
    #[error("窗口系统错误：{0}")]
    Tauri(#[from] tauri::Error),
    #[error("图像处理失败：{0}")]
    Image(#[from] image::ImageError),
    #[error("数据格式错误：{0}")]
    Json(#[from] serde_json::Error),
    #[error("抓屏失败：{0}")]
    Capture(String),
    #[error("网络请求失败：{0}")]
    Network(String),
    #[error("找不到：{0}")]
    NotFound(String),
    /// AI / 翻译服务回了错误的状态码。能回状态码说明网络是通的，所以不归 `Network`：
    /// 那一类显示时带「网络请求失败」，密钥填错的人会被引去查网络。
    /// `message` 是一句人话，`detail` 是服务给的原文（可以是空的）。
    /// `status` 是 0 表示没有状态码：本机的 Antigravity 命令行不走 HTTP，出错时也归这一类
    #[error("{message}{}{}", api_status(.status), api_detail(.detail))]
    Api {
        status: u16,
        message: String,
        detail: String,
    },
    /// 还没发请求就做不下去、要用户去设置里处理的：没有可用的 AI 模型、读不到密钥、本机的命令行工具没装或没登录
    #[error("{0}")]
    Setup(String),
    /// 开着完全离线模式：没有发请求，或者正在传的被断开了。单独一类，用户自己停下来的不能记成一次失败
    #[error("{0}")]
    Offline(&'static str),
}

const NO_SPACE: &str = "磁盘空间不够";

fn api_status(status: &u16) -> String {
    match status {
        0 => String::new(),
        s => format!("（{s}）"),
    }
}

/// 服务没给原文时，显示的那句话后面不留一个冒号
fn api_detail(detail: &str) -> String {
    match detail.trim() {
        "" => String::new(),
        d => format!("：{d}"),
    }
}

impl AppError {
    pub fn msg(text: impl Into<String>) -> Self {
        Self::Msg(text.into())
    }

    pub fn setup(text: impl Into<String>) -> Self {
        Self::Setup(text.into())
    }

    /// 盘写满了，或者剩下的写不下
    pub fn no_space() -> Self {
        Self::msg(NO_SPACE)
    }

    /// 只有 macOS 的导出要问：它失败了会换个办法再写一遍
    #[cfg(target_os = "macos")]
    pub fn is_no_space(&self) -> bool {
        matches!(self, Self::Msg(text) if text == NO_SPACE)
    }

    /// 写日志用：不带服务给的原文。有的服务会把密钥的一截、用户发过去的内容原样写在报错里，
    /// 那些只给用户在界面上看，不能进日志
    pub fn for_log(&self) -> String {
        match self {
            Self::Api { status, message, .. } => format!("{message}{}", api_status(status)),
            _ => self.to_string(),
        }
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Msg(_) => "error",
            Self::Io(_) => "io",
            Self::Db(_) => "db",
            Self::Tauri(_) => "tauri",
            Self::Image(_) => "image",
            Self::Json(_) => "json",
            Self::Capture(_) => "capture",
            Self::Network(_) => "network",
            Self::NotFound(_) => "not_found",
            Self::Setup(_) => "setup",
            Self::Offline(_) => "offline",
            Self::Api { status, .. } => match status {
                401 | 403 => "auth",
                404 => "not_found",
                429 => "rate",
                _ => "service",
            },
        }
    }
}

#[cfg(windows)]
impl From<xcap::XCapError> for AppError {
    fn from(err: xcap::XCapError) -> Self {
        Self::Capture(err.to_string())
    }
}

impl From<reqwest::Error> for AppError {
    fn from(err: reqwest::Error) -> Self {
        // 先看是不是还没连上：连的时候等到头，两个判断都是真的，先问超时的话会把「连不上」说成「服务慢」
        if err.is_connect() {
            Self::Network("无法连接服务器".into())
        } else if err.is_timeout() {
            Self::Network("请求超时".into())
        } else {
            // 不带地址：有的接口把密钥、要翻译的原文放在查询参数里，错误信息会进日志和界面
            Self::Network(err.without_url().to_string())
        }
    }
}

#[cfg(windows)]
impl From<windows::core::Error> for AppError {
    fn from(err: windows::core::Error) -> Self {
        Self::Msg(format!("系统调用失败：{}", err.message()))
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("code", self.code())?;
        // 英文界面下换成英文（见 i18n.rs）
        s.serialize_field("message", &crate::i18n::text(self))?;
        s.end()
    }
}

pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    fn api(status: u16, detail: &str) -> AppError {
        AppError::Api {
            status,
            message: "密钥无效或没有权限".into(),
            detail: detail.into(),
        }
    }

    /// 服务能回状态码就说明网络是通的：显示的话里不能出现「网络请求失败」
    #[test]
    fn api_errors_do_not_blame_the_network() {
        assert_eq!(api(401, "Invalid token").to_string(), "密钥无效或没有权限（401）：Invalid token");
        // 服务没给原文：后面不留冒号
        assert_eq!(api(403, " \n").to_string(), "密钥无效或没有权限（403）");
        assert_eq!(api(401, "").code(), "auth");
        assert_eq!(api(404, "").code(), "not_found");
        assert_eq!(api(429, "").code(), "rate");
        assert_eq!(api(500, "").code(), "service");
        assert_eq!(AppError::Network("请求超时".into()).code(), "network");
        // 本机的命令行工具没有状态码：不写一个「（0）」出来
        assert_eq!(api(0, "quota").to_string(), "密钥无效或没有权限：quota");
        assert_eq!(api(0, "").for_log(), "密钥无效或没有权限");
        assert_eq!(api(0, "").code(), "service");
        assert_eq!(AppError::setup("还没有登录").to_string(), "还没有登录");
        assert_eq!(AppError::setup("还没有登录").code(), "setup");
    }

    /// 有的服务在报错里带着密钥的一截，不能进日志
    #[test]
    fn logs_leave_out_what_the_service_said() {
        assert_eq!(
            api(401, "Incorrect API key provided: sk-abc123").for_log(),
            "密钥无效或没有权限（401）"
        );
        assert_eq!(AppError::msg("识字超时").for_log(), "识字超时");
    }

    /// 连的时候等到头算「连不上」，连上了只是不回才算「超时」：这两种要用户去查的东西不一样
    #[tokio::test]
    async fn a_timeout_while_connecting_is_not_a_slow_server() {
        use std::time::Duration;
        // 只占着端口、什么都不回：https 停在握手上（还算在连），http 停在等回应上
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(300))
            .timeout(Duration::from_millis(600))
            .build()
            .unwrap();
        let get = |scheme: &str| client.get(format!("{scheme}://127.0.0.1:{port}/")).send();
        let why = |err: reqwest::Error| match AppError::from(err) {
            AppError::Network(text) => text,
            other => other.to_string(),
        };
        assert_eq!(why(get("https").await.unwrap_err()), "无法连接服务器");
        assert_eq!(why(get("http").await.unwrap_err()), "请求超时");
        assert_eq!(AppError::Offline("离线").code(), "offline");
    }
}
