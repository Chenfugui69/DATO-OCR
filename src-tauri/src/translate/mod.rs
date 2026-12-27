//! 翻译（规格 04 第二部分）：多源自动降级 + 内存 LRU 缓存。
//!
//! 优先级就是设置里翻译源列表的顺序（用户可拖动排序），排第一的可用源是默认源。
//! 翻译面板可以同时请求多个源（前端逐个指定 provider 并发调用）。
//! 一个源失败或超时立刻换下一个（免费源自动降级时 5 秒，指定源时适当放宽，见 `time_limit`、`free_limit`）；
//! 全部失败时给出明确提示，引导去设置里填密钥。
//! 内置免费源都是非官方网页接口，同一个源两次请求之间要隔一小会儿（`FREE_MIN_INTERVAL`），别把接口打爆。

pub mod detect;
pub mod frame;
pub mod glimpse;
pub mod glossary;
pub mod more;
pub mod providers;
pub mod selection;
pub mod spotlight;
pub mod worth;

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use tokio::sync::oneshot;

use crate::error::{AppError, AppResult};
use crate::settings::TranslateSettings;
use crate::state::state;
use crate::storage::secrets;
use providers::{Ctx, Output};

const CACHE_CAPACITY: usize = 200;
/// 内置免费源的最小请求间隔。原来是 3 秒：面板以前每次都先白等 350ms 才发，再加上人划字本来就慢，很少碰到；
/// 现在划完马上发，连着划两段、刚出结果就换语言都会撞上，3 秒太久
const FREE_MIN_INTERVAL: Duration = Duration::from_millis(1200);
/// 自动降级时最多排队等这么久；再久就不排了，直接换下一个源
const AUTO_MAX_WAIT: Duration = Duration::from_millis(1500);
/// 指定了源的（面板里每个源一张卡片）没有下一个可换，排久一点也比整排报「请求太频繁」好
const PICKED_MAX_WAIT: Duration = Duration::from_secs(5);
/// 自动换源时避免让后面的源等太久。手动检测或指定某个源时，取页面和提交译文等多步共用更宽的时间预算。
const FREE_AUTO_TOTAL: Duration = Duration::from_secs(5);
const FREE_PICKED_TOTAL: Duration = Duration::from_secs(10);
/// 连上了、等到头也没回完时给的话。「连接超时」会让人去查网络，其实是那边慢
const TOO_SLOW: &str = "服务太久没回应";
/// 免费源连不上时给的话
const UNREACHABLE: &str = "连不上翻译服务，请检查网络或代理";
/// 腾讯交互翻译连不上多半不是网络的事（它的服务器早就停了），单独说
const TRANSMART_GONE: &str = "腾讯交互翻译连接失败";
const MAX_TEXT_CHARS: usize = 20_000;

pub const SECRET_DEEPL: &str = "deepl_api_key";
pub const SECRET_OPENAI: &str = "openai_api_key";

#[derive(Default)]
pub struct TranslateService {
    cache: Mutex<Cache>,
    slots: Mutex<Slots>,
    latest: Latest,
}

/// 每张翻译卡片（哪个窗口、哪个源）只留最新的那一次请求：换了一段原文，上一段还在路上的马上断掉。
///
/// 以前一律 5 秒就断，不管也没事。AI 源放宽到几十秒之后，边打字边翻会攒下一串没人要的请求：本机跑的模型
/// 一次只做一件事，新的要排在它们后面；服务商限制同时几个请求的，新的那个反而被拒。断开连接，那边就不接着写了。
#[derive(Default)]
struct Latest(Mutex<HashMap<(String, String), oneshot::Sender<()>>>);

impl Latest {
    /// 做 `work`；做到一半同一张卡片又来了新的，就丢下它，返回 None
    async fn run<T>(&self, lane: &str, card: &str, work: impl Future<Output = T>) -> Option<T> {
        let (tx, replaced) = oneshot::channel();
        {
            let mut running = self.0.lock();
            // 做完了的（接收的那头没了）顺手清掉
            running.retain(|_, tx| !tx.is_closed());
            // 上一次的 tx 在这里被换下来丢掉，它那边等着的就醒了
            running.insert((lane.to_string(), card.to_string()), tx);
        }
        tokio::select! {
            biased;
            _ = replaced => None,
            done = work => Some(done),
        }
    }
}

/// 免费源的排队：同一个源两次请求至少隔 `FREE_MIN_INTERVAL`。
#[derive(Default)]
struct Slots {
    /// 每个源下一次允许发请求的时刻
    next: HashMap<String, Instant>,
    /// 每个窗口、每个源最近排的那一次：（第几号，轮到它的时刻）
    latest: HashMap<(String, String), (u64, Instant)>,
    tickets: u64,
}

impl Slots {
    /// 排一个位置，返回（轮到的时刻，号）；要等的比 `max_wait` 还久就不排、不占位，返回 None
    /// （不然没发出去的请求也会把后面的往后推）。
    ///
    /// `lane` 是哪个窗口要的：同一个窗口里上一次还没轮到就又来了新的（接着打字、又划了一段），
    /// 上一次的结果已经没人要了，新的直接顶它的位置，不用排在一串旧请求后面。
    fn book(
        &mut self,
        provider: &str,
        lane: Option<&str>,
        now: Instant,
        max_wait: Duration,
    ) -> Option<(Instant, u64)> {
        self.tickets += 1;
        let ticket = self.tickets;
        let key = lane.map(|l| (l.to_string(), provider.to_string()));
        if let Some(last) = key.as_ref().and_then(|k| self.latest.get_mut(k)) {
            if last.1 > now {
                last.0 = ticket;
                return Some((last.1, ticket));
            }
        }
        let start = self
            .next
            .get(provider)
            .copied()
            .filter(|t| *t > now)
            .unwrap_or(now);
        if start - now > max_wait {
            return None;
        }
        // 决定排了才占位，并发的请求会排到后面
        self.next.insert(provider.to_string(), start + FREE_MIN_INTERVAL);
        if let Some(k) = key {
            self.latest.insert(k, (ticket, start));
        }
        Some((start, ticket))
    }

    /// 排到了：还是最新的那次吗（中间没被同一个窗口的新请求顶掉）
    fn still_wanted(&self, provider: &str, lane: Option<&str>, ticket: u64) -> bool {
        lane.is_none_or(|l| {
            self.latest
                .get(&(l.to_string(), provider.to_string()))
                .is_none_or(|(latest, _)| *latest == ticket)
        })
    }
}

#[derive(Default)]
struct Cache {
    map: HashMap<String, TranslateResult>,
    order: VecDeque<String>,
}

