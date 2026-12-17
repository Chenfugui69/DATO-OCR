//! AI 对话。
//!
//! - 服务商、模型都由用户配置（设置 → AI 对话）：填接口地址和密钥，点"检测模型"拉出
//!   服务商的模型列表，再挑要用的加进来。密钥用 DPAPI 加密存在数据库里，不进 settings.json
//! - 两种接口格式：OpenAI 兼容（市面上绝大多数服务和本地 Ollama）、Anthropic Messages；
//!   另外还能用本机装好的 Antigravity CLI（`antigravity`），那个不走 HTTP，也不用填地址和密钥
//! - 回答是流式的，通过 Tauri Channel 一段段推给前端；前端随时可以停（`cancel`）
//! - 上下文可以带图片（截图）：从内存图库或文件读出，长边超过 2000 像素先缩小，编 PNG 发出去
//!
//! 入口：划词翻译面板里展开、识字窗口、截图工具条、独立的 AI 窗口。各入口只是给对话组件
//! 不同的初始上下文（`AiContext`），对话本身是同一套。

pub mod anthropic;
pub mod antigravity;
pub mod openai;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use base64::Engine as _;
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
use crate::{events, imaging, wm};

pub const WINDOW: &str = "ai";
/// 发给模型的图片长边上限
const MAX_IMAGE_SIDE: u32 = 2000;
/// SSE 单行上限：正常的一行（一个 JSON 事件）只有几 KB，超过这么长还没换行就是服务不对劲
const MAX_SSE_LINE: usize = 1 << 20;
/// 不显示在界面上的一问一答（`complete`）整段最多等多久：HTTP 客户端只有读超时，
/// 流式回答一直一点点来的话永远不会超时
const COMPLETE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// 流式回答合并多久再推给前端一次：模型一次只吐几个字，逐块推会把 IPC 和前端渲染打满
const FLUSH_EVERY: std::time::Duration = std::time::Duration::from_millis(50);
/// 编好的图片缓存几张：多轮对话每轮都要把历史里的图重新发一遍，不用每轮重新读、缩放、编码
const IMAGE_CACHE: usize = 6;

fn secret_key(provider_id: &str) -> String {
    format!("ai_key:{provider_id}")
}

pub fn key_of(app: &AppHandle, provider_id: &str) -> Option<String> {
    state(app)
        .db
        .with(|c| secrets::get(c, &secret_key(provider_id)))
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
        return Err(AppError::msg(
            "读不到 AI 密钥：钥匙串授权被拒绝，或换了电脑 / 用户。请重试并在系统弹窗里点\"允许\"，或在设置里重新填写密钥",
        ));
    }
    Ok(None)
}

pub fn set_key(app: &AppHandle, provider_id: &str, key: Option<&str>) -> AppResult<()> {
    let key = key.map(str::trim).filter(|k| !k.is_empty());
    state(app)
        .db
        .with(|c| secrets::set(c, &secret_key(provider_id), key))
}

/// 每个服务商的密钥（打码后的），没设置的不在表里。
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
    /// 内存图库里的图（截图）
    Store { id: String },
    /// 磁盘上的图（识字记录、截图库）
    File { path: String },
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
        message: String,
    },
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
/// 返回成功的响应和用上的是第几份。
pub(crate) async fn send_first_ok(
    bodies: &[serde_json::Value],
    send: impl Fn(&serde_json::Value) -> reqwest::RequestBuilder,
) -> AppResult<(reqwest::Response, usize)> {
    let mut i = 0;
    loop {
        let resp = send(&bodies[i]).send().await?;
        if resp.status().is_success() {
            return Ok((resp, i));
        }
        let code = resp.status().as_u16();
        let err = api_error(resp).await;
        if !matches!(code, 400 | 422) || i + 1 >= bodies.len() {
            return Err(err);
        }
        tracing::info!("AI 请求参数被拒，换一组更保守的参数重试：{err}");
        i += 1;
    }
}

/// 请求体去重（相邻两份一样就只留一份），免得白重试。
pub(crate) fn dedup_bodies(mut bodies: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    bodies.dedup();
    bodies
}

pub(crate) const NOTICE_NO_THINKING: &str = "这个模型不支持调节思考深度，已按默认方式回答";

/// 编码好的一条消息：图片已转成 base64 PNG。
pub struct Prepared {
    pub role: String,
    pub text: String,
    pub images: Vec<String>,
}

