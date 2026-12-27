//! AI 对话。
//!
//! - 服务商、模型都由用户配置（设置 → AI）：填接口地址和密钥，点"检测模型"拉出
//!   服务商的模型列表，再挑要用的加进来。密钥用 DPAPI 加密存在数据库里，不进 settings.json
//! - 两种接口格式：OpenAI 兼容（市面上绝大多数服务和本地 Ollama）、Anthropic Messages；
//!   另外还能用本机装好的 Antigravity CLI（`antigravity`），那个不走 HTTP，也不用填地址和密钥
//! - 回答是流式的，通过 Tauri Channel 一段段推给前端；前端随时可以停（`cancel`）
//! - 上下文可以带图片（截图）：从内存图库或文件读出，缩好、长图切段、编码后发出去（见 `images`）
//!
//! 入口：划词翻译面板里展开、识字窗口、截图工具条、独立的 AI 窗口。各入口只是给对话组件
//! 不同的初始上下文（`AiContext`），对话本身是同一套。

pub mod anthropic;
pub mod antigravity;
pub mod images;
pub mod openai;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use image::RgbaImage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::net::{self, Purpose};
use crate::settings::AiProvider;
use crate::state::state;
use crate::storage::secrets;
use crate::{events, wm};
use images::Encoded;

pub const WINDOW: &str = "ai";
/// 表格、公式识别发给模型的图片长边上限（对话里的图见 `images`）
const MAX_IMAGE_SIDE: u32 = 2000;
/// SSE 单行上限：正常的一行（一个 JSON 事件）只有几 KB，超过这么长还没换行就是服务不对劲
const MAX_SSE_LINE: usize = 1 << 20;
/// 不显示在界面上的一问一答（`complete`）整段最多等多久：HTTP 客户端只有读超时，
/// 流式回答一直一点点来的话永远不会超时
const COMPLETE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// 流式回答合并多久再推给前端一次：模型一次只吐几个字，逐块推会把 IPC 和前端渲染打满
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_millis(50);
/// 编好的图片缓存几张、一共多大：多轮对话每轮都要把历史里的图重新发一遍，不用每轮重新读、缩放、编码。
/// 一张长图切开后可能有二三十兆，只按张数算会占太多内存
const IMAGE_CACHE: usize = 6;
const IMAGE_CACHE_BYTES: usize = 64 << 20;
/// 离线模式不看地址，本机跑的模型也一起停。不说清楚的话，用 Ollama 的人会以为是它坏了
pub(crate) const OFFLINE: &str = "已开启离线模式，AI 已停用（本机的模型也一样）";

fn secret_key(provider_id: &str) -> String {
    format!("ai_key:{provider_id}")
}

pub fn key_of(app: &AppHandle, provider_id: &str) -> Option<String> {
    secrets::get(&state(app).db, &secret_key(provider_id))
        .ok()
        .flatten()
        .filter(|k| !k.trim().is_empty())
}

/// 发请求用的密钥。存过密钥却解不开（钥匙串授权被拒绝、换了电脑或用户）时直接报错：
/// 不带密钥发出去只会得到一个"密钥无效（401）"，让人以为是密钥本身坏了。
fn request_key(app: &AppHandle, provider_id: &str) -> AppResult<Option<String>> {
    if let Some(key) = key_of(app, provider_id) {
        return Ok(Some(key));
    }
    let stored = state(app)
        .db
        .with(|c| secrets::exists(c, &secret_key(provider_id)))
        .unwrap_or(false);
    if stored {
        return Err(AppError::setup(
            "读不到 AI 密钥：钥匙串授权被拒绝，或换了电脑 / 用户。请重试并在系统弹窗里点\"允许\"，或在设置里重新填写密钥",
        ));
    }
    Ok(None)
}

pub fn set_key(app: &AppHandle, provider_id: &str, key: Option<&str>) -> AppResult<()> {
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    secrets::set(&state(app).db, &secret_key(provider_id), key)
}

/// 哪些服务商存过密钥。设置里的服务列表只要知道「填没填」，用这个：不解密，不碰钥匙串，
/// 打开设置页不会弹授权框。
pub fn stored_key_ids(app: &AppHandle) -> AppResult<Vec<String>> {
    let st = state(app);
    let ids = st.settings.read().ai.providers.iter().map(|p| p.id.clone()).collect();
    st.db.with(|c| with_stored_key(c, ids))
}

fn with_stored_key(conn: &rusqlite::Connection, ids: Vec<String>) -> AppResult<Vec<String>> {
    let mut stored = Vec::new();
    for id in ids {
        if secrets::exists(conn, &secret_key(&id))? {
            stored.push(id);
        }
    }
    Ok(stored)
}

/// 每个服务商的密钥（打码后的），没设置的不在表里。要解密，打开某个服务的弹窗时才查。
pub fn masked_keys(app: &AppHandle) -> HashMap<String, String> {
    let providers = state(app).settings.read().ai.providers.clone();
    providers
        .iter()
        .filter_map(|p| key_of(app, &p.id).map(|k| (p.id.clone(), secrets::masked(&k))))
        .collect()
}

// ───────────────────────── 请求 / 事件 ─────────────────────────

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ChatImage {
    /// 内存图库里的图（截图、用户加的）
    Store {
        id: String,
        /// 宽高给页面占位置用：图加载出来时列表不跳。旧历史里没有，读成空
        #[serde(default, skip_serializing_if = "Option::is_none")]
        w: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<u32>,
    },
    /// 磁盘上的图（识字记录、截图库）
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        w: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        h: Option<u32>,
    },
}