impl Cache {
    fn get(&self, key: &str) -> Option<TranslateResult> {
        self.map.get(key).cloned()
    }
    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
    fn put(&mut self, key: String, value: TranslateResult) {
        if self.map.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
            while self.order.len() > CACHE_CAPACITY {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslateRequest {
    pub text: String,
    /// None / "auto" = 自动检测
    pub from: Option<String>,
    /// None / "auto" = 按设置（中文 ↔ 英文）
    pub to: Option<String>,
    /// None / "auto" = 按优先级自动降级
    pub provider: Option<String>,
    /// 不读缓存（设置页"检测"按钮用，要真的发一次请求）。各测各的，不互相顶
    pub fresh: bool,
    /// 用户点了「重试」：刚失败、正歇着的源也马上再试。和 `fresh` 分开，重试的那次仍然归它那张卡片管，
    /// 接着改了原文、又点了一次重试，旧的要能断掉
    pub retry: bool,
    /// 多源面板自动发出的请求。用户单独选中一个源、点检测或重试时仍可立即请求。
    pub parallel: bool,
    /// 哪个窗口要的（窗口标签，命令那边填）。None = 后端自己要的，几次请求互不相干，见 `Slots::book`
    #[serde(skip)]
    pub lane: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateResult {
    pub text: String,
    pub from: String,
    pub to: String,
    pub provider: String,
    pub cached: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub free: bool,
    /// 用户自己添加的（不是内置的）；`kind` 是它的类型：ai | deeplx | http
    pub custom: bool,
    pub kind: Option<String>,
    /// 能不能用：免费源总是能用；自填源要把必填的几项填了
    pub configured: bool,
    /// 用户在设置里有没有打开它
    pub enabled: bool,
    /// 要用户填的几项（密钥、应用 ID、区域……）和现在填没填
    pub fields: Vec<FieldInfo>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldInfo {
    pub key: String,
    pub label: String,
    pub secret: bool,
    pub required: bool,
    pub hint: String,
    /// 填过没有。填的是什么不在这里，要解密，见 `field_values`
    pub set: bool,
}

fn is_free(id: &str) -> bool {
    more::builtin(id).is_some_and(|b| b.free)
}

/// 某个源的某一项存在密钥表里的键。DeepL、AI 大模型沿用老版本的键，别的按 `translate.<源>.<项>`。
fn field_key(provider: &str, field: &str) -> String {
    match (provider, field) {
        ("deepl", "key") => SECRET_DEEPL.into(),
        ("openai", "key") => SECRET_OPENAI.into(),
        _ => format!("translate.{provider}.{field}"),
    }
}

/// 某个源发请求要用的几项（密钥、应用 ID……），没填的不在里面；存过却读不出来的直接报错
fn own_keys(app: &AppHandle, provider: &str) -> AppResult<HashMap<&'static str, String>> {
    let mut keys = HashMap::new();
    for f in more::builtin(provider).map_or(more::CUSTOM_FIELDS, |b| b.fields) {
        if let Some(value) = secret(app, &field_key(provider, f.key))? {
            keys.insert(f.key, value);
        }
    }
    Ok(keys)
}

/// 存 / 清掉某个源的某一项（密钥、应用 ID、区域……都加密存在密钥表里，不进设置文件、不参与同步）。
pub fn set_field(
    app: &AppHandle,
    provider: &str,
    name: &str,
    value: Option<&str>,
) -> AppResult<()> {
    let known = match more::builtin(provider) {
        Some(b) => b.fields,
        None => more::CUSTOM_FIELDS,
    };
    if !known.iter().any(|f| f.key == name) {
        return Err(AppError::msg("这个翻译源没有这一项"));
    }
    secrets::set(&state(app).db, &field_key(provider, name), value)?;
    // 换了密钥：以前失败 / 成功的结果都不算数了
    state(app).translate.cache.lock().clear();
    Ok(())
}

fn fields_of(stored: &HashSet<String>, provider: &str, specs: &[more::FieldSpec]) -> Vec<FieldInfo> {
    specs
        .iter()
        .map(|f| FieldInfo {
            key: f.key.into(),
            label: crate::i18n::text(f.label),
            secret: f.secret,
            required: f.required,
            hint: crate::i18n::text(f.hint),
            set: stored.contains(&field_key(provider, f.key)),
        })
        .collect()
}

/// 某个源填过的几项现在是什么：密钥类的是打码后的样子，应用 ID、区域这些是原样。要解密，可能弹钥匙串授权框，
/// 设置里点开这个源的弹窗时才查。存过却解不开的（钥匙串没给、换了电脑）不在表里
pub fn field_values(app: &AppHandle, provider: &str) -> HashMap<String, String> {
    let specs = more::builtin(provider).map_or(more::CUSTOM_FIELDS, |b| b.fields);
    specs
        .iter()
        .filter_map(|f| {
            let value = secrets::get(&state(app).db, &field_key(provider, f.key)).ok().flatten()?;
            Some((f.key.to_string(), if f.secret { secrets::masked(&value) } else { value }))
        })
        .collect()
}

/// 全部翻译源，按设置里的顺序。
///
/// 填没填只看密钥表里有没有，**不解密**：打开设置页、弹出划词面板、每次自动选源都要这份列表，
/// 解密的话 macOS 上会在这些时候弹出钥匙串授权框。
pub fn list_providers(app: &AppHandle) -> Vec<ProviderInfo> {
    let st = state(app);
    let settings = st.settings.read().translate.clone();
    let stored = st.db.with(|c| secrets::stored(c)).unwrap_or_else(|err| {
        tracing::warn!("查不到哪些翻译源填过密钥，先当成都没填：{err}");
        HashSet::new()
    });
    settings
        .providers
        .iter()
        .filter_map(|p| {
            if let Some(b) = more::builtin(&p.id) {
                let fields = fields_of(&stored, b.id, b.fields);
                return Some(ProviderInfo {
                    name: crate::i18n::text(b.name),
                    free: b.free,
                    custom: false,
                    kind: None,
                    configured: fields.iter().all(|f| f.set || !f.required),
                    enabled: p.enabled,
                    fields,
                    id: p.id.clone(),
                });
            }
            let c = settings.custom.iter().find(|c| c.id == p.id)?;
            let ready = match c.kind.as_str() {
                "ai" => !c.url.trim().is_empty() && !c.model.trim().is_empty(),
                _ => !c.url.trim().is_empty(),
            };
            Some(ProviderInfo {
                name: c.name.clone(),
                free: false,
                custom: true,
                kind: Some(c.kind.clone()),
                configured: ready,
                enabled: p.enabled,
                fields: fields_of(&stored, &c.id, more::CUSTOM_FIELDS),
                id: p.id.clone(),
            })
        })
        .collect()
}

/// 被限流（429）、超时、连不上的源，这么久之内自动降级时排到最后。
/// 开着代理的机器上谷歌常年回 429、外网源偶尔超时，每次都先等它失败，一次翻译要十几秒。
const BENCH_FOR: Duration = Duration::from_secs(300);

struct Bench {
    until: Instant,
    /// 只为免费源的连接故障和明确拒绝暂缓自动请求。这里不存服务的响应正文。
    pause: Option<(Instant, String)>,
}

impl Bench {
    fn new(provider: &str, free: bool, err: &AppError, now: Instant) -> Self {
        let pause = match err {
            AppError::Api { status: 401 | 403 | 404 | 410 | 429, .. } => Some(BENCH_FOR),
            AppError::Network(s) if matches!(
                s.as_str(),
                "必应翻译页面格式已变化" | providers::BING_STALE | providers::BING_USED_UP | "腾讯翻译未接受这次请求"
            ) => Some(BENCH_FOR),
            AppError::Network(s) if provider == "transmart" && s == "无法连接服务器" => Some(BENCH_FOR),
            AppError::Network(s) if s == "请求超时" || s == "无法连接服务器" || s == TOO_SLOW => {
                Some(Duration::from_secs(30))
            }
            _ => None,
        };
        Self {
            until: now + BENCH_FOR,
            pause: pause.filter(|_| free).map(|duration| (now + duration, free_message(provider, err))),
        }
    }

    fn paused(&self, now: Instant) -> Option<String> {
        let (until, reason) = self.pause.as_ref()?;
        (*until > now).then(|| reason.clone())
    }
}

static BENCHED: Mutex<Option<HashMap<String, Bench>>> = Mutex::new(None);

fn bench(provider: &str, free: bool, err: &AppError) {
    BENCHED
        .lock()
        .get_or_insert_with(HashMap::new)
        .insert(provider.to_string(), Bench::new(provider, free, err, Instant::now()));
}

fn benched(provider: &str) -> bool {
    BENCHED
        .lock()
        .as_ref()
        .and_then(|m| m.get(provider))
        .is_some_and(|entry| entry.until > Instant::now())
}

/// 以前的失败都不算数了：换了代理、刚唤醒、刚关掉离线模式，网已经不是失败时的那个网，不用等暂停到期
pub fn forget_failures() {
    *BENCHED.lock() = None;
}

/// 自动选源时，这一轮哪几个要跳过（和 `order` 一一对应，值是当时失败的原因）。
///
/// 免费源一个能试的都不剩时就一个也不跳：不然网好了也不发请求，只把刚才那句旧话再说一遍，截图翻译、剪贴板预览
/// 又没有重试按钮，点多少次都一样，只能干等。用户自己填密钥的源从来不歇，不能拿它当「还有能试的」：
/// 它额度用完、密钥失效时，正要靠免费源顶上
fn to_skip(order: &[String], resting: impl Fn(&str) -> Option<String>) -> Vec<Option<String>> {
    let mut skip: Vec<_> = order.iter().map(|p| resting(p)).collect();
    if order.iter().zip(&skip).all(|(p, reason)| reason.is_some() || !is_free(p)) {
        skip.fill(None);
    }
    skip
}

/// 这个源还在歇着的话，给出当时失败的原因。`insist`：用户点了检测或重试，不管它歇没歇
fn paused(provider: &str, automatic: bool, insist: bool) -> Option<String> {
    if !automatic || insist {
        return None;
    }
    BENCHED
        .lock()
        .as_ref()?
        .get(provider)?
        .paused(Instant::now())
}

/// 自动选源时谁先谁后（小的先）：刚被限流、超时的挪到后面，不然每次都先在它身上耗掉几秒；里面还在歇着的放最后，
/// 它们只是没别的可试了才轮到（见 `to_skip`），不能挡在用户自己的源前面
fn turn_of(provider: &str, insist: bool) -> (bool, bool) {
    (benched(provider), paused(provider, true, insist).is_some())
}

/// 上一次没翻出来的源，翻出来一次就去掉。划词面板估高度用：这些源多半又只占标题一行，照着留满的话下面空一大截。
/// 不设期限：常年连不上的源隔多久都一样，估错了也只是里面多滚几像素
static FAILED_LAST: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn note_outcome(provider: &str, ok: bool) {
    let mut failed = FAILED_LAST.lock();
    let failed = failed.get_or_insert_with(HashSet::new);
    if ok {
        failed.remove(provider);
        // 切换网络后手动检测或重试成功，立刻恢复自动请求和用户设置的优先级。
        if let Some(benched) = BENCHED.lock().as_mut() {
            benched.remove(provider);
        }
    } else {
        failed.insert(provider.to_string());
    }
}

pub(crate) fn failed_last(provider: &str) -> bool {
    FAILED_LAST.lock().as_ref().is_some_and(|f| f.contains(provider))
}

/// 失败之后要不要先把这个源排到后面。
///
/// 免费源怎么失败都算：403 是被当成机器人拦了，回的内容认不出来常常也是限流（塞回来一个验证页），用户又没有什么
/// 可以改的，下次再从它开始试只是白等几秒。用户自己填密钥的源只看"过一会儿可能就好"的：密钥错的不能算，
/// 不然改对了密钥还要等五分钟才轮到它。原文太长（413）不是源的毛病，下一段短的照样先用它。
fn should_bench(free: bool, err: &AppError) -> bool {
    if matches!(err, AppError::Api { status: 413, .. }) {
        return false;
    }
    is_transient(err) || (free && matches!(err, AppError::Network(_) | AppError::Api { .. }))
}

/// 过一会儿可能就好的失败：限流、超时、连不上
fn is_transient(err: &AppError) -> bool {
    match err {
        AppError::Network(msg) => {
            msg.contains("429") || msg.contains("请求超时") || msg.contains("无法连接服务器") || msg == TOO_SLOW
        }
        AppError::Api { status: 429, .. } => true,
        _ => false,
    }
}

/// 限流排队的结果
#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// 轮到了，发
    Go,
    /// 要等太久，没排：换下一个源
    Busy,
    /// 等着的时候同一个窗口又要了新的，这次的结果没人看了
    Stale,
}

/// 限流：间隔差得不多（≤ `max_wait`）就等到够了再发，差得多就不排（命中缓存的不走这里）。
async fn throttle(app: &AppHandle, provider: &str, lane: Option<&str>, max_wait: Duration) -> Turn {
    let now = Instant::now();
    let booked = state(app).translate.slots.lock().book(provider, lane, now, max_wait);
    let Some((start, ticket)) = booked else {
        return Turn::Busy;
    };
    if start <= now {
        return Turn::Go;
    }
    tokio::time::sleep(start - now).await;
    if state(app).translate.slots.lock().still_wanted(provider, lane, ticket) {
        Turn::Go
    } else {
        Turn::Stale
    }
}

fn cache_key(text: &str, from: Option<&str>, to: &str, provider: &str, glossary: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    // 用到了术语时带上这些术语的指纹：改了术语表（加词、换译法）不会命中旧缓存
    format!("{hex}:{}:{to}:{provider}:{glossary}", from.unwrap_or("auto"))
}

/// AI 大模型类的源：术语直接写进提示词，不用占位符（模型照着译，语序也自然）
fn is_ai(settings: &TranslateSettings, provider: &str) -> bool {
    provider == "openai"
        || settings
            .custom
            .iter()
            .any(|c| c.id == provider && c.kind == "ai")
}

/// 翻成 `to` 时生效的术语（设置里关了术语表就是空的）
fn glossary_terms(app: &AppHandle, settings: &TranslateSettings, to: &str) -> Vec<glossary::Term> {
    if !settings.glossary_enabled {
        return Vec::new();
    }
    state(app)
        .db
        .with(|c| crate::storage::translate::glossary_terms(c, to))
        .unwrap_or_else(|err| {
            tracing::warn!("读取术语表失败，这次不套用：{err}");
            Vec::new()
        })
}

/// 占位符被改坏、要不带保护重翻一次时用：免费源照样守请求间隔，但不嫌等得久（这一次非发不可，
/// 和 `throttle` 不同，不会因为要等就跳过）
async fn wait_slot(app: &AppHandle, provider: &str) {
    let now = Instant::now();
    let booked = state(app).translate.slots.lock().book(provider, None, now, Duration::MAX);
    if let Some((start, _)) = booked {
        if start > now {
            tokio::time::sleep(start - now).await;
        }
    }
}

/// 免费网页接口只展示状态码和本地归类，避免把返回的网页、原文或标识符带到界面。
fn free_message(provider: &str, err: &AppError) -> String {
    match err {
        AppError::Api { status: 403, .. } if provider == "bing" => "必应网页接口拒绝访问（403）".into(),
        AppError::Api { status: 429, .. } => "请求过多（429）".into(),
        AppError::Api { status: 403, .. } => "服务拒绝访问（403）".into(),
        AppError::Api { status: 401, .. } => "服务要求登录（401）".into(),
        AppError::Api { status: 413, .. } => "原文过长，请分段翻译".into(),
        AppError::Api { status, .. } => format!("翻译服务返回错误（{status}）"),
        AppError::Network(text) => match text.as_str() {
            "请求超时" | TOO_SLOW => TOO_SLOW.into(),
            "无法连接服务器" if provider == "transmart" => TRANSMART_GONE.into(),
            "无法连接服务器" => UNREACHABLE.into(),
            "必应翻译页面格式已变化" | providers::BING_STALE | providers::BING_USED_UP | "腾讯翻译未接受这次请求" => text.clone(),
            t if t.starts_with("error decoding") || t.ends_with("格式异常") || t.starts_with("有道翻译") => {
                "返回的内容认不出来".into()
            }
            _ => "暂时不可用".into(),
        },
        _ => "暂时不可用".into(),
    }
}

/// 自动选源全失败时分别说清每个免费源的结果。只接收本地生成的原因，不展示服务端原文。
fn free_summary(provider: &str, reason: &str) -> String {
    let message = crate::i18n::text(reason);
    if (provider == "bing" && reason.starts_with("必应"))
        || (provider == "transmart" && reason.starts_with("腾讯"))
    {
        return message;
    }
    match more::builtin(provider) {
        Some(p) if p.free => format!("{} · {message}", crate::i18n::text(p.name)),
        _ => message,
    }
}

/// 自动选源、免费源全没翻出来时给界面的一段。`failures` 是（源，原因）。
/// 几个源都是同一个原因就只说一遍：断网时每个源都是「连不上」，截图翻译的提示条几秒就没了，重复三行读不完
fn free_failures(failures: &[(String, String)]) -> String {
    let cause = |reason: &str| if reason == TRANSMART_GONE { UNREACHABLE.to_string() } else { reason.to_string() };
    let causes: HashSet<String> = failures.iter().map(|(_, reason)| cause(reason)).collect();
    match causes.iter().next() {
        Some(only) if failures.len() > 1 && causes.len() == 1 => {
            if only == UNREACHABLE {
                "几个翻译源都连不上，请检查网络或代理".into()
            } else {
                format!("几个翻译源都没翻出来：{only}")
            }
        }
        _ => failures.iter().map(|(p, reason)| free_summary(p, reason)).collect::<Vec<_>>().join("\n"),
    }
}

/// 指定了源、没翻出来时给界面的话。需自填密钥的源保留服务端说明。
fn explain(provider: &str, free: bool, err: AppError) -> AppError {
    if free && matches!(err, AppError::Network(_) | AppError::Api { .. }) {
        return AppError::msg(free_message(provider, &err));
    }
    match err {
        AppError::Network(text) => AppError::msg(match text.as_str() {
            "请求超时" => TOO_SLOW.to_string(),
            "无法连接服务器" => "连不上".to_string(),
            // 底层库（reqwest）给的英文，按它是哪一步出的错说：回的不是 JSON、地址或密钥里有不能用的字符、发到一半断了
            t if t.starts_with("error decoding") => "返回的内容认不出来".to_string(),
            t if t.starts_with("builder error") => "接口地址或密钥的格式不对".to_string(),
            _ if text.is_ascii() => "连不上".to_string(),
            _ => text,
        }),
        other => other,
    }
}

/// 一次翻译最多等多久。
///
/// - 免费源：自动降级时 5 秒，指定的源（含设置里的检测）总共最多 10 秒；
/// - AI 模型：要把译文一个字一个字写完才整段回来，原文越长越久（慢的一秒三四十个字）。以前一律 5 秒，
///   稍长一点就「连接超时」；
/// - 别的自己填密钥的（DeepL、百度……）：正常一两秒，慢的时候也给点余地。
///
/// 连不上的不用等这么久，5 秒就知道（`net::client` 的连接超时）。`picked`：指定了就要这个源，没有别的可换；
/// 自动降级的后面还有源，少等一会儿。
fn time_limit(free: bool, writes: bool, chars: usize, picked: bool) -> Duration {
    if free {
        return if picked { FREE_PICKED_TOTAL } else { FREE_AUTO_TOTAL };
    }
    Duration::from_secs(if writes {
        (20 + chars as u64 / 50).min(if picked { 90 } else { 40 })
    } else {
        15 + chars as u64 / 1000
    })
}

/// 免费源等多久。必应也是现写译文的，长的还要分几轮发（见 `providers::bing`）：实测每千字 3 秒多一点，按 4 秒加，
/// 不然长一点的原文它次次都在快翻完时被掐断
fn free_limit(provider: &str, text: &str, picked: bool) -> Duration {
    let base = time_limit(true, false, 0, picked);
    if provider != "bing" {
        return base;
    }
    let chars = text.encode_utf16().count().min(providers::BING_MAX);
    base + Duration::from_millis(4 * chars as u64)
}

/// 译文多半是模型现写出来的：AI 类的，还有自己描述的 HTTP 接口（后面接的是什么不知道，按慢的算）
fn writes_slowly(settings: &TranslateSettings, provider: &str) -> bool {
    is_ai(settings, provider) || settings.custom.iter().any(|c| c.id == provider && c.kind == "http")
}

/// 让某一个源翻一次，最多等 `limit`。`hint` 见 `call_provider`
async fn call(
    app: &AppHandle,
    settings: &TranslateSettings,
    provider: &str,
    ctx: &Ctx<'_>,
    detected: &str,
    hint: &str,
    limit: Duration,
) -> AppResult<Output> {
    // 密钥先读好再开始计时：macOS 上第一次解密会停在钥匙串授权框上，等用户点的工夫不能算到服务头上
    let keys = own_keys(app, provider)?;
    let work = call_provider(&keys, settings, provider, ctx, detected, hint);
    tokio::time::timeout(limit, work).await.unwrap_or_else(|_| {
        Err(AppError::Network(TOO_SLOW.into()))
    })
}

/// `hint` 是写进 AI 提示词的术语（机翻类的源传空）
async fn call_provider(
    keys: &HashMap<&'static str, String>,
    settings: &TranslateSettings,
    provider: &str,
    ctx: &Ctx<'_>,
    detected: &str,
    hint: &str,
) -> AppResult<Output> {
    let get = |name: &str| keys.get(name).map_or("", String::as_str);
    match provider {
        "bing" => providers::bing(ctx).await,
        "transmart" => providers::transmart(ctx, detected).await,
        "youdao" => providers::youdao(ctx).await,
        "google" => providers::google(ctx).await,
        "deepl" => match keys.get("key") {
            Some(k) => providers::deepl(ctx, k).await,
            None => Err(AppError::msg("未填写 DeepL 密钥")),
        },
        "openai" => match keys.get("key") {
            Some(k) => {
                providers::openai(
                    ctx,
                    &settings.custom_base_url,
                    &settings.custom_model,
                    k,
                    "",
                    hint,
                )
                .await
            }
            None => Err(AppError::msg("未填写 AI 接口密钥")),
        },
        id @ ("baidu" | "caiyun" | "niutrans" | "azure" | "tencentcloud" | "volcengine") => {
            for f in more::builtin(id).map_or(&[][..], |b| b.fields) {
                if f.required && get(f.key).is_empty() {
                    return Err(AppError::msg("这个翻译源的密钥还没填全"));
                }
            }
            match id {
                "baidu" => more::baidu(ctx, get("appid"), get("key")).await,
                "caiyun" => more::caiyun(ctx, get("token")).await,
                "niutrans" => more::niutrans(ctx, get("apikey")).await,
                "azure" => more::azure(ctx, get("key"), get("region")).await,
                "tencentcloud" => {
                    more::tencent_cloud(ctx, get("secretId"), get("secretKey"), get("region")).await
                }
                _ => more::volcengine(ctx, get("accessKey"), get("secretKey")).await,
            }
        }
        other => match settings.custom.iter().find(|c| c.id == other) {
            Some(c) => {
                let key = get("key");
                match c.kind.as_str() {
                    "ai" => providers::openai(ctx, &c.url, &c.model, key, &c.prompt, hint).await,
                    "deeplx" => more::deeplx(ctx, &c.url, key).await,
                    _ => {
                        more::http_template(ctx, &c.url, &c.headers, &c.body, &c.path, key)
                            .await
                    }
                }
            }
            None => Err(AppError::msg(format!("未知翻译源 {other}"))),
        },
    }
}

/// 这次请求归哪个窗口的哪张翻译卡片（页面写明了要哪个源，"auto" 也算）。只问一次的（剪贴板预览、截图翻译）
/// 和设置里的「检测」各归各，不互相顶，返回 None
fn card_of(req: &TranslateRequest) -> Option<(String, String)> {
    if req.fresh {
        return None;
    }
    Some((req.lane.clone()?, req.provider.clone()?))
}

pub async fn translate(app: &AppHandle, req: TranslateRequest) -> AppResult<TranslateResult> {
    let Some((lane, card)) = card_of(&req) else {
        return translate_now(app, req).await;
    };
    let service = &state(app).translate;
    match service.latest.run(&lane, &card, translate_now(app, req)).await {
        Some(result) => result,
        None => {
            tracing::debug!(provider = %card, "同一张卡片又要翻新的，上一次的不等了");
            // 页面已经在等新的那次了，这句不会显示出来
            Err(AppError::msg("请求太频繁，请稍后再试"))
        }
    }
}

async fn translate_now(app: &AppHandle, req: TranslateRequest) -> AppResult<TranslateResult> {
    if state(app).settings.read().general.offline_mode {
        return Err(AppError::Offline("已开启离线模式，翻译已停用（本机的服务也一样）"));
    }
    crate::net::while_online(app, translate_online(app, req)).await
}

async fn translate_online(app: &AppHandle, req: TranslateRequest) -> AppResult<TranslateResult> {
    let text = req.text.trim();
    if text.is_empty() {
        return Err(AppError::msg("没有要翻译的内容"));
    }
    let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
    let settings = state(app).settings.read().translate.clone();

    let from = req.from.filter(|f| f != "auto");
    let detected = from
        .clone()
        .unwrap_or_else(|| detect::detect(&text).to_string());
    let to = req
        .to
        .filter(|t| t != "auto")
        .or_else(|| Some(settings.target_language.clone()).filter(|t| t != "auto"))
        .unwrap_or_else(|| detect::default_target(&detected).to_string());

    let picked = req.provider.filter(|p| p != "auto");
    let max_wait = if picked.is_some() { PICKED_MAX_WAIT } else { AUTO_MAX_WAIT };
    let lane = req.lane;
    let order: Vec<String> = match picked.clone() {
        Some(p) => vec![p],
        None => {
            let mut order: Vec<String> = list_providers(app)
                .into_iter()
                .filter(|p| p.enabled && p.configured)
                .map(|p| p.id)
                .collect();
            // 稳定排序，其余顺序不变
            order.sort_by_key(|p| turn_of(p, req.fresh || req.retry));
            order
        }
    };
    if order.is_empty() {
        return Err(AppError::msg("没有可用的翻译源，请在设置中启用"));
    }
    let http = crate::net::client(app, crate::net::Purpose::Translate);

    // 术语表：机翻类的源翻换好占位符的原文、翻完还原；AI 类的把用到的术语写进提示词
    let terms = glossary_terms(app, &settings, &to);
    let hits = glossary::find(&text, &terms);
    let glossary_fp = glossary::fingerprint(&terms, &hits);
    let masked = glossary::protect(&text, &hits);
    let hint = glossary::prompt_hint(&terms, &hits);

    let mut last_err: Option<AppError> = None;
    let mut failures = Vec::new();
    // 自动降级时，用户自己的源为什么没翻出来（密钥错、额度用完、密钥读不出来、等太久）：后面的免费源也失败的话，
    // 该告诉用户的是这个，不是最后一个免费源怎么了
    let mut own_err: Option<AppError> = None;
    let resting = |p: &str| paused(p, picked.is_none() || req.parallel, req.fresh || req.retry);
    let skip = if picked.is_none() { to_skip(&order, resting) } else { order.iter().map(|p| resting(p)).collect() };
    for (provider, skip) in order.into_iter().zip(skip) {
        let free = is_free(&provider);
        let asked = Instant::now();
        let key = cache_key(&text, from.as_deref(), &to, &provider, &glossary_fp);
        if !req.fresh {
            if let Some(mut hit) = state(app).translate.cache.lock().get(&key) {
                hit.cached = true;
                tracing::debug!(%provider, "翻译命中缓存");
                return Ok(hit);
            }
        }
        // 命中缓存照常使用；自动请求暂时跳过刚拒绝或连接失败的源，保留手动检测和重试。
        if let Some(reason) = skip {
            // 卡片上有重试按钮，提醒一句可以点；自动选源的这句会出现在没有按钮的地方，不提
            last_err.get_or_insert_with(|| AppError::msg(format!("{reason}，可手动重试")));
            if picked.is_none() {
                failures.push((provider, reason));
            }
            continue;
        }
        let turn = if free {
            throttle(app, &provider, lane.as_deref(), max_wait).await
        } else {
            Turn::Go
        };
        match turn {
            Turn::Go => {}
            Turn::Busy => {
                // 这个源刚发过请求、要等太久：跳过（不算失败、不降级）。前面的源真失败过就保留那个错误
                tracing::debug!(%provider, "免费源限流中，换下一个");
                last_err.get_or_insert_with(|| AppError::msg("请求太频繁，请稍后再试"));
                continue;
            }
            // 页面已经在等新的那次了，这个错误不会显示出来；别的源也不用再试
            Turn::Stale => return Err(AppError::msg("请求太频繁，请稍后再试")),
        }
        let ai = is_ai(&settings, &provider);
        let limit = if free {
            free_limit(&provider, &text, picked.is_some())
        } else {
            time_limit(false, writes_slowly(&settings, &provider), text.chars().count(), picked.is_some())
        };
        let send = match (&masked, ai) {
            (Some(m), false) => m.text.as_str(),
            _ => text.as_str(),
        };
        let ctx = Ctx {
            client: &http,
            text: send,
            from: from.as_deref(),
            to: &to,
        };
        let result = call(app, &settings, &provider, &ctx, &detected, if ai { &hint } else { "" }, limit).await;
        let result = match result {
            Ok(out) if !ai && !hits.is_empty() && !out.text.trim().is_empty() => {
                let restored = match &masked {
                    Some(m) => match glossary::restore(&out.text, m, &terms) {
                        Ok(t) => t,
                        Err(partial) => {
                            // 占位符被引擎翻掉 / 丢了：不带保护重翻一次，再把译文里原样留着的原词换掉；
                            // 重翻也不行就用这次的（残渣已经删掉了）
                            tracing::info!(%provider, "术语占位符被翻译源改坏了，不带保护重翻一次");
                            if free {
                                wait_slot(app, &provider).await;
                            }
                            let plain = Ctx { text: &text, ..ctx };
                            match call(app, &settings, &provider, &plain, &detected, "", limit).await {
                                Ok(o) if !o.text.trim().is_empty() => glossary::apply_after(&o.text, &terms),
                                _ => partial,
                            }
                        }
                    },
                    // 原文里本来就有像占位符的字样，没法保护：翻完把留着的原词换掉
                    None => glossary::apply_after(&out.text, &terms),
                };
                Ok(Output {
                    text: restored,
                    detected: out.detected,
                })
            }
            other => other,
        };
        // 只记源和用了多久，不记原文、译文：觉得慢的时候看日志就知道慢在哪个源上
        tracing::info!(
            %provider,
            ms = asked.elapsed().as_millis() as u64,
            chars = text.chars().count(),
            ok = matches!(&result, Ok(out) if !out.text.trim().is_empty()),
            "翻译完成"
        );
        note_outcome(&provider, matches!(&result, Ok(out) if !out.text.trim().is_empty()));
        match result {
            Ok(out) if !out.text.trim().is_empty() => {
                let value = TranslateResult {
                    text: out.text,
                    from: out.detected.unwrap_or(detected.clone()),
                    to: to.clone(),
                    provider: provider.clone(),
                    cached: false,
                };
                state(app).translate.cache.lock().put(key, value.clone());
                return Ok(value);
            }
            Ok(_) => {
                tracing::warn!(%provider, "翻译源返回空结果，换下一个");
                last_err = Some(AppError::msg("翻译结果为空"));
            }
            Err(err) => {
                // 日志里只记源和错误，不记原文（规格 00 §6.3）
                tracing::warn!(%provider, chars = text.chars().count(), "翻译失败，换下一个：{}", err.for_log());
                if should_bench(free, &err) {
                    bench(&provider, free, &err);
                }
                if picked.is_some() {
                    return Err(explain(&provider, free, err));
                }
                if free {
                    failures.push((provider.clone(), free_message(&provider, &err)));
                }
                let own = match &err {
                    AppError::Api { .. } | AppError::Setup(_) => true,
                    AppError::Network(msg) => msg == TOO_SLOW,
                    _ => false,
                };
                if !free && own && own_err.is_none() {
                    own_err = Some(explain(&provider, free, err));
                } else {
                    last_err = Some(err);
                }
            }
        }
    }
    Err(match (own_err, last_err) {
        (Some(err), _) => err,
        (None, _) if !failures.is_empty() => AppError::msg(free_failures(&failures)),
        (None, None | Some(AppError::Network(_) | AppError::Api { .. })) => {
            AppError::msg("内置翻译暂时不可用，请检查网络，或在设置中填写自己的翻译密钥")
        }
        (None, Some(err)) => err,
    })
}

/// 发请求用的密钥。存过却解不开（钥匙串授权被拒绝、换了电脑或用户）时直接说出来：
/// 当成没填的话，用户看到的是「未填写密钥」，而设置里明明写着已填好。
fn secret(app: &AppHandle, key: &str) -> AppResult<Option<String>> {
    let db = &state(app).db;
    if let Some(value) = secrets::get(db, key)? {
        return Ok(Some(value));
    }
    if db.with(|c| secrets::exists(c, key)).unwrap_or(false) {
        return Err(AppError::setup(
            "读不到存过的密钥：钥匙串授权被拒绝，或换了电脑 / 用户。请重试并在系统弹窗里点\"允许\"，或在设置里重新填写密钥",
        ));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(status: u16) -> AppError {
        AppError::Api {
            status,
            message: "密钥无效或没有权限".into(),
            detail: "Invalid token".into(),
        }
    }

    /// 免费源的 403、「返回错误」也要排到后面；用户自己的源密钥错了不能排后，不然改对了还要等五分钟
    #[test]
    fn free_providers_are_benched_on_any_refusal() {
        for err in [api(403), api(429), api(500), AppError::Network("有道翻译返回错误：50".into())] {
            assert!(should_bench(true, &err), "{err}");
        }
        assert!(!should_bench(false, &api(401)));
        assert!(!should_bench(false, &api(403)));
        assert!(should_bench(false, &api(429)));
        assert!(should_bench(false, &AppError::Network("请求超时".into())));
        assert!(should_bench(false, &AppError::Network(TOO_SLOW.into())));
        // 没发出去的（没有要翻译的内容之类）不关源的事
        assert!(!should_bench(true, &AppError::msg("翻译结果为空")));
        // 原文太长也不关源的事，短的还先用它
        assert!(!should_bench(true, &api(413)));
    }

    /// 几个源都在歇着时照样去试（不然网好了也一个请求都不发），还有能试的就只试能试的；
    /// 换了代理、唤醒之后以前的失败都不算
    #[test]
    fn automatic_requests_always_have_something_to_try() {
        let resting = |ids: &'static [&'static str]| move |p: &str| ids.contains(&p).then(|| format!("{p} 刚失败"));
        let skipped = |order: &[&str], ids| {
            let order: Vec<_> = order.iter().map(|p| p.to_string()).collect();
            to_skip(&order, resting(ids)).iter().map(Option::is_some).collect::<Vec<_>>()
        };
        let free = ["youdao", "bing", "google"];
        assert_eq!(skipped(&free, &[]), [false, false, false]);
        assert_eq!(skipped(&free, &["bing"]), [false, true, false]);
        assert_eq!(skipped(&free, &["youdao", "bing", "google"]), [false, false, false]);
        // 开着自己的源也一样：它从来不歇，但它翻不出来时要靠免费源顶上，不能把免费源全跳过
        let mixed = ["deepl", "youdao", "bing", "google"];
        assert_eq!(skipped(&mixed, &["youdao", "bing", "google"]), [false; 4]);
        assert_eq!(skipped(&mixed, &["bing"]), [false, false, true, false]);
        assert_eq!(skipped(&["deepl"], &[]), [false]);

        let entry = |err| Bench::new("bing", true, &err, Instant::now());
        assert!(entry(AppError::Network(TOO_SLOW.into())).paused(Instant::now()).is_some());
        assert!(entry(AppError::Network(TOO_SLOW.into())).paused(Instant::now() + Duration::from_secs(31)).is_none());
        assert!(entry(AppError::Network(providers::BING_USED_UP.into())).paused(Instant::now() + Duration::from_secs(31)).is_some());
    }

    /// 几个源一起连不上只说一遍；原因不一样才分行写
    #[test]
    fn the_same_failure_is_said_once() {
        let fail = |list: &[(&str, &str)]| free_failures(&list.iter().map(|(p, r)| (p.to_string(), r.to_string())).collect::<Vec<_>>());
        assert_eq!(fail(&[("youdao", UNREACHABLE), ("bing", UNREACHABLE), ("transmart", TRANSMART_GONE)]), "几个翻译源都连不上，请检查网络或代理");
        assert_eq!(fail(&[("youdao", "请求过多（429）"), ("google", "请求过多（429）")]), "几个翻译源都没翻出来：请求过多（429）");
        let mixed = fail(&[("youdao", UNREACHABLE), ("google", "请求过多（429）")]);
        assert_eq!(mixed.lines().count(), 2);
        assert!(!mixed.contains("手动重试"));
        // 只有一个源：带着名字说
        assert!(fail(&[("google", UNREACHABLE)]).contains(UNREACHABLE));
    }

    /// 点「重试」的那次仍然归它那张卡片管，能被后来的顶掉；设置里的「检测」、后端自己要的不归
    #[test]
    fn a_retry_still_belongs_to_its_card() {
        let request = |lane: Option<&str>, provider: Option<&str>| TranslateRequest {
            lane: lane.map(String::from),
            provider: provider.map(String::from),
            ..Default::default()
        };
        let card = Some(("translate".to_string(), "openai".to_string()));
        assert_eq!(card_of(&TranslateRequest { retry: true, ..request(Some("translate"), Some("openai")) }), card);
        assert_eq!(card_of(&TranslateRequest { fresh: true, ..request(Some("translate"), Some("openai")) }), None);
        assert_eq!(card_of(&request(None, Some("openai"))), None);
        assert_eq!(card_of(&request(Some("translate"), None)), None);
    }

    /// 保留明确的拒绝、限流、连接和格式错误，不把服务的原文带进免费源卡片。
    #[test]
    fn picked_provider_errors_are_short_and_do_not_blame_the_network() {
        let say = |free: bool, err: AppError| explain("test", free, err).to_string();
        let net = |t: &str| AppError::Network(t.into());
        // 「请求超时」现在只剩连上之后等不到回应这一种（连不上的归「无法连接服务器」），不再说成「连接超时」
        assert_eq!(say(true, net("请求超时")), TOO_SLOW);
        assert_eq!(say(true, net(TOO_SLOW)), TOO_SLOW);
        assert_eq!(say(true, net("无法连接服务器")), "连不上翻译服务，请检查网络或代理");
        assert_eq!(say(true, api(403)), "服务拒绝访问（403）");
        assert_eq!(say(true, api(429)), "请求过多（429）");
        assert_eq!(say(true, api(500)), "翻译服务返回错误（500）");
        assert_eq!(say(true, net("必应翻译返回格式异常")), "返回的内容认不出来");
        assert_eq!(say(true, net("必应翻译页面格式已变化")), "必应翻译页面格式已变化");
        assert_eq!(say(true, net("error decoding response body")), "返回的内容认不出来");
        assert_eq!(say(false, api(401)), "密钥无效或没有权限（401）：Invalid token");
        assert_eq!(say(false, net("请求超时")), TOO_SLOW);
        assert_eq!(say(false, net(TOO_SLOW)), TOO_SLOW);
        assert_eq!(say(false, net("error decoding response body")), "返回的内容认不出来");
        assert_eq!(say(false, net("error sending request")), "连不上");
        assert_eq!(say(false, net("builder error")), "接口地址或密钥的格式不对");
        assert_eq!(say(false, net("模型返回格式异常")), "模型返回格式异常");
        assert_eq!(say(false, AppError::msg("未填写 DeepL 密钥")), "未填写 DeepL 密钥");
    }

    /// 同一张卡片又来了新的，旧的马上停（连接也跟着断，不占着人家的模型）；别的卡片、别的窗口不受影响
    #[tokio::test]
    async fn a_new_request_drops_the_old_one_on_the_same_card() {
        struct Guard(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let latest = std::sync::Arc::new(Latest::default());
        // 一直回不来的请求，和「它被丢掉了没有」
        let stuck = |lane: &'static str, card: &'static str| {
            let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (latest, guard) = (latest.clone(), Guard(dropped.clone()));
            let task = tokio::spawn(async move {
                latest
                    .run(lane, card, async move {
                        let _connection = guard;
                        std::future::pending::<()>().await;
                    })
                    .await
            });
            (task, dropped)
        };
        let is_dropped = |d: &std::sync::Arc<std::sync::atomic::AtomicBool>| d.load(std::sync::atomic::Ordering::SeqCst);
        let (old, old_dropped) = stuck("translate", "openai");
        let (_other_card, other_card_dropped) = stuck("translate", "bing");
        let (_other_window, other_window_dropped) = stuck("ocr", "openai");
        tokio::task::yield_now().await;
        assert!(!is_dropped(&old_dropped));

        assert_eq!(latest.run("translate", "openai", async { 7 }).await, Some(7));
        assert_eq!(old.await.unwrap(), None);
        assert!(is_dropped(&old_dropped));
        assert!(!is_dropped(&other_card_dropped));
        assert!(!is_dropped(&other_window_dropped));

        // 做完了的不占地方
        latest.run("ocr", "bing", async {}).await;
        assert_eq!(latest.0.lock().len(), 3);
    }

    /// 免费源指定时给足多步请求的时间，后面还有源可换时少等一会儿。
    #[test]
    fn own_providers_get_time_to_finish_long_texts() {
        let secs = |free, writes, chars, picked| time_limit(free, writes, chars, picked).as_secs();
        assert_eq!(secs(true, false, 20_000, true), 10);
        assert_eq!(secs(true, false, 20_000, false), 5);
        // 必应是现写译文的，长的多等一会儿；再长它不收，不用再加
        let free = |provider, chars: usize, picked| free_limit(provider, &"字".repeat(chars), picked).as_secs();
        assert_eq!((free("bing", 10, true), free("bing", 1_000, true), free("bing", 5_000, true)), (10, 14, 30));
        assert_eq!((free("bing", 1_000, false), free("bing", 20_000, false)), (9, 25));
        assert_eq!((free("youdao", 5_000, true), free("youdao", 5_000, false)), (10, 5));
        // AI：一句话 20 秒，一千来字 40 秒，再长最多一分半
        assert_eq!(secs(false, true, 13, true), 20);
        assert_eq!(secs(false, true, 1_000, true), 40);
        assert_eq!(secs(false, true, 20_000, true), 90);
        assert_eq!(secs(false, true, 20_000, false), 40);
        // DeepL、百度这些
        assert_eq!(secs(false, false, 13, true), 15);
        assert_eq!(secs(false, false, 20_000, false), 35);
    }

    #[test]
    fn custom_ai_and_http_providers_count_as_slow() {
        let custom = |id: &str, kind: &str| crate::settings::CustomTranslator {
            id: id.into(),
            kind: kind.into(),
            ..Default::default()
        };
        let settings = TranslateSettings {
            custom: vec![custom("a", "ai"), custom("h", "http"), custom("x", "deeplx")],
            ..Default::default()
        };
        for (id, slow) in [("openai", true), ("a", true), ("h", true), ("x", false), ("deepl", false), ("bing", false)] {
            assert_eq!(writes_slowly(&settings, id), slow, "{id}");
        }
    }

    /// 列表只看密钥表里有没有：密文解不开的也算填过，而且全程不解密
    #[test]
    fn listing_fields_only_checks_what_is_stored() {
        let db = crate::storage::Db::open_in_memory().unwrap();
        let stored = db
            .with(|c| {
                c.execute(
                    "INSERT INTO secrets(key, cipher, updated_at) VALUES ('translate.baidu.appid', x'00', 0), ('deepl_api_key', x'00', 0)",
                    [],
                )?;
                secrets::stored(c)
            })
            .unwrap();
        let set = |id: &str| -> Vec<bool> {
            fields_of(&stored, id, more::builtin(id).unwrap().fields).iter().map(|f| f.set).collect()
        };
        assert_eq!(set("baidu"), [true, false]);
        assert_eq!(set("deepl"), [true]);
        assert_eq!(set("caiyun"), [false]);
    }

    /// 连着划三段：都排得上，隔够了再发；自动降级的不愿意等太久
    #[test]
    fn quick_selections_queue_instead_of_failing() {
        let mut slots = Slots::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let wait = |b: Option<(Instant, u64)>| b.map(|(s, _)| s.saturating_duration_since(t0).as_millis());
        assert_eq!(wait(slots.book("bing", None, at(0), PICKED_MAX_WAIT)), Some(0));
        assert_eq!(wait(slots.book("bing", None, at(400), PICKED_MAX_WAIT)), Some(1200));
        assert_eq!(wait(slots.book("bing", None, at(800), PICKED_MAX_WAIT)), Some(2400));
        // 别的源互不影响
        assert_eq!(wait(slots.book("google", None, at(800), PICKED_MAX_WAIT)), Some(800));
        // 下一个位置在 3600：自动降级的不等，也不占位
        assert!(slots.book("bing", None, at(900), AUTO_MAX_WAIT).is_none());
        assert_eq!(wait(slots.book("bing", None, at(900), PICKED_MAX_WAIT)), Some(3600));
    }

    /// 同一个窗口里还没轮到的旧请求被新的顶掉，不越排越长；别的窗口的不受影响
    #[test]
    fn a_newer_request_takes_over_the_waiting_one() {
        let mut slots = Slots::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut book = |lane: &str, ms: u64| slots.book("bing", Some(lane), at(ms), PICKED_MAX_WAIT).unwrap();
        let first = book("translate", 0);
        assert_eq!(first.0, at(0));
        let second = book("translate", 300);
        let third = book("translate", 700);
        assert_eq!(second.0, at(1200));
        assert_eq!(third.0, at(1200));
        let other = book("ocr", 700);
        assert_eq!(other.0, at(2400));
        assert!(!slots.still_wanted("bing", Some("translate"), second.1));
        assert!(slots.still_wanted("bing", Some("translate"), third.1));
        assert!(slots.still_wanted("bing", Some("ocr"), other.1));
        assert!(slots.still_wanted("bing", None, first.1));
        // 已经发出去的那次不会被"顶"：新的排在它后面
        let later = slots.book("bing", Some("translate"), at(1300), PICKED_MAX_WAIT).unwrap();
        assert_eq!(later.0, at(3600));
    }

    #[test]
    fn rate_limits_and_timeouts_bench_a_provider() {
        assert!(is_transient(&AppError::Network(
            "HTTP status client error (429 Too Many Requests) for url (...)".into()
        )));
        assert!(is_transient(&AppError::Network("请求超时".into())));
        assert!(!is_transient(&AppError::Network("必应翻译返回格式异常".into())));
        assert!(!is_transient(&AppError::msg("未填写 DeepL 密钥")));
        // AI 类服务回的状态码：限流要退避，密钥不对不用
        assert!(is_transient(&api(429)));
        assert!(!is_transient(&api(401)));
        assert!(!is_transient(&api(500)));

        assert!(!benched("test-provider"));
        bench("test-provider", true, &api(429));
        assert!(benched("test-provider"));
        // 自己的源刚超时过也往后挪，但还在歇着的免费源得排在它后面
        bench("test-own", false, &AppError::Network("请求超时".into()));
        let mut order = ["test-provider", "test-own", "other"].map(String::from);
        order.sort_by_key(|p| turn_of(p, false));
        assert_eq!(order, ["other", "test-own", "test-provider"]);
        // 点了重试的不管歇没歇
        let mut order = ["test-provider", "test-own", "other"].map(String::from);
        order.sort_by_key(|p| turn_of(p, true));
        assert_eq!(order, ["other", "test-provider", "test-own"]);
    }

    #[test]
    fn only_automatic_free_requests_pause_and_manual_success_restores_priority() {
        let id = "test-denied";
        bench(id, true, &api(403));
        let reason = paused(id, true, false).unwrap().to_string();
        assert!(reason.contains("403"));
        assert!(!reason.contains("Invalid token"));
        assert!(paused(id, false, false).is_none());
        assert!(paused(id, true, true).is_none());
        note_outcome(id, true);
        assert!(!benched(id));
        assert!(paused(id, true, false).is_none());

        let now = Instant::now();
        let unavailable = Bench::new("test", true, &AppError::Network("无法连接服务器".into()), now);
        assert!(unavailable.paused(now).is_some());
        assert!(unavailable.paused(now + Duration::from_secs(30)).is_none());
        assert!(Bench::new("test", true, &api(429), now).paused(now + BENCH_FOR).is_none());
        assert!(Bench::new("test", true, &api(413), now).paused(now).is_none());
        assert!(Bench::new("test", false, &api(429), now).paused(now).is_none());
    }

    #[test]
    fn public_translation_pages_report_real_failures_and_pause_automatic_calls() {
        let now = Instant::now();
        for (id, err, message) in [
            ("bing", api(403), "必应网页接口拒绝访问（403）"),
            ("transmart", AppError::Network("无法连接服务器".into()), "腾讯交互翻译连接失败"),
            ("bing", AppError::Network("必应翻译页面格式已变化".into()), "必应翻译页面格式已变化"),
            ("transmart", AppError::Network("腾讯翻译未接受这次请求".into()), "腾讯翻译未接受这次请求"),
        ] {
            let entry = Bench::new(id, true, &err, now);
            let paused = entry.paused(now + Duration::from_secs(31)).unwrap().to_string();
            assert!(paused.starts_with(message));
            assert!(entry.paused(now + BENCH_FOR).is_none());
            assert_eq!(explain(id, true, err).to_string(), message);
            assert_eq!(free_summary(id, message), crate::i18n::text(message));
        }
        assert_eq!(free_message("bing", &api(429)), "请求过多（429）");
        assert_eq!(free_message("transmart", &api(403)), "服务拒绝访问（403）");
    }

    #[test]
    fn switching_the_source_language_does_not_reuse_the_previous_result() {
        let key = |from| cache_key("gift", from, "zh", "bing", "");
        assert_ne!(key(Some("de")), key(Some("en")));
        assert_ne!(key(None), key(Some("en")));
    }
}