/// 把服务的错误回复整理成一句人话。
pub(crate) async fn api_error(resp: reqwest::Response) -> AppError {
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v["error"]["message"]
                .as_str()
                .or_else(|| v["error"].as_str())
                .or_else(|| v["message"].as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| text.chars().take(200).collect());
    let hint = match status.as_u16() {
        401 | 403 => "密钥无效或没有权限",
        404 => "接口地址或模型名不对",
        429 => "请求太频繁或额度用完了",
        _ => "服务返回错误",
    };
    AppError::Network(format!("{hint}（{status}）：{detail}"))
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
    let p = provider(app, provider_id)?;
    if p.kind == "antigravity" {
        if state(app).settings.read().general.offline_mode {
            return Err(AppError::msg("已开启离线模式，AI 对话不可用"));
        }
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
            AppError::msg("还没有可用的 AI 模型：请先在 设置 → AI 对话 里添加服务商和模型")
        })
}

// ───────────────────────── 对话 ─────────────────────────

static RUNNING: Mutex<Option<HashMap<String, tauri::async_runtime::JoinHandle<()>>>> =
    Mutex::new(None);

/// 有没有正在回答的对话（界面出问题要自动重启时，先等它答完，见 `webview_env`）
pub fn is_answering() -> bool {
    RUNNING.lock().as_ref().is_some_and(|m| !m.is_empty())
}

fn load_image(app: &AppHandle, image: &ChatImage) -> AppResult<Arc<RgbaImage>> {
    match image {
        ChatImage::Store { id } => state(app)
            .images
            .get(id)
            .ok_or_else(|| AppError::msg("图片已经释放，请重新截图")),
        ChatImage::File { path } => {
            let path = std::path::Path::new(path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                state(app).paths.abs(&path.to_string_lossy())
            };
            Ok(Arc::new(image::open(path)?.to_rgba8()))
        }
    }
}