impl ChatImage {
    /// 磁盘上的图，不知道多大
    pub fn file(path: impl Into<String>) -> Self {
        Self::File {
            path: path.into(),
            w: None,
            h: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    /// user | assistant
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub images: Vec<ChatImage>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequest {
    /// 前端生成的请求 id，停止时用
    pub id: String,
    /// `服务商id/模型名`；空 = 默认模型
    pub model: Option<String>,
    pub messages: Vec<ChatMessage>,
    /// 思考深度（对话框里的滑杆）；空 = 用设置里的
    #[serde(default)]
    pub thinking: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum ChatEvent {
    /// 开始回答了（告诉前端实际用的是哪个模型）
    Start {
        model: String,
    },
    Delta {
        text: String,
    },
    /// 模型的思考过程（服务给了才有：Claude 的思考摘要、DeepSeek / 通义等的 reasoning_content）
    Reasoning {
        text: String,
    },
    /// 一句提示，不影响回答（比如"这个模型不支持调思考深度，已按默认回答"）
    Notice {
        message: String,
    },
    Done,
    Error {
        /// auth | not_found | rate | service | network | offline | setup | other，前端按它决定下面给什么按钮
        code: &'static str,
        /// 一句人话（按界面语言）
        message: String,
        /// 服务给的原文，点「详情」才看，不翻译
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

impl ChatEvent {
    fn failed(err: &AppError) -> Self {
        let (code, message, detail) = match err {
            AppError::Api {
                status,
                message,
                detail,
            } => (
                err.code(),
                crate::i18n::text(message),
                api_detail(*status, detail),
            ),
            // 「请求超时」「无法连接服务器」自己就是一句人话；别的是底层库给的英文，放进详情
            AppError::Network(text) => match text.as_str() {
                "请求超时" | "无法连接服务器" => (err.code(), crate::i18n::text(text), None),
                _ => (
                    err.code(),
                    crate::i18n::text("网络请求失败"),
                    Some(text.clone()),
                ),
            },
            AppError::Setup(_) | AppError::Offline(_) => (err.code(), crate::i18n::text(err), None),
            _ => ("other", crate::i18n::text(err), None),
        };
        Self::Error {
            code,
            message,
            detail,
        }
    }
}

/// `401 Unauthorized: Invalid token`。状态码不是标准的（529 之类）就只写数字，
/// 没有状态码的（本机的 Antigravity）只写原文
fn api_detail(status: u16, detail: &str) -> Option<String> {
    let detail = detail.trim();
    if status == 0 {
        return (!detail.is_empty()).then(|| detail.to_string());
    }
    let reason = reqwest::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason());
    let mut out = status.to_string();
    if let Some(reason) = reason {
        out.push(' ');
        out.push_str(reason);
    }
    if !detail.is_empty() {
        out.push_str(": ");
        out.push_str(detail);
    }
    Some(out)
}

/// 发给接口适配层的参数。
pub struct Params {
    pub model: String,
    pub system: String,
    pub temperature: f64,
    pub max_tokens: u32,
    /// 思考深度 low | medium | high | max；None = 不指定，用模型自己的默认
    pub effort: Option<&'static str>,
}

/// 流里解析出来的一段。
pub enum Piece<'a> {
    Text(&'a str),
    Reasoning(&'a str),
    Notice(&'a str),
}

/// 去掉 OpenRouter 这类聚合服务加的 `厂商/` 前缀，转小写，方便按名字认模型。
fn bare_model(model: &str) -> String {
    model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase()
}

/// 不接受自定义采样温度的模型：OpenAI 推理模型、新一代 Claude。发了温度会直接 400。
pub(crate) fn fixed_sampling(model: &str) -> bool {
    let m = bare_model(model);
    [
        "opus-4-7", "opus-4-8", "opus-5", "sonnet-5", "haiku-5", "fable", "mythos",
    ]
    .iter()
    .any(|k| m.contains(k))
        || ["o1", "o3", "o4", "gpt-5"].iter().any(|k| m.starts_with(k))
}

/// 老一代 Claude（4.5 及更早）：思考要用 `budget_tokens`，不认自适应思考和 effort。
pub(crate) fn legacy_claude(model: &str) -> bool {
    let m = bare_model(model);
    m.contains("claude-3")
        || ["-4-5", "-4-1", "-4-0", "opus-4-2025", "sonnet-4-2025"]
            .iter()
            .any(|k| m.contains(k))
}

/// 依次试几份请求体：服务不认某个参数（400 / 422）就退到下一份，越往后越保守。
/// 返回成功的响应和用上的是第几份。请求体里常常带着整张截图，所以走 `net::send`：点了停止、切到离线要能马上断开
pub(crate) async fn send_first_ok(
    bodies: &[serde_json::Value],
    request: impl Fn() -> reqwest::RequestBuilder,
) -> AppResult<(reqwest::Response, usize)> {
    let mut i = 0;
    loop {
        let request = request().header(reqwest::header::CONTENT_TYPE, "application/json");
        let resp = net::send(request, serde_json::to_vec(&bodies[i])?).await?;
        if resp.status().is_success() {
            return Ok((resp, i));
        }
        let code = resp.status().as_u16();
        let err = api_error(resp).await;
        if !matches!(code, 400 | 422) || i + 1 >= bodies.len() {
            return Err(err);
        }
        tracing::info!("AI 请求参数被拒，换一组更保守的参数重试：{}", err.for_log());
        i += 1;
    }
}

/// 请求体去重（相邻两份一样就只留一份），免得白重试。
pub(crate) fn dedup_bodies(mut bodies: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    bodies.dedup();
    bodies
}

pub(crate) const NOTICE_NO_THINKING: &str = "这个模型不支持调节思考深度，已按默认方式回答";

/// 编码好的一条消息：图片已经缩好、切好、转成 base64。
pub struct Prepared {
    pub role: String,
    pub text: String,
    pub images: Vec<Encoded>,
}

/// 把服务的错误回复整理成一句人话 + 服务给的原文。
pub(crate) async fn api_error(resp: reqwest::Response) -> AppError {
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    error_from(status, &text)
}

fn error_from(status: u16, text: &str) -> AppError {
    let detail = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or_else(|| v["error"].as_str())
                .or_else(|| v["message"].as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| text.chars().take(200).collect());
    service_error(status, &detail)
}

/// 回答到一半，服务在流里报的错。这时 HTTP 已经回了 200，没有状态码可看，从错误里的 code / type 认是哪一类
/// （OpenRouter 的 code 就是状态码，OpenAI、Claude 给的是名字），认不出的按服务自己出错算。
/// 服务的原话一样放进 detail：当成我们自己的一句话返回的话，会原样写进日志
pub(crate) fn stream_error(error: &serde_json::Value) -> AppError {
    let code = &error["code"];
    let number = code
        .as_u64()
        .or_else(|| code.as_str()?.parse().ok())
        .and_then(|c| u16::try_from(c).ok())
        .filter(|c| (400..600).contains(c));
    let named = || {
        [code.as_str(), error["type"].as_str()]
            .into_iter()
            .flatten()
            .find_map(|name| match name {
                "invalid_api_key" | "authentication_error" => Some(401),
                "permission_error" => Some(403),
                "model_not_found" | "not_found_error" => Some(404),
                "rate_limit_exceeded" | "insufficient_quota" | "rate_limit_error" => Some(429),
                "context_length_exceeded" | "invalid_request_error" => Some(400),
                "overloaded_error" => Some(529),
                _ => None,
            })
    };
    let status = number.or_else(named).unwrap_or(500);
    service_error(status, error["message"].as_str().unwrap_or_default())
}

/// 服务的原话最多留多少字：有的服务（vLLM 等）会把整个请求抄进报错里，带图时一条就有好几 MB，
/// 要推给界面、还会跟着对话存进历史
const MAX_DETAIL: usize = 600;

fn service_error(status: u16, detail: &str) -> AppError {
    let message = match status {
        401 | 403 => "密钥无效或没有权限",
        404 => "接口地址或模型名不对",
        429 => "请求太频繁或额度用完了",
        _ => "服务返回错误",
    };
    AppError::Api {
        status,
        message: message.into(),
        detail: detail.chars().take(MAX_DETAIL).collect(),
    }
}

/// Server-Sent Events 的 `data:` 行。按字节攒，凑够一整行再解码（多字节字符可能被拆在两块里）。
#[derive(Default)]
pub(crate) struct Sse {
    buf: Vec<u8>,
    /// `buf` 里这之前已经找过、没有换行：下一块来了从这里接着找，不用每次从头扫
    scanned: usize,
}

impl Sse {
    pub fn feed(&mut self, chunk: &[u8]) -> AppResult<Vec<String>> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut start = 0;
        let mut from = self.scanned;
        while let Some(rel) = self.buf[from..].iter().position(|&b| b == b'\n') {
            let end = from + rel;
            let line = String::from_utf8_lossy(&self.buf[start..end]);
            if let Some(data) = line.trim_end().strip_prefix("data:") {
                out.push(data.trim_start().to_string());
            }
            start = end + 1;
            from = start;
        }
        // 用掉的行一次挪走（逐行 drain 每次都要把后面的整段往前搬）
        self.buf.drain(..start);
        self.scanned = self.buf.len();
        if self.buf.len() > MAX_SSE_LINE {
            return Err(AppError::msg("服务返回的数据格式不对（一行太长）"));
        }
        Ok(out)
    }
}

// ───────────────────────── 模型 ─────────────────────────

fn provider(app: &AppHandle, id: &str) -> AppResult<AiProvider> {
    state(app)
        .settings
        .read()
        .ai
        .providers
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| AppError::msg("找不到这个服务商"))
}

/// 向服务商要模型列表（"检测模型"按钮）。
pub async fn list_models(app: &AppHandle, provider_id: &str) -> AppResult<Vec<String>> {
    if state(app).settings.read().general.offline_mode {
        return Err(AppError::Offline(OFFLINE));
    }
    net::while_online(app, list_models_online(app, provider_id)).await
}

async fn list_models_online(app: &AppHandle, provider_id: &str) -> AppResult<Vec<String>> {
    let p = provider(app, provider_id)?;
    if p.kind == "antigravity" {
        return antigravity::list_models(app).await;
    }
    if p.base_url.is_empty() {
        return Err(AppError::msg("先填写接口地址"));
    }
    let key = request_key(app, &p.id)?;
    let client = net::client(app, Purpose::Ai);
    match p.kind.as_str() {
        "anthropic" => anthropic::list_models(&client, &p.base_url, key.as_deref()).await,
        _ => openai::list_models(&client, &p.base_url, key.as_deref()).await,
    }
}

/// 按 `服务商id/模型名` 找模型；找不到就用默认模型，再找不到用第一个可用的。
fn resolve(app: &AppHandle, wanted: Option<&str>) -> AppResult<(AiProvider, String)> {
    let ai = state(app).settings.read().ai.clone();
    let pick = |spec: &str| {
        let (pid, model) = spec.split_once('/')?;
        ai.providers
            .iter()
            .find(|p| p.enabled && p.id == pid && p.models.iter().any(|m| m == model))
            .map(|p| (p.clone(), model.to_string()))
    };
    wanted
        .filter(|s| !s.is_empty())
        .and_then(pick)
        .or_else(|| pick(&ai.default_model))
        .or_else(|| {
            ai.providers
                .iter()
                .find(|p| p.enabled && !p.models.is_empty())
                .and_then(|p| p.models.first().map(|m| (p.clone(), m.clone())))
        })
        .ok_or_else(|| {
            AppError::setup("还没有可用的 AI 模型：请先在 设置 → AI 里添加服务商和模型")
        })
}

// ───────────────────────── 对话 ─────────────────────────

static RUNNING: Mutex<Option<HashMap<String, tauri::async_runtime::JoinHandle<()>>>> =
    Mutex::new(None);

/// 还没开始就被停掉的请求：图要先编码（大图要一两秒），这时点停止，请求还没登记进 `RUNNING`，
/// 先把 id 记在这里，等它准备好了一看，直接收工。
/// **两把锁都要时先 RUNNING 后 CANCELLED**
static CANCELLED: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// 最多记几个：停下时回答刚好已经结束的话，这一条不会有人来取
const CANCELLED_KEEP: usize = 32;

fn note_cancelled(list: &mut VecDeque<String>, id: &str) {
    list.push_back(id.to_string());
    while list.len() > CANCELLED_KEEP {
        list.pop_front();
    }
}

/// 这个请求是不是已经被停掉了（问一次就从表里取走）
fn take_cancelled(list: &mut VecDeque<String>, id: &str) -> bool {
    let before = list.len();
    list.retain(|c| c != id);
    list.len() != before
}

/// 有没有正在回答的对话（界面出问题要自动重启时，先等它答完，见 `webview_env`）
pub fn is_answering() -> bool {
    RUNNING.lock().as_ref().is_some_and(|m| !m.is_empty())
}

fn image_gone() -> AppError {
    AppError::msg("图片已失效，请重新添加")
}

/// 内存里的图可能已经被挤出去了：答过一轮就存进了历史目录，那里有就用它
fn settle<'a>(app: &AppHandle, image: &'a ChatImage) -> std::borrow::Cow<'a, ChatImage> {
    if let ChatImage::Store { id, .. } = image {
        let st = state(app);
        if st.images.get(id).is_none() {
            if let Some(rel) = crate::commands::ai::stored_copy(&st, id) {
                return std::borrow::Cow::Owned(ChatImage::file(rel));
            }
        }
    }
    std::borrow::Cow::Borrowed(image)
}

fn load_image(app: &AppHandle, image: &ChatImage) -> AppResult<Arc<RgbaImage>> {
    match image {
        ChatImage::Store { id, .. } => state(app).images.get(id).ok_or_else(image_gone),
        ChatImage::File { path, .. } => {
            let path = std::path::Path::new(path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                state(app).paths.abs(&path.to_string_lossy())
            };
            if !path.exists() {
                return Err(image_gone());
            }
            Ok(Arc::new(image::open(path)?.to_rgba8()))
        }
    }
}

/// 识别表格、公式用的那一张：只缩不切（切开的话模型给的是几段表格，拼不回去）
fn encode_image(img: &RgbaImage) -> AppResult<Encoded> {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= MAX_IMAGE_SIDE {
        return images::encode(img);
    }
    let s = f64::from(MAX_IMAGE_SIDE) / f64::from(long);
    images::encode(&image::imageops::resize(
        img,
        ((f64::from(w) * s).round() as u32).max(1),
        ((f64::from(h) * s).round() as u32).max(1),
        image::imageops::FilterType::Triangle,
    ))
}

/// 一张图编好之后的样子（长图是好几段）和它是不是横着切的
type Pieces = (Vec<Encoded>, bool);

/// 读图 + 编码，结果放进一个很小的 LRU（最近用的放最后）。
/// 内存图库里的图按 id 认，但 id 可能被重复用（贴图、长截图预览都用固定的 id 换内容），
/// 所以还要是同一份图（缓存里记一个弱引用，比对是不是同一个 Arc；弱引用拿着，地址不会被别的图复用）。
/// 磁盘上的图按绝对路径 + 修改时间 + 大小认，文件换了就重新编
fn encoded_image(app: &AppHandle, image: &ChatImage) -> AppResult<Pieces> {
    type Entry = (String, Option<std::sync::Weak<RgbaImage>>, Pieces);
    static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let image = &*settle(app, image);
    let (key, loaded) = match image {
        ChatImage::Store { id, .. } => {
            let img = load_image(app, image)?;
            (Some(format!("s:{id}")), Some(img))
        }
        ChatImage::File { path, .. } => {
            let p = std::path::Path::new(path);
            let abs = if p.is_absolute() {
                p.to_path_buf()
            } else {
                state(app).paths.abs(path)
            };
            let key = std::fs::metadata(&abs).ok().and_then(|meta| {
                let modified = meta
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                Some(format!("f:{}:{modified}:{}", abs.display(), meta.len()))
            });
            (key, None)
        }
    };
    let same = |weak: &Option<std::sync::Weak<RgbaImage>>| match (&loaded, weak) {
        (Some(img), Some(w)) => w.upgrade().is_some_and(|old| Arc::ptr_eq(&old, img)),
        (None, None) => true,
        _ => false,
    };
    if let Some(key) = &key {
        let mut cache = CACHE.lock();
        if let Some(i) = cache.iter().position(|(k, w, _)| k == key && same(w)) {
            let hit = cache.remove(i);
            let value = hit.2.clone();
            cache.push(hit);
            return Ok(value);
        }
    }
    let img = match &loaded {
        Some(img) => img.clone(),
        None => load_image(app, image)?,
    };
    let sideways = img.width() > img.height();
    let pieces: Pieces = (images::encode_for_model(img)?, sideways);
    if let Some(key) = key {
        let size = |p: &Pieces| p.0.iter().map(|e| e.b64.len()).sum::<usize>();
        let mut cache = CACHE.lock();
        cache.retain(|(k, _, _)| *k != key);
        cache.push((key, loaded.as_ref().map(Arc::downgrade), pieces.clone()));
        while cache.len() > IMAGE_CACHE
            || (cache.len() > 1 && cache.iter().map(|(_, _, p)| size(p)).sum::<usize>() > IMAGE_CACHE_BYTES)
        {
            cache.remove(0);
        }
    }
    Ok(pieces)
}

fn prepare(app: &AppHandle, messages: &[ChatMessage]) -> AppResult<Vec<Prepared>> {
    messages
        .iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
        .map(|m| {
            let mut sent = Vec::new();
            let mut parts = Vec::new();
            for image in &m.images {
                let (pieces, sideways) = encoded_image(app, image)?;
                parts.push((pieces.len(), sideways));
                sent.extend(pieces);
            }
            Ok(Prepared {
                role: m.role.clone(),
                // 长图切成了几段要说一声，不然模型当成几张不相干的图
                text: format!("{}{}", images::note(&parts), m.content),
                images: sent,
            })
        })
        .collect()
}

/// 发请求之前要备好的东西
struct Ready {
    provider: AiProvider,
    key: Option<String>,
    messages: Vec<Prepared>,
    params: Params,
}

/// 挑模型、取密钥、把图编好。取密钥可能弹钥匙串授权框、编图也慢，整个放在后台线程里
async fn ready(app: &AppHandle, req: &ChatRequest) -> AppResult<Ready> {
    let ai = state(app).settings.read().ai.clone();
    let (provider, model) = resolve(app, req.model.as_deref())?;
    let messages = req.messages.clone();
    let (prep_app, id) = (app.clone(), provider.id.clone());
    let (key, messages) = tauri::async_runtime::spawn_blocking(move || {
        AppResult::Ok((request_key(&prep_app, &id)?, prepare(&prep_app, &messages)?))
    })
    .await
    .map_err(|e| AppError::msg(e.to_string()))??;
    let thinking = req
        .thinking
        .as_deref()
        .filter(|t| !t.is_empty())
        .unwrap_or(&ai.thinking);
    let params = Params {
        model,
        effort: crate::settings::THINKING_LEVELS
            .iter()
            .copied()
            .find(|l| *l == thinking && *l != "auto"),
        system: ai.system_prompt,
        temperature: ai.temperature,
        max_tokens: ai.max_tokens,
    };
    Ok(Ready {
        provider,
        key,
        messages,
        params,
    })
}

/// 开始一次对话请求。回答通过 `channel` 推回去，函数本身立即返回。
/// 还没开始就失败的（没有模型、读不到密钥、图没了）也走事件，不让命令报错：前端要靠 code 决定下面给什么按钮
pub async fn chat(app: AppHandle, req: ChatRequest, channel: Channel<ChatEvent>) -> AppResult<()> {
    if state(&app).settings.read().general.offline_mode {
        let _ = channel.send(ChatEvent::failed(&AppError::Offline(OFFLINE)));
        return Ok(());
    }
    let Ready {
        provider,
        key,
        messages: prepared,
        params,
    } = match ready(&app, &req).await {
        Ok(ready) => ready,
        Err(err) => {
            tracing::warn!("AI 对话没能开始：{}", err.for_log());
            take_cancelled(&mut CANCELLED.lock(), &req.id);
            let _ = channel.send(ChatEvent::failed(&err));
            return Ok(());
        }
    };
    let client = net::client(&app, Purpose::Ai);
    let id = req.id.clone();
    let _ = channel.send(ChatEvent::Start {
        model: format!("{} · {}", provider.name, params.model),
    });
    // 片段先交给转发任务，由它每 FLUSH_EVERY 合并一次再推给前端。转发任务单独跑：
    // 停止（abort 下面的任务）时发送端跟着销毁，转发任务把攒着的冲出去再结束，已经收到的字不丢
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<ChatEvent>();
    tauri::async_runtime::spawn(forward(rx, channel));
    // 先拿住 RUNNING 再起任务：请求马上就失败（比如地址填错）的话，任务会在登记之前就跑完、
    // 先删后加，留下一条再也清不掉的记录。拿着锁起任务，任务结尾的删除会等到登记完再做
    let mut running = RUNNING.lock();
    // 编图的时候用户已经点了停止：不发请求了
    if take_cancelled(&mut CANCELLED.lock(), &id) {
        let _ = tx.send(ChatEvent::Done);
        return Ok(());
    }
    let task_app = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let delta = |piece: Piece| {
            let _ = tx.send(match piece {
                Piece::Text(text) => ChatEvent::Delta {
                    text: text.to_string(),
                },
                Piece::Reasoning(text) => ChatEvent::Reasoning {
                    text: text.to_string(),
                },
                Piece::Notice(message) => ChatEvent::Notice {
                    message: crate::i18n::text(message),
                },
            });
        };
        let run = async {
            match provider.kind.as_str() {
                "antigravity" => antigravity::stream(&task_app, &params, &prepared, delta).await,
                "anthropic" => {
                    anthropic::stream(
                        &client,
                        &provider.base_url,
                        key.as_deref(),
                        &params,
                        &prepared,
                        delta,
                    )
                    .await
                }
                _ => {
                    openai::stream(
                        &client,
                        &provider.base_url,
                        key.as_deref(),
                        &params,
                        &prepared,
                        delta,
                    )
                    .await
                }
            }
        };
        let result = net::while_online(&task_app, run).await;
        let _ = tx.send(match result {
            Ok(()) => ChatEvent::Done,
            Err(err) => {
                // 日志只记模型和错误，不记对话内容
                tracing::warn!(model = %params.model, "AI 对话失败：{}", err.for_log());
                ChatEvent::failed(&err)
            }
        });
        if let Some(map) = RUNNING.lock().as_mut() {
            map.remove(&id);
        }
    });
    running
        .get_or_insert_with(HashMap::new)
        .insert(req.id, handle);
    Ok(())
}

/// 把回答的片段转给前端：相邻的同类片段（正文 / 思考）合并，最多每 FLUSH_EVERY 推一次；
/// 别的事件（提示、结束、出错）先把攒着的推完再原样推，顺序不变。发送端没了就把剩下的推完结束
async fn forward(mut rx: tokio::sync::mpsc::UnboundedReceiver<ChatEvent>, channel: Channel<ChatEvent>) {
    let mut pending: Vec<ChatEvent> = Vec::new();
    let mut last = tokio::time::Instant::now();
    let flush = |pending: &mut Vec<ChatEvent>| {
        for ev in pending.drain(..) {
            let _ = channel.send(ev);
        }
    };
    loop {
        let next = if pending.is_empty() {
            rx.recv().await
        } else {
            match tokio::time::timeout_at(last + FLUSH_EVERY, rx.recv()).await {
                Ok(next) => next,
                Err(_) => {
                    flush(&mut pending);
                    last = tokio::time::Instant::now();
                    continue;
                }
            }
        };
        let Some(ev) = next else {
            flush(&mut pending);
            return;
        };
        let mut urgent = false;
        match ev {
            ChatEvent::Delta { text } => match pending.last_mut() {
                Some(ChatEvent::Delta { text: acc }) => acc.push_str(&text),
                _ => pending.push(ChatEvent::Delta { text }),
            },
            ChatEvent::Reasoning { text } => match pending.last_mut() {
                Some(ChatEvent::Reasoning { text: acc }) => acc.push_str(&text),
                _ => pending.push(ChatEvent::Reasoning { text }),
            },
            other => {
                pending.push(other);
                urgent = true;
            }
        }
        if urgent || last.elapsed() >= FLUSH_EVERY {
            flush(&mut pending);
            last = tokio::time::Instant::now();
        }
    }
}

/// 不显示在界面上的一问一答（剪贴板的智能推荐用）：用指定的模型（没指定或用不了就用默认模型）、不带图片，
/// 等整段回答回来再返回。
/// 温度压到 0、不开思考，要的是稳定、快。
pub async fn complete(
    app: &AppHandle,
    model: Option<&str>,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> AppResult<String> {
    complete_inner(app, model, system, user, Vec::new(), max_tokens).await
}

/// 同 `complete`，带一张图（表格、公式识别用）。模型得能看图，不能的话服务商会报错。
pub async fn complete_with_image(
    app: &AppHandle,
    system: &str,
    user: &str,
    image: &RgbaImage,
    max_tokens: u32,
) -> AppResult<String> {
    let encoded = encode_image(image)?;
    // 设置里单独选了看图识别用的模型就用它（没选或者已经删掉了，退回默认模型）
    let model = state(app).settings.read().ai.vision_model.clone();
    complete_inner(app, Some(&model), system, user, vec![encoded], max_tokens).await
}

async fn complete_inner(
    app: &AppHandle,
    model: Option<&str>,
    system: &str,
    user: &str,
    images: Vec<Encoded>,
    max_tokens: u32,
) -> AppResult<String> {
    if state(app).settings.read().general.offline_mode {
        return Err(AppError::Offline(OFFLINE));
    }
    let (provider, model) = resolve(app, model)?;
    let key = request_key(app, &provider.id)?;
    let client = net::client(app, Purpose::Ai);
    let params = Params {
        model,
        system: system.to_string(),
        temperature: 0.0,
        max_tokens,
        effort: None,
    };
    let messages = [Prepared {
        role: "user".into(),
        text: user.to_string(),
        images,
    }];
    let mut out = String::new();
    let started = std::time::Instant::now();
    // 第一个字什么时候来的：慢的话分得清是等模型开口（中转、大模型），还是字多写得久
    let mut first: Option<u64> = None;
    let collect = |piece: Piece| {
        if let Piece::Text(t) = piece {
            first.get_or_insert_with(|| started.elapsed().as_millis() as u64);
            out.push_str(t);
        }
    };
    let run = async {
        match provider.kind.as_str() {
            "antigravity" => antigravity::stream(app, &params, &messages, collect).await,
            "anthropic" => {
                anthropic::stream(
                    &client,
                    &provider.base_url,
                    key.as_deref(),
                    &params,
                    &messages,
                    collect,
                )
                .await
            }
            _ => {
                openai::stream(
                    &client,
                    &provider.base_url,
                    key.as_deref(),
                    &params,
                    &messages,
                    collect,
                )
                .await
            }
        }
    };
    // 整段限时：客户端只有读超时，流一直一点点来的话会一直等下去
    tokio::time::timeout(COMPLETE_TIMEOUT, net::while_online(app, run))
        .await
        .map_err(|_| AppError::msg("AI 回答超时"))??;
    tracing::info!(
        model = %params.model,
        first_text_ms = first,
        total_ms = started.elapsed().as_millis() as u64,
        chars = out.chars().count(),
        "AI 单次回答"
    );
    Ok(out)
}

/// 停止一次回答。还没开始的（图还在编码）也算：记下来，准备好之后不再发请求。
pub fn cancel(id: &str) {
    let mut running = RUNNING.lock();
    match running.as_mut().and_then(|m| m.remove(id)) {
        Some(handle) => handle.abort(),
        // 拿着 RUNNING 记：不然正好夹在「`chat` 看过没有」和「它登记进去」之间，两头都漏掉
        None => note_cancelled(&mut CANCELLED.lock(), id),
    }
}

// ───────────────────────── 独立窗口 ─────────────────────────

/// 打开对话时带进去的东西：一段文字（选中的字 / 识字结果）、几张图（截图）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiContext {
    pub text: Option<String>,
    pub images: Vec<ChatImage>,
    /// selection | ocr | capture | free
    pub source: String,
    /// 已有的对话（从划词面板挪到独立窗口时带过去接着聊）。前端的格式，这里原样转交
    pub history: Vec<serde_json::Value>,
    /// 带过来的对话在历史里是哪一段（挪到独立窗口接着聊时接着存进同一段，不另起一段）
    pub chat_id: Option<String>,
    /// 在划词面板里打了一半、还没发出去的草稿（字和加的图）。前端的格式，这里原样转交
    pub draft: Option<serde_json::Value>,
    /// 每次打开加一，前端据此开新对话
    pub seq: u64,
    /// 打开时窗口已经在屏幕上（或收在程序坞 / 任务栏里）：连着截几张图问 AI，后面几张接着放进同一个输入框。
    /// 只写在发给页面的事件里，`CONTEXT` 里存的那份一直是假的（页面重新加载时拿它，那时没有可接的草稿）
    pub append: bool,
}

static CONTEXT: Mutex<Option<AiContext>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn current_context() -> Option<AiContext> {
    CONTEXT.lock().clone()
}

/// 截图带进 AI：图缩好放进内存图库（见 `images::keep`）。费时间，只在后台线程里调
pub fn store_image(app: &AppHandle, image: Arc<RgbaImage>) -> ChatImage {
    images::keep(app, image)
}

/// 独立窗口开多大：用户拖过就用上次的，没拖过用设置里的
fn window_size(app: &AppHandle) -> (f64, f64) {
    let panel = state(app).settings.read().ai.panel.clone();
    let pick = |own: u32, default: u32| f64::from(if own > 0 { own } else { default });
    (
        pick(panel.window_width, panel.width),
        pick(panel.window_height, panel.height),
    )
}

/// 建独立窗口（只建不显示，等页面报到，见 `lifecycle::when_ready`）。只在 UI 线程调用
fn create_window(app: &AppHandle) {
    let (mut w, mut h) = window_size(app);
    let monitor = wm::monitor_under_cursor();
    if let Some(m) = &monitor {
        // 上次在大屏上拖得很大，这次在小屏上开：别伸到屏幕外面去
        let s = m.scale_factor.max(0.5);
        w = w.min(f64::from(m.work_area.width) / s - 40.0).max(380.0);
        h = h.min(f64::from(m.work_area.height) / s - 40.0).max(420.0);
    }
    let built = crate::webview_env::check(
        wm::framed_builder(app, WINDOW)
            .title(crate::i18n::localize("AI 对话 - DATO OCR"))
            .resizable(true)
            .transparent(true)
            .shadow(true)
            .min_inner_size(380.0, 420.0)
            .inner_size(w, h)
            // 图片拖进输入框由页面自己接（拿得到图片内容）；系统那套拖放只给文件路径，页面读不了
            .disable_drag_drop_handler()
            .build(),
    );
    match built {
        Ok(window) => {
            wm::apply_window_effects(app, &window);
            if let Some(monitor) = monitor {
                let _ = wm::place_on_monitor(&window, &monitor, w, h, wm::Anchor::Center);
            }
        }
        Err(err) => tracing::error!("创建 AI 窗口失败：{err}"),
    }
}

/// 打开（或换上新上下文）独立的 AI 对话窗口。
pub fn open_window(app: &AppHandle, mut context: AiContext) {
    context.seq = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    context.append = false;
    *CONTEXT.lock() = Some(context.clone());
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // 显示之前先看它在不在。Windows 上收进任务栏时还算"可见"，macOS 上收进程序坞就不算，两个都要问
        context.append = ui.get_webview_window(WINDOW).is_some_and(|w| {
            w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false)
        });
        // 页面画出来了再显示：第一次打开时先看到一块空窗口，再看到内容，像闪了一下
        crate::lifecycle::when_ready(&ui, WINDOW, create_window, move |app, window| {
            let _ = app.emit_to(WINDOW, events::AI_CONTEXT, &context);
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(err: &AppError) -> serde_json::Value {
        serde_json::to_value(ChatEvent::failed(err)).unwrap()
    }

    /// 设置里的服务列表靠它知道哪家填过密钥：解不开的也算填过，只看这一家的，没有密钥的不报
    #[test]
    fn stored_keys_are_listed_without_opening_them() {
        let db = crate::storage::Db::open_in_memory().unwrap();
        db.with(|c| {
            c.execute(
                "INSERT INTO secrets(key, cipher, updated_at) VALUES ('ai_key:a', x'00', 0), ('translate:b', x'00', 0)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let ids = ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(db.with(|c| with_stored_key(c, ids)).unwrap(), ["a"]);
    }

    /// 带着大图的请求体切成片发出去，服务器收到的还是完整的 JSON；参数被拒时照样换下一份再试
    #[tokio::test]
    async fn big_bodies_arrive_whole_and_still_fall_back() {
        use axum::http::{HeaderMap, StatusCode};
        async fn reply(headers: HeaderMap, body: axum::body::Bytes) -> (StatusCode, String) {
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(headers["authorization"], "Bearer k");
            if body.get("effort").is_some() {
                return (StatusCode::BAD_REQUEST, "unknown parameter".into());
            }
            (StatusCode::OK, body["image"].as_str().unwrap().len().to_string())
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .route("/v1", axum::routing::post(reply))
            .layer(axum::extract::DefaultBodyLimit::disable());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let image = "A".repeat(3 << 20);
        let bodies = [serde_json::json!({ "image": image, "effort": "high" }), serde_json::json!({ "image": image })];
        let (resp, used) = send_first_ok(&bodies, || client.post(&url).bearer_auth("k")).await.unwrap();
        assert_eq!((used, resp.text().await.unwrap()), (1, image.len().to_string()));
    }

    /// 对话失败的事件：人话和服务给的原文分开给，前端按 code 挑按钮
    #[test]
    fn chat_errors_split_the_plain_words_from_the_detail() {
        let err = error_from(401, r#"{"error":{"message":"Invalid token"}}"#);
        let v = failed(&err);
        assert_eq!(v["type"], "error");
        assert_eq!(v["code"], "auth");
        assert_eq!(v["message"], "密钥无效或没有权限");
        assert_eq!(v["detail"], "401 Unauthorized: Invalid token");

        assert_eq!(failed(&error_from(429, r#"{"error":"slow down"}"#))["code"], "rate");
        assert_eq!(failed(&error_from(404, r#"{"message":"no such model"}"#))["code"], "not_found");
        // 不是标准状态码、回的也不是 JSON（网关的错误页）、什么都没回：都能显示
        assert_eq!(failed(&error_from(529, "overloaded"))["detail"], "529: overloaded");
        assert_eq!(failed(&error_from(500, ""))["detail"], "500 Internal Server Error");

        // 答到一半切到离线，和一开始就离线一样，下面给「打开设置」
        let offline = failed(&AppError::Offline("已开启完全离线模式，请先在通用设置中关闭后再试"));
        assert_eq!(offline["code"], "offline");
        assert!(offline.get("detail").is_none());

        let net = failed(&AppError::Network("无法连接服务器".into()));
        assert_eq!(net["code"], "network");
        assert!(net.get("detail").is_none());
        let odd = failed(&AppError::Network("error decoding response body".into()));
        assert_eq!((&odd["message"], &odd["detail"]), (&"网络请求失败".into(), &"error decoding response body".into()));
        assert_eq!(failed(&AppError::setup("还没有可用的 AI 模型"))["code"], "setup");
        assert_eq!(failed(&AppError::msg("图片已失效，请重新添加"))["code"], "other");
        // 没有状态码的：详情里不编一个出来
        let agy = AppError::Api { status: 0, message: "Antigravity 返回错误".into(), detail: "boom".into() };
        assert_eq!((&failed(&agy)["code"], &failed(&agy)["detail"]), (&"service".into(), &"boom".into()));
    }

    /// 图还在编码时就点了停止：那次请求不能再发出去；别的请求不受影响
    #[test]
    fn stopping_before_it_starts_is_remembered() {
        let mut list = VecDeque::new();
        note_cancelled(&mut list, "a");
        assert!(!take_cancelled(&mut list, "b"));
        assert!(take_cancelled(&mut list, "a"));
        // 只算一次，用完就忘
        assert!(!take_cancelled(&mut list, "a"));
        for i in 0..100 {
            note_cancelled(&mut list, &i.to_string());
        }
        assert_eq!(list.len(), CANCELLED_KEEP);
        assert!(take_cancelled(&mut list, "99"));
    }

    /// 旧历史、旧页面发来的图没有宽高；新存的带着。没有宽高时不写出空字段
    #[test]
    fn pictures_with_and_without_a_size_are_both_fine() {
        let old: ChatImage = serde_json::from_str(r#"{"kind":"store","id":"ai-1"}"#).unwrap();
        assert_eq!(old, ChatImage::Store { id: "ai-1".into(), w: None, h: None });
        let file = ChatImage::file("ai/x.png");
        assert_eq!(serde_json::to_string(&file).unwrap(), r#"{"kind":"file","path":"ai/x.png"}"#);
        let new = ChatImage::Store { id: "ai-2".into(), w: Some(3), h: Some(4) };
        let json = serde_json::to_string(&new).unwrap();
        assert_eq!(serde_json::from_str::<ChatImage>(&json).unwrap(), new);
        // 旧页面没有 append
        let ctx: AiContext = serde_json::from_str(r#"{"source":"free","images":[]}"#).unwrap();
        assert!(!ctx.append);
    }

    /// 回答到一半在流里报的错：没有状态码，照样认得出是哪一类；服务的原话不进日志、也不会太长
    #[test]
    fn errors_inside_the_stream_are_sorted_too() {
        use serde_json::json;
        let code = |error: serde_json::Value| failed(&stream_error(&error))["code"].clone();
        // OpenRouter：code 是数字状态码
        assert_eq!(code(json!({ "code": 429, "message": "Rate limited" })), "rate");
        assert_eq!(code(json!({ "code": "502", "message": "x" })), "service");
        // OpenAI：名字在 code 里，type 是个大类
        assert_eq!(
            code(json!({ "code": "invalid_api_key", "type": "invalid_request_error", "message": "x" })),
            "auth"
        );
        // Claude：只有 type
        let busy = stream_error(&json!({ "type": "overloaded_error", "message": "Overloaded sk-abc" }));
        assert_eq!(failed(&busy)["detail"], "529: Overloaded sk-abc");
        assert_eq!(busy.for_log(), "服务返回错误（529）");
        // 什么都认不出
        assert_eq!(code(json!({ "code": 1301 })), "service");

        // 把整个请求抄进报错里的服务
        let echo = error_from(400, &json!({ "message": "图".repeat(5000) }).to_string());
        assert!(matches!(echo, AppError::Api { detail, .. } if detail.chars().count() == MAX_DETAIL));
    }
}