fn encode_image(img: &RgbaImage) -> AppResult<String> {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    let png = if long > MAX_IMAGE_SIDE {
        let s = f64::from(MAX_IMAGE_SIDE) / f64::from(long);
        let small = image::imageops::resize(
            img,
            ((f64::from(w) * s).round() as u32).max(1),
            ((f64::from(h) * s).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
        imaging::encode_png(&small)?
    } else {
        imaging::encode_png(img)?
    };
    Ok(base64::engine::general_purpose::STANDARD.encode(png))
}

/// 读图 + 编码，结果放进一个很小的 LRU（最近用的放最后）。
/// 内存图库里的图按 id 认，但 id 可能被重复用（贴图、长截图预览都用固定的 id 换内容），
/// 所以还要是同一份图（缓存里记一个弱引用，比对是不是同一个 Arc；弱引用拿着，地址不会被别的图复用）。
/// 磁盘上的图按绝对路径 + 修改时间 + 大小认，文件换了就重新编
fn encoded_image(app: &AppHandle, image: &ChatImage) -> AppResult<String> {
    type Entry = (String, Option<std::sync::Weak<RgbaImage>>, String);
    static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
    let (key, loaded) = match image {
        ChatImage::Store { id } => {
            let img = load_image(app, image)?;
            (Some(format!("s:{id}")), Some(img))
        }
        ChatImage::File { path } => {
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
    let encoded = encode_image(&img)?;
    if let Some(key) = key {
        let mut cache = CACHE.lock();
        cache.retain(|(k, _, _)| *k != key);
        cache.push((key, loaded.as_ref().map(Arc::downgrade), encoded.clone()));
        while cache.len() > IMAGE_CACHE {
            cache.remove(0);
        }
    }
    Ok(encoded)
}

fn prepare(app: &AppHandle, messages: &[ChatMessage]) -> AppResult<Vec<Prepared>> {
    messages
        .iter()
        .filter(|m| matches!(m.role.as_str(), "user" | "assistant"))
        .map(|m| {
            let images = m
                .images
                .iter()
                .map(|i| encoded_image(app, i))
                .collect::<AppResult<Vec<_>>>()?;
            Ok(Prepared {
                role: m.role.clone(),
                text: m.content.clone(),
                images,
            })
        })
        .collect()
}

/// 开始一次对话请求。回答通过 `channel` 推回去，函数本身立即返回。
pub async fn chat(app: AppHandle, req: ChatRequest, channel: Channel<ChatEvent>) -> AppResult<()> {
    if state(&app).settings.read().general.offline_mode {
        return Err(AppError::msg("已开启离线模式，AI 对话不可用"));
    }
    let (provider, model) = resolve(&app, req.model.as_deref())?;
    let ai = state(&app).settings.read().ai.clone();
    let messages = req.messages.clone();
    let prep_app = app.clone();
    let prepared = tauri::async_runtime::spawn_blocking(move || prepare(&prep_app, &messages))
        .await
        .map_err(|e| AppError::msg(e.to_string()))??;
    let key = request_key(&app, &provider.id)?;
    let client = net::client(&app, Purpose::Ai);
    let thinking = req
        .thinking
        .as_deref()
        .filter(|t| !t.is_empty())
        .unwrap_or(&ai.thinking);
    let params = Params {
        model: model.clone(),
        system: ai.system_prompt.clone(),
        temperature: ai.temperature,
        max_tokens: ai.max_tokens,
        effort: crate::settings::THINKING_LEVELS
            .iter()
            .copied()
            .find(|l| *l == thinking && *l != "auto"),
    };
    let id = req.id.clone();
    let _ = channel.send(ChatEvent::Start {
        model: format!("{} · {model}", provider.name),
    });
    // 片段先交给转发任务，由它每 FLUSH_EVERY 合并一次再推给前端。转发任务单独跑：
    // 停止（abort 下面的任务）时发送端跟着销毁，转发任务把攒着的冲出去再结束，已经收到的字不丢
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<ChatEvent>();
    tauri::async_runtime::spawn(forward(rx, channel));
    // 先拿住 RUNNING 再起任务：请求马上就失败（比如地址填错）的话，任务会在登记之前就跑完、
    // 先删后加，留下一条再也清不掉的记录。拿着锁起任务，任务结尾的删除会等到登记完再做
    let mut running = RUNNING.lock();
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
        let result = match provider.kind.as_str() {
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
        };
        let _ = tx.send(match result {
            Ok(()) => ChatEvent::Done,
            Err(err) => {
                // 日志只记模型和错误，不记对话内容
                tracing::warn!(model = %params.model, "AI 对话失败：{err}");
                ChatEvent::Error {
                    message: crate::i18n::text(&err),
                }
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
    images: Vec<String>,
    max_tokens: u32,
) -> AppResult<String> {
    if state(app).settings.read().general.offline_mode {
        return Err(AppError::msg("已开启离线模式，AI 对话不可用"));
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
    tokio::time::timeout(COMPLETE_TIMEOUT, run)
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

/// 停止一次进行中的回答。
pub fn cancel(id: &str) {
    if let Some(handle) = RUNNING.lock().as_mut().and_then(|m| m.remove(id)) {
        handle.abort();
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
    /// 每次打开加一，前端据此开新对话
    pub seq: u64,
}

static CONTEXT: Mutex<Option<AiContext>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

pub fn current_context() -> Option<AiContext> {
    CONTEXT.lock().clone()
}

/// 截图带进 AI：图放进内存图库，只留最近几张。
pub fn store_image(app: &AppHandle, image: Arc<RgbaImage>) -> ChatImage {
    static KEPT: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let id = format!("ai-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let st = state(app);
    st.images.put(id.clone(), image);
    let mut kept = KEPT.lock();
    kept.push(id.clone());
    while kept.len() > 6 {
        let old = kept.remove(0);
        st.images.remove(&old);
    }
    ChatImage::Store { id }
}

/// 打开（或换上新上下文）独立的 AI 对话窗口。
pub fn open_window(app: &AppHandle, mut context: AiContext) {
    context.seq = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    *CONTEXT.lock() = Some(context.clone());
    let panel = state(app).settings.read().ai.panel.clone();
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let window = match ui.get_webview_window(WINDOW) {
            Some(w) => w,
            None => match crate::webview_env::check(wm::framed_builder(&ui, WINDOW)
                .title(crate::i18n::localize("AI 对话 - DATO OCR"))
                .resizable(true)
                .transparent(true)
                .shadow(true)
                .min_inner_size(380.0, 420.0)
                .inner_size(f64::from(panel.width), f64::from(panel.height))
                // 图片拖进输入框由页面自己接（拿得到图片内容）；系统那套拖放只给文件路径，页面读不了
                .disable_drag_drop_handler()
                .build())
            {
                Ok(w) => {
                    wm::apply_window_effects(&ui, &w);
                    if let Some(monitor) = wm::monitor_under_cursor() {
                        let _ = wm::place_on_monitor(
                            &w,
                            &monitor,
                            f64::from(panel.width),
                            f64::from(panel.height),
                            wm::Anchor::Center,
                        );
                    }
                    w
                }
                Err(err) => {
                    tracing::error!("创建 AI 窗口失败：{err}");
                    return;
                }
            },
        };
        let _ = ui.emit_to(WINDOW, events::AI_CONTEXT, &context);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    });
}
