//! 翻译源。**接口地址和签名逻辑全部收敛在这个文件**，失效时只改这里（规格 04 §6.1）。
//!
//! 内置免费源都是非官方接口，随时可能失效 —— 上层负责失败自动降级。
//!
//! | id | 说明 |
//! |---|---|
//! | bing | 必应翻译网页版接口，国内国外都能用。不收冒充浏览器的请求，一次最多 1000 字 |
//! | transmart | 腾讯交互翻译，旧用户仍可检测或使用 |
//! | youdao | 有道翻译网页版接口（先取一次密钥，返回内容是加密的） |
//! | google | Chrome 划词扩展用的 clients5 接口；不行再退到 gtx 客户端。国内直连不通 |
//! | deepl | 用户自填 API Key（Free 版 key 以 `:fx` 结尾） |
//! | openai | 任意 OpenAI 兼容接口（OpenAI / DeepSeek / 通义 / Kimi …） |

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};

pub struct Ctx<'a> {
    pub client: &'a reqwest::Client,
    pub text: &'a str,
    /// 内部语言码：zh / zh-TW / en / ja / ko / fr / de / es / ru / pt / it / ar / th / vi；None = 自动
    pub from: Option<&'a str>,
    pub to: &'a str,
}

pub struct Output {
    pub text: String,
    pub detected: Option<String>,
}

/// 免费的网页接口回了错误状态码：保留 403（拒绝）和 429（限流）的区别。
/// 回的内容不留：不是网页就是验证码，对用户没用
fn free_ok(resp: reqwest::Response) -> AppResult<reqwest::Response> {
    let status = resp.status();
    if status.is_client_error() || status.is_server_error() {
        return Err(free_status(status.as_u16()));
    }
    Ok(resp)
}

fn free_status(status: u16) -> AppError {
    AppError::Api {
        status,
        message: "翻译服务返回错误".into(),
        detail: String::new(),
    }
}

/// 自己填密钥的源回了错误状态码：和 AI 对话一样整理成一句人话加服务给的原文。
/// 以前统统算成「网络请求失败」，密钥填错的人会被引去查网络
pub(super) async fn own_ok(resp: reqwest::Response) -> AppResult<reqwest::Response> {
    let status = resp.status();
    if status.is_client_error() || status.is_server_error() {
        return Err(crate::ai::api_error(resp).await);
    }
    Ok(resp)
}

// ───────────────────────── 必应（网页版） ─────────────────────────
//
// 先 GET 翻译页拿 IG / IID / key / token（页面里的 params_AbusePreventionHelper，
// 有效期约 1 小时），再 POST ttranslatev3。原来 Edge 内置翻译用的
// edge.microsoft.com/translate/auth 已经下线（404）。
//
// 三件事不照做就用不了（都是 2026-12 实测）：
// - 报自己的名字（`BING_AGENT`）。请求头写成 Edge 浏览器的样子，必应回 403，令牌对不对它都不看；
// - 国内直连时，翻译页会跳到 cn.bing.com，译文也要向那边要。还往 www 提交的话被弹走一次，
//   POST 变成 GET，拿回来一个空的 200；
// - 一次最多 1000 个字符（UTF-16），多一个就回 400，所以长的要分段。

/// 给必应的两个请求用的名字。只有必应用：别家用全局那个一直好好的，有道还靠 Referer 和 cookie 认人，不去动它
const BING_AGENT: &str = concat!("DATO-OCR/", env!("CARGO_PKG_VERSION"));
/// 一段最多多长。必应收得下 1000，但它是现写译文的，1000 个汉字要 10 秒；切短一点、几段一起发，6 秒就好
const BING_PART: usize = 500;
/// 同时发几段。再多就像在刷接口了
const BING_AT_ONCE: usize = 3;
/// 一共最多翻多长，再长就请用户分段
pub(super) const BING_MAX: usize = 5000;
/// 次数用完了（见 `bing_post`）
pub(super) const BING_USED_UP: &str = "必应翻译的次数用完了，过一会儿再试";
/// 令牌不认了，或者页面换了地方：重新取一次页面
pub(super) const BING_STALE: &str = "必应翻译页面已失效";

/// 必应的两个站点。翻译页先开 `home`，最后落在哪个，译文就向哪个要
struct BingSites<'a> {
    home: &'a str,
    china: &'a str,
}

const BING_SITES: BingSites = BingSites { home: "https://www.bing.com", china: "https://cn.bing.com" };

/// 翻译页上取下来的东西
#[derive(Clone)]
struct BingPage {
    /// 页面最后落在哪个站点。国内直连和走代理不一样，中途开关代理也会变
    origin: String,
    ig: String,
    iid: String,
    key: String,
    token: String,
    fetched: Instant,
    ttl: Duration,
}

type BingCache = Mutex<Option<BingPage>>;

static BING: BingCache = Mutex::new(None);

fn bing_lang(code: &str) -> &str {
    match code {
        "zh" => "zh-Hans",
        "zh-TW" => "zh-Hant",
        other => other,
    }
}

fn between<'a>(html: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = html.find(start)? + start.len();
    let j = html[i..].find(end)? + i;
    Some(&html[i..j])
}

async fn bing_page(client: &reqwest::Client, sites: &BingSites<'_>, cache: &BingCache, force: bool) -> AppResult<BingPage> {
    if !force {
        if let Some(page) = cache.lock().as_ref().filter(|p| p.fetched.elapsed() < p.ttl) {
            return Ok(page.clone());
        }
    }
    let resp = client
        .get(format!("{}/translator", sites.home))
        .header(reqwest::header::USER_AGENT, BING_AGENT)
        .send()
        .await?;
    let resp = free_ok(resp)?;
    let bad = || AppError::Network("必应翻译页面格式已变化".into());
    let url = resp.url().clone();
    let origin = url.origin().ascii_serialization();
    // 只认必应自己的站点：酒店 Wi-Fi 的登录页之类会把请求带到别处，原文不能往那儿发
    let bing = url.scheme() == "https" && url.host_str().is_some_and(|h| h.ends_with(".bing.com"));
    if !bing && origin != sites.home && origin != sites.china {
        return Err(bad());
    }
    let html = resp.text().await?;
    let ig = between(&html, "IG:\"", "\"").ok_or_else(bad)?.to_string();
    let iid = between(&html, "data-iid=\"", "\"")
        .unwrap_or("translator.5028")
        .to_string();
    let params = between(&html, "params_AbusePreventionHelper = [", "]").ok_or_else(bad)?;
    let mut parts = params.split(',');
    let key = parts.next().ok_or_else(bad)?.trim().to_string();
    let token = parts
        .next()
        .ok_or_else(bad)?
        .trim()
        .trim_matches('"')
        .to_string();
    let ttl_ms: u64 = parts
        .next()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(3_600_000);
    let page = BingPage {
        origin,
        ig,
        iid,
        key,
        token,
        fetched: Instant::now(),
        // 提前 5 分钟换新
        ttl: Duration::from_millis(ttl_ms.saturating_sub(300_000)),
    };
    *cache.lock() = Some(page.clone());
    Ok(page)
}

pub async fn bing(ctx: &Ctx<'_>) -> AppResult<Output> {
    bing_at(ctx, &BING_SITES, &BING).await
}

async fn bing_at(ctx: &Ctx<'_>, sites: &BingSites<'_>, cache: &BingCache) -> AppResult<Output> {
    if ctx.text.encode_utf16().count() > BING_MAX {
        return Err(free_status(413));
    }
    let parts = split_long(ctx.text, BING_PART);
    // 令牌不认了、页面换了站点：重新取一次页面再发。只重来这一次，别的拒绝、限流都直接报告 ——
    // 以前不管什么错都重发，请求翻倍，最终还常被总超时掩盖
    for fresh in [false, true] {
        let page = bing_page(ctx.client, sites, cache, fresh).await?;
        if let Some(output) = bing_parts(ctx, sites, &page, &parts).await? {
            return Ok(output);
        }
    }
    Err(AppError::Network(BING_STALE.into()))
}

/// 各段一起发（最多同时 `BING_AT_ONCE` 段），按原来的顺序接回去。None = 要重新取页面
async fn bing_parts(ctx: &Ctx<'_>, sites: &BingSites<'_>, page: &BingPage, parts: &[Part<'_>]) -> AppResult<Option<Output>> {
    let mut requests = Vec::with_capacity(parts.len());
    for part in parts {
        requests.push(bing_post(ctx, sites, page, part.text));
    }
    let mut replies = futures_util::stream::iter(requests).buffered(BING_AT_ONCE);
    let mut whole = Output { text: String::new(), detected: None };
    for part in parts {
        let Some(reply) = replies.next().await else { break };
        let Some(reply) = reply? else { return Ok(None) };
        if parts.len() == 1 {
            return Ok(Some(reply));
        }
        whole.text.push_str(reply.text.trim());
        whole.text.push_str(match part.then {
            Joint::As(gap) => gap,
            // 中文、日文、泰文的句子之间不空格
            Joint::Sentence if matches!(ctx.to, "zh" | "zh-TW" | "ja" | "th") => "",
            Joint::Sentence => " ",
        });
        whole.detected = whole.detected.or(reply.detected);
    }
    Ok(Some(whole))
}

/// 提交一段。None = 令牌过期或者页面换了站点，要重新取页面
async fn bing_post(ctx: &Ctx<'_>, sites: &BingSites<'_>, page: &BingPage, text: &str) -> AppResult<Option<Output>> {
    // cn 站会把表单多解码一遍：加号没了，%41 变成 A（C++ 译成 C）。先替它多编码一层
    let text = if page.origin == sites.china {
        text.replace('%', "%25").replace('+', "%2B")
    } else {
        text.to_string()
    };
    let resp = ctx
        .client
        .post(format!("{}/ttranslatev3?isVertical=1&IG={}&IID={}", page.origin, page.ig, page.iid))
        .header(reqwest::header::USER_AGENT, BING_AGENT)
        .form(&[
            ("fromLang", ctx.from.map(bing_lang).unwrap_or("auto-detect")),
            ("to", bing_lang(ctx.to)),
            ("text", text.as_str()),
            ("token", page.token.as_str()),
            ("key", page.key.as_str()),
        ])
        .send()
        .await?;
    // 必应的 401 不是要登录：它自己的页面脚本把这个记成「超出翻译次数」
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AppError::Network(BING_USED_UP.into()));
    }
    let resp = free_ok(resp)?;
    // 取页面之后开关过代理，这个站点就不收了，把我们弹到另一个站点，拿回来的不是译文
    if resp.url().origin().ascii_serialization() != page.origin {
        return Ok(None);
    }
    match serde_json::from_str(&resp.text().await?) {
        Ok(body) => bing_output(&body),
        Err(_) => Ok(None),
    }
}

/// 切下来的一段，和它后面接什么
#[derive(Debug, PartialEq)]
struct Part<'a> {
    text: &'a str,
    then: Joint<'a>,
}

#[derive(Debug, PartialEq)]
enum Joint<'a> {
    /// 原样接上：换行、空行、下一行的缩进。截图翻译按行放回原位，一行都不能多、不能少
    As(&'a str),
    /// 同一行里两句话的交界
    Sentence,
}

/// 把长的原文切成每段不超过 `limit`（按 UTF-16 数，必应就是这么数的）。
/// 先找换行，再找句末，再找逗号和空格，都没有才硬切；怎么切都不会切开一个字、一个表情的代码。
/// `%` 和 `+` 按三个算：向 cn 站提交时要多编码一层
fn split_long(text: &str, limit: usize) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    // 每次都从有字的地方开头（原文进来之前也去过头尾的空白），切出来的就不会是空的
    let mut rest = text.trim_start();
    loop {
        let mut used = 0;
        let fits = rest.char_indices().find(|(_, c)| {
            used += if matches!(c, '%' | '+') { 3 } else { c.len_utf16() };
            used > limit
        });
        let Some((end, over)) = fits else {
            parts.push(Part { text: rest, then: Joint::As("") });
            return parts;
        };
        // 超出去的那个字正好是换行：这一行刚好装满
        let line = if over == '\n' { Some(end) } else { rest[..end].rfind('\n') };
        let cut = line.or_else(|| sentence_end(rest, end)).or_else(|| soft_break(&rest[..end]));
        let at = cut.unwrap_or(end);
        let head = rest[..at].trim_end();
        let tail = rest[at..].trim_start();
        let gap = &rest[head.len()..rest.len() - tail.len()];
        let then = if gap.contains('\n') || cut.is_none() { Joint::As(gap) } else { Joint::Sentence };
        parts.push(Part { text: head, then });
        if tail.is_empty() {
            return parts;
        }
        rest = tail;
    }
}

/// `text[..end]` 里最后一句话完在哪
fn sentence_end(text: &str, end: usize) -> Option<usize> {
    let mut found = None;
    let mut chars = text[..end].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let after = at + c.len_utf8();
        match c {
            '。' | '！' | '？' | '；' | '…' => found = Some(after),
            // 西文的句号后面要空一格才算，不然会切开 3.14、网址
            '.' | '!' | '?' | ';' if text[after..].starts_with(char::is_whitespace) => found = Some(after),
            // 引号、括号跟着前面那句走
            '”' | '’' | '」' | '』' | '）' | '"' | ')' if found == Some(at) => found = Some(after),
            _ => {}
        }
    }
    found
}

/// 最后一个逗号、顿号后面，或者空格那里
fn soft_break(text: &str) -> Option<usize> {
    let (at, c) = text.char_indices().rfind(|(_, c)| matches!(c, '，' | '、' | '：' | ',') || c.is_whitespace())?;
    Some(at + c.len_utf8())
}

/// 必应有时把错误写在成功响应里。仅 205 代表需要重新加载页面。
fn bing_output(body: &Value) -> AppResult<Option<Output>> {
    if let Some(status) = body["statusCode"]
        .as_u64()
        .or_else(|| body["statusCode"].as_str()?.parse().ok())
    {
        match status {
            205 => return Ok(None),
            401 => return Err(AppError::Network(BING_USED_UP.into())),
            400..=599 => return Err(free_status(status as u16)),
            _ => {}
        }
    }
    let item = &body[0];
    let text = item["translations"][0]["text"]
        .as_str()
        .ok_or_else(|| malformed("必应"))?;
    Ok(Some(Output {
        text: text.to_string(),
        detected: item["detectedLanguage"]["language"]
            .as_str()
            .map(normalize_detected),
    }))
}

/// 响应可能回显原文、译文或网页信息，日志只记录源和错误类型。
fn malformed(name: &str) -> AppError {
    AppError::Network(format!("{name}翻译返回格式异常"))
}

// ───────────────────────── 腾讯交互翻译（TranSmart） ─────────────────────────
//
// 浏览器插件用的公开接口，不需要密钥。必须给出源语言（用本地检测结果）。
// 按行拆成 text_list 发送，译文逐行对应，原文的换行结构得以保留。

pub async fn transmart(ctx: &Ctx<'_>, detected: &str) -> AppResult<Output> {
    let lines: Vec<&str> = ctx.text.split('\n').collect();
    let source = ctx.from.unwrap_or(detected);
    let body = json!({
        "header": {
            "fn": "auto_translation",
            "client_key": format!("browser-chrome-130.0-Windows_10-{}", uuid::Uuid::new_v4().simple()),
        },
        "type": "plain",
        "model_category": "normal",
        "source": { "lang": source, "text_list": lines },
        "target": { "lang": ctx.to },
    });
    let resp = ctx.client.post("https://transmart.qq.com/api/imt").json(&body).send().await?;
    let resp: Value = free_ok(resp)?.json().await?;
    transmart_output(&resp, &lines)
}

fn transmart_output(resp: &Value, lines: &[&str]) -> AppResult<Output> {
    match resp["header"]["ret_code"].as_str() {
        Some("succ") => {}
        Some(_) => return Err(AppError::Network("腾讯翻译未接受这次请求".into())),
        None => return Err(malformed("腾讯")),
    }
    // 不能把服务遗漏的行当成译文为空的成功响应，尤其是截图翻译会依靠行号放回原位。
    let parts = resp["auto_translation"]
        .as_array()
        .ok_or_else(|| malformed("腾讯"))?;
    let nonempty = lines.iter().filter(|s| !s.trim().is_empty()).count();
    let omitted_blanks = parts.len() == nonempty;
    if !omitted_blanks && parts.len() != lines.len() {
        return Err(malformed("腾讯"));
    }
    let mut parts = parts.iter();
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        if omitted_blanks && line.trim().is_empty() {
            out.push("");
            continue;
        }
        let text = parts.next().and_then(Value::as_str).ok_or_else(|| malformed("腾讯"))?;
        if !line.trim().is_empty() && text.trim().is_empty() {
            return Err(malformed("腾讯"));
        }
        out.push(text);
    }
    Ok(Output {
        text: out.join("\n"),
        detected: resp["src_lang"].as_str().map(normalize_detected),
    })
}

// ───────────────────────── 有道（网页版） ─────────────────────────
//
// 有道翻译网页（fanyi.youdao.com）用的接口：先 GET webtranslate/key 拿 secretKey / aesKey / aesIv，
// 翻译请求按 secretKey 签名（MD5），返回的是 URL 安全 base64 的 AES-128-CBC 密文，
// 密钥和 IV 分别是 aesKey、aesIv 的 MD5。密钥一般不变，缓存一小时，失败时刷新一次再试。

struct YoudaoKeys {
    secret: String,
    aes_key: [u8; 16],
    aes_iv: [u8; 16],
    fetched: Instant,
}

static YOUDAO: Mutex<Option<YoudaoKeys>> = Mutex::new(None);
const YOUDAO_KEY_TTL: Duration = Duration::from_secs(3600);
const YOUDAO_KEY_SIGN: &str = "asdjnjfenknafdfsdfsd";

pub(super) fn md5_hex(text: &str) -> String {
    use md5::{Digest, Md5};
    Md5::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn md5_bytes(text: &str) -> [u8; 16] {
    use md5::{Digest, Md5};
    Md5::digest(text.as_bytes()).into()
}

fn youdao_lang(code: &str) -> &str {
    match code {
        "zh" => "zh-CHS",
        "zh-TW" => "zh-CHT",
        other => other,
    }
}

/// 公共参数 + 按 `key` 算的签名
fn youdao_params(key: &str) -> Vec<(&'static str, String)> {
    let t = chrono::Utc::now().timestamp_millis().to_string();
    let sign = md5_hex(&format!(
        "client=fanyideskweb&mysticTime={t}&product=webfanyi&key={key}"
    ));
    vec![
        ("sign", sign),
        ("client", "fanyideskweb".into()),
        ("product", "webfanyi".into()),
        ("appVersion", "1.0.0".into()),
        ("vendor", "web".into()),
        ("pointParam", "client,mysticTime,product".into()),
        ("mysticTime", t),
        ("keyfrom", "fanyi.web".into()),
    ]
}

fn youdao_request(builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    // 不带 Referer 和这个 cookie 时接口会拒绝
    let user = format!(
        "OUTFOX_SEARCH_USER_ID={}@10.110.96.157",
        -(i64::from(uuid::Uuid::new_v4().as_fields().0 % 1_000_000_000))
    );
    builder
        .header("Referer", "https://fanyi.youdao.com/")
        .header("Origin", "https://fanyi.youdao.com")
        .header("Cookie", user)
}

async fn youdao_keys(
    client: &reqwest::Client,
    force: bool,
) -> AppResult<(String, [u8; 16], [u8; 16])> {
    if !force {
        if let Some(k) = YOUDAO.lock().as_ref() {
            if k.fetched.elapsed() < YOUDAO_KEY_TTL {
                return Ok((k.secret.clone(), k.aes_key, k.aes_iv));
            }
        }
    }
    let mut query = youdao_params(YOUDAO_KEY_SIGN);
    query.push(("keyid", "webfanyi-key-getter".into()));
    let resp = youdao_request(client.get("https://dict.youdao.com/webtranslate/key"))
        .query(&query)
        .send()
        .await?;
    let resp: Value = free_ok(resp)?
        .json()
        .await?;
    let data = &resp["data"];
    let (Some(secret), Some(key), Some(iv)) = (
        data["secretKey"].as_str(),
        data["aesKey"].as_str(),
        data["aesIv"].as_str(),
    ) else {
        return Err(AppError::Network("有道翻译密钥接口格式已变化".into()));
    };
    let keys = (secret.to_string(), md5_bytes(key), md5_bytes(iv));
    *YOUDAO.lock() = Some(YoudaoKeys {
        secret: keys.0.clone(),
        aes_key: keys.1,
        aes_iv: keys.2,
        fetched: Instant::now(),
    });
    Ok(keys)
}

fn youdao_decrypt(body: &str, key: &[u8; 16], iv: &[u8; 16]) -> AppResult<Value> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    use base64::Engine as _;
    let bad = || AppError::Network("有道翻译返回内容无法解密".into());
    let mut raw = base64::engine::general_purpose::URL_SAFE
        .decode(body.trim())
        .map_err(|_| bad())?;
    let plain = cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut raw)
        .map_err(|_| bad())?;
    serde_json::from_slice(plain).map_err(|_| bad())
}

/// 有道的结果：每段一个数组，段里每句一个 `tgt`；段尾的换行在 tgt 里，统一去掉再按段换行拼回去。
fn youdao_text(resp: &Value) -> Option<String> {
    let paragraphs = resp["translateResult"].as_array()?;
    let text = paragraphs
        .iter()
        .map(|p| {
            p.as_array()
                .map(|sentences| {
                    sentences
                        .iter()
                        .filter_map(|s| s["tgt"].as_str())
                        .collect::<String>()
                })
                .unwrap_or_default()
                .trim_end_matches(['\r', '\n'])
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(text)
}

pub async fn youdao(ctx: &Ctx<'_>) -> AppResult<Output> {
    for attempt in 0..2 {
        let (secret, key, iv) = youdao_keys(ctx.client, attempt > 0).await?;
        let mut form = youdao_params(&secret);
        form.extend([
            ("i", ctx.text.to_string()),
            (
                "from",
                ctx.from.map(youdao_lang).unwrap_or("auto").to_string(),
            ),
            ("to", youdao_lang(ctx.to).to_string()),
            ("useTerm", "false".into()),
            ("dictResult", "false".into()),
            ("keyid", "webfanyi".into()),
        ]);
        let resp = youdao_request(ctx.client.post("https://dict.youdao.com/webtranslate"))
            .form(&form)
            .send()
            .await?;
        let body = free_ok(resp)?.text().await?;
        let resp = match youdao_decrypt(&body, &key, &iv) {
            Ok(v) => v,
            // 密钥换了：刷新一次再试
            Err(_) if attempt == 0 => continue,
            Err(err) => return Err(err),
        };
        if resp["code"].as_i64() != Some(0) {
            if attempt == 0 {
                continue;
            }
            return Err(AppError::Network(format!(
                "有道翻译返回错误：{}",
                resp["code"]
            )));
        }
        let text = youdao_text(&resp).ok_or_else(|| malformed("有道"))?;
        // type 形如 "en2zh-CHS"
        let detected = resp["type"]
            .as_str()
            .and_then(|t| t.split('2').next())
            .map(normalize_detected);
        return Ok(Output { text, detected });
    }
    Err(AppError::Network("有道翻译不可用".into()))
}

// ───────────────────────── Google (gtx) ─────────────────────────

fn google_lang(code: &str) -> &str {
    match code {
        "zh" => "zh-CN",
        other => other,
    }
}

// 优先用 Chrome 划词扩展的接口：老的 gtx 客户端对很多代理出口 IP 直接回 429（实测 2026-10），
// 这个接口同一出口仍正常。它不行再退回 gtx。

pub async fn google(ctx: &Ctx<'_>) -> AppResult<Output> {
    google_at(ctx, "https://clients5.google.com", "https://translate.googleapis.com").await
}

/// 前一个被限流也要试后一个：两边各算各的次数，常常一个不行另一个还能用
async fn google_at(ctx: &Ctx<'_>, dict: &str, gtx: &str) -> AppResult<Output> {
    match google_dict(ctx, dict).await {
        Ok(out) if !out.text.trim().is_empty() => Ok(out),
        Ok(_) => google_gtx(ctx, gtx).await,
        Err(first) => {
            tracing::debug!("谷歌 clients5 接口失败，改用 gtx：{first}");
            // 两个都不行，说头一个的原因：后一个本来就常年限流，它的状态码说明不了什么
            google_gtx(ctx, gtx).await.map_err(|_| first)
        }
    }
}

async fn google_dict(ctx: &Ctx<'_>, base: &str) -> AppResult<Output> {
    let url = format!(
        "{base}/translate_a/t?client=dict-chrome-ex&sl={}&tl={}",
        ctx.from.map(google_lang).unwrap_or("auto"),
        google_lang(ctx.to)
    );
    let resp = ctx.client.post(url).form(&[("q", ctx.text)]).send().await?;
    let resp: Value = free_ok(resp)?.json().await?;
    // 自动检测时是 [["译文","en"]]，指定源语言时是 ["译文"]
    let first = &resp[0];
    let (text, detected) = match first.as_array() {
        Some(pair) => (
            pair.first().and_then(Value::as_str),
            pair.get(1).and_then(Value::as_str),
        ),
        None => (first.as_str(), None),
    };
    let text = text.ok_or_else(|| malformed("谷歌"))?;
    Ok(Output {
        text: text.to_string(),
        detected: detected.map(normalize_detected),
    })
}

async fn google_gtx(ctx: &Ctx<'_>, base: &str) -> AppResult<Output> {
    let url = format!(
        "{base}/translate_a/single?client=gtx&dt=t&sl={}&tl={}",
        ctx.from.map(google_lang).unwrap_or("auto"),
        google_lang(ctx.to)
    );
    let resp = ctx.client.post(url).form(&[("q", ctx.text)]).send().await?;
    let resp: Value = free_ok(resp)?.json().await?;
    let segments = resp[0]
        .as_array()
        .ok_or_else(|| AppError::Network("谷歌翻译返回格式异常".into()))?;
    let text: String = segments.iter().filter_map(|s| s[0].as_str()).collect();
    Ok(Output {
        text,
        detected: resp[2].as_str().map(normalize_detected),
    })
}

// ───────────────────────── DeepL ─────────────────────────

fn deepl_lang(code: &str) -> String {
    match code {
        "zh" | "zh-TW" => "ZH".into(),
        "en" => "EN".into(),
        "pt" => "PT-PT".into(),
        other => other.to_uppercase(),
    }
}

pub async fn deepl(ctx: &Ctx<'_>, key: &str) -> AppResult<Output> {
    let host = if key.ends_with(":fx") {
        "https://api-free.deepl.com"
    } else {
        "https://api.deepl.com"
    };
    let mut body = json!({ "text": [ctx.text], "target_lang": deepl_lang(ctx.to) });
    if let Some(from) = ctx.from {
        let src = deepl_lang(from);
        body["source_lang"] = json!(src.split('-').next().unwrap_or(&src));
    }
    let resp = ctx
        .client
        .post(format!("{host}/v2/translate"))
        .header("Authorization", format!("DeepL-Auth-Key {key}"))
        .json(&body)
        .send()
        .await?;
    let resp: Value = match own_ok(resp).await {
        Ok(r) => r.json().await?,
        // DeepL 自己定的状态码：这个月的字数用完了
        Err(AppError::Api { status: 456, detail, .. }) => {
            return Err(AppError::Api {
                status: 456,
                message: "请求太频繁或额度用完了".into(),
                detail,
            })
        }
        Err(err) => return Err(err),
    };
    let t = &resp["translations"][0];
    Ok(Output {
        text: t["text"].as_str().unwrap_or_default().to_string(),
        detected: t["detected_source_language"]
            .as_str()
            .map(normalize_detected),
    })
}

// ───────────────────────── OpenAI 兼容 ─────────────────────────

fn language_name(code: &str) -> &str {
    match code {
        "zh" => "Simplified Chinese",
        "zh-TW" => "Traditional Chinese",
        "en" => "English",
        "ja" => "Japanese",
        "ko" => "Korean",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        "ru" => "Russian",
        "pt" => "Portuguese",
        "it" => "Italian",
        "ar" => "Arabic",
        "th" => "Thai",
        "vi" => "Vietnamese",
        other => other,
    }
}

/// `prompt`：用户自己添加的 AI 翻译可以写自己的提示词（`{to}` `{from}` 换成语言的英文名）；空 = 用内置的。
/// `key` 为空就不带鉴权头（本机跑的模型服务不要密钥）。
/// `glossary`：这段原文用到的术语（见 `glossary::prompt_hint`），接在提示词后面；没有就是空的。
pub async fn openai(
    ctx: &Ctx<'_>,
    base_url: &str,
    model: &str,
    key: &str,
    prompt: &str,
    glossary: &str,
) -> AppResult<Output> {
    let mut system = if prompt.trim().is_empty() {
        format!(
            "You are a translation engine. Translate the user's text into {}.\n\
             Output ONLY the translation, no explanations, no quotes, no markdown.\n\
             Preserve the original line breaks and paragraph structure.\n\
             If the text is already in {}, translate it into English instead.",
            language_name(ctx.to),
            language_name(ctx.to)
        )
    } else {
        prompt.replace("{to}", language_name(ctx.to)).replace(
            "{from}",
            ctx.from.map_or("the source language", language_name),
        )
    };
    // 用户自己写的提示词也接上：术语表对所有翻译源都生效
    system.push_str(glossary);
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut request = ctx.client.post(url);
    if !key.is_empty() {
        request = request.bearer_auth(key);
    }
    let resp = request
        .json(&json!({
            "model": model,
            "temperature": 0.2,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": ctx.text }
            ]
        }))
        .send()
        .await?;
    let resp: Value = own_ok(resp).await?.json().await?;
    // 有的聚合服务出错时也回 200，错误写在内容里
    if let Some(error) = resp.get("error").filter(|e| e.is_object()) {
        return Err(crate::ai::stream_error(error));
    }
    let text = resp["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| AppError::Network("模型返回格式异常".into()))?;
    Ok(Output {
        text: text.trim().to_string(),
        detected: None,
    })
}

/// 各家返回的检测语言码 → 内部语言码。
pub(super) fn normalize_detected(code: &str) -> String {
    let lower = code.to_ascii_lowercase();
    match lower.as_str() {
        "zh-hans" | "zh-cn" | "zh-chs" | "zh" => "zh".into(),
        "zh-hant" | "zh-tw" | "zh-hk" | "zh-cht" => "zh-TW".into(),
        other => other.split('-').next().unwrap_or(other).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::SeqCst};
    use std::sync::Arc;

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};

    /// 照着真的必应做的假服务器：同一个端口，127.0.0.1 当 www，localhost 当 cn。译文就是原文
    #[derive(Default)]
    struct FakeBing {
        port: AtomicU16,
        /// 国内直连：www 的什么请求都弹到 cn
        china: AtomicBool,
        /// 令牌过期
        expired: AtomicBool,
        pages: AtomicUsize,
        posts: AtomicUsize,
        running: AtomicUsize,
        most: AtomicUsize,
        agents: Mutex<Vec<String>>,
        longest: AtomicUsize,
    }

    async fn fake_bing(State(site): State<Arc<FakeBing>>, headers: HeaderMap, uri: axum::http::Uri, body: Bytes) -> Response {
        let get = |name| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        site.agents.lock().push(get("user-agent"));
        if get("user-agent").contains("Edg/") {
            return StatusCode::FORBIDDEN.into_response();
        }
        let port = site.port.load(SeqCst);
        let on_china = get("host").starts_with("localhost");
        if site.china.load(SeqCst) && !on_china {
            return (StatusCode::FOUND, [(header::LOCATION, format!("http://localhost:{port}{uri}"))]).into_response();
        }
        if uri.path() == "/translator" {
            site.pages.fetch_add(1, SeqCst);
            site.expired.store(false, SeqCst);
            return r#"IG:"abc", data-iid="translator.1" params_AbusePreventionHelper = [17,"tok",3600000]"#.into_response();
        }
        // 弹过来的 POST 已经变成 GET：空的 200
        if body.is_empty() {
            return StatusCode::OK.into_response();
        }
        site.posts.fetch_add(1, SeqCst);
        if site.expired.load(SeqCst) {
            return r#"{"statusCode":205}"#.into_response();
        }
        let form = |bytes: &[u8]| url::form_urlencoded::parse(bytes).into_owned().find(|(k, _)| k == "text").unwrap().1;
        let mut text = form(&body);
        if on_china {
            // 真的 cn 站就是这样：解码两遍
            text = form(format!("text={text}").as_bytes());
        }
        let units = text.encode_utf16().count();
        if units > 1000 {
            return r#"{"statusCode":400}"#.into_response();
        }
        site.longest.fetch_max(units, SeqCst);
        site.most.fetch_max(site.running.fetch_add(1, SeqCst) + 1, SeqCst);
        // 后面的段先回来，顺序也不能乱
        tokio::time::sleep(Duration::from_millis(60_u64.saturating_sub(site.posts.load(SeqCst) as u64 * 10))).await;
        site.running.fetch_sub(1, SeqCst);
        json!([{"translations":[{"text":text}],"detectedLanguage":{"language":"en"}}]).to_string().into_response()
    }

    fn ask<'a>(client: &'a reqwest::Client, text: &'a str) -> Ctx<'a> {
        Ctx { client, text, from: None, to: "en" }
    }

    async fn serve_bing() -> (Arc<FakeBing>, reqwest::Client, String, String) {
        let site = Arc::new(FakeBing::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        site.port.store(port, SeqCst);
        let app = axum::Router::new().fallback(fake_bing).with_state(site.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        // 和应用里一样，带着全局那个冒充 Edge 的名字：必应的请求要自己换掉它
        let client = reqwest::Client::builder().no_proxy().user_agent(crate::net::USER_AGENT).build().unwrap();
        (site, client, format!("http://127.0.0.1:{port}"), format!("http://localhost:{port}"))
    }

    #[tokio::test]
    async fn bing_gives_its_own_name_and_renews_an_expired_page_once() {
        let (site, client, home, china) = serve_bing().await;
        let (sites, cache) = (BingSites { home: &home, china: &china }, BingCache::default());
        // www 站的加号、百分号原样到
        assert_eq!(bing_at(&ask(&client, "C++ 100% %41 &="), &sites, &cache).await.unwrap().text, "C++ 100% %41 &=");
        assert_eq!(bing_at(&ask(&client, "again"), &sites, &cache).await.unwrap().detected.as_deref(), Some("en"));
        assert_eq!((site.pages.load(SeqCst), site.posts.load(SeqCst)), (1, 2));
        site.expired.store(true, SeqCst);
        assert_eq!(bing_at(&ask(&client, "later"), &sites, &cache).await.unwrap().text, "later");
        assert_eq!((site.pages.load(SeqCst), site.posts.load(SeqCst)), (2, 4));
        assert!(site.agents.lock().iter().all(|a| a.starts_with("DATO-OCR/")), "{:?}", site.agents.lock());
    }

    #[tokio::test]
    async fn bing_asks_the_site_its_page_came_from() {
        let (site, client, home, china) = serve_bing().await;
        let (sites, cache) = (BingSites { home: &home, china: &china }, BingCache::default());
        assert_eq!(bing_at(&ask(&client, "before"), &sites, &cache).await.unwrap().text, "before");
        assert_eq!(cache.lock().as_ref().unwrap().origin, home);
        // 关掉代理：www 开始把人弹到 cn，手上的页面作废，换成 cn 的；加号、百分号、表情都不走样
        site.china.store(true, SeqCst);
        let tricky = "I love C++ and 1+1=2, value %41, 100% 😀";
        assert_eq!(bing_at(&ask(&client, tricky), &sites, &cache).await.unwrap().text, tricky);
        assert_eq!(cache.lock().as_ref().unwrap().origin, china);
        assert_eq!(site.pages.load(SeqCst), 2);
        // 被带到别人的网页上去了（公共 Wi-Fi 的登录页）：原文不发过去
        let lost = BingSites { home: &home, china: "http://127.0.0.1:1" };
        let posts = site.posts.load(SeqCst);
        let err = bing_at(&ask(&client, "hello"), &lost, &BingCache::default()).await.err().unwrap();
        assert!(matches!(err, AppError::Network(m) if m == "必应翻译页面格式已变化"));
        assert_eq!(site.posts.load(SeqCst), posts);
    }

    #[tokio::test]
    async fn bing_sends_long_texts_in_parts_and_keeps_every_line() {
        let (site, client, home, china) = serve_bing().await;
        let (sites, cache) = (BingSites { home: &home, china: &china }, BingCache::default());
        let lines: Vec<String> = (1..=110).map(|i| format!("{}Line {i} is short and simple.{}", if i % 7 == 0 { "  " } else { "" }, if i % 10 == 0 { "\n" } else { "" })).collect();
        let text = lines.join("\n");
        let text = text.trim();
        assert!((1500..BING_MAX).contains(&text.encode_utf16().count()));
        assert_eq!(bing_at(&ask(&client, text), &sites, &cache).await.unwrap().text, text);
        assert!(site.posts.load(SeqCst) >= 6);
        assert!(site.longest.load(SeqCst) <= BING_PART);
        assert_eq!(site.most.load(SeqCst), BING_AT_ONCE);
        // 太长：一个请求都不发，直接说
        let posts = site.posts.load(SeqCst);
        let long = "字".repeat(BING_MAX + 1);
        assert!(matches!(bing_at(&ask(&client, &long), &sites, &cache).await, Err(AppError::Api { status: 413, .. })));
        assert_eq!(site.posts.load(SeqCst), posts);
    }

    #[test]
    fn long_texts_split_at_natural_places() {
        let back = |parts: &[Part<'_>]| -> String {
            parts.iter().map(|p| format!("{}{}", p.text, match p.then { Joint::As(gap) => gap, Joint::Sentence => "" })).collect()
        };
        let text = |parts: &[Part<'_>]| parts.iter().map(|p| p.text.to_string()).collect::<Vec<_>>();
        // 不长的原样一段
        assert_eq!(split_long("第一行\n\n第二行", 500), [Part { text: "第一行\n\n第二行", then: Joint::As("") }]);
        // 换行优先，空行和缩进跟着换行走；正好装满一行也切在换行上
        let parts = split_long("aaaa. bb\n\n  cccc dd\r\neeeeeeee", 8);
        assert_eq!(text(&parts), ["aaaa. bb", "cccc dd", "eeeeeeee"]);
        assert_eq!((&parts[0].then, &parts[1].then), (&Joint::As("\n\n  "), &Joint::As("\r\n")));
        // 句末：小数点、网址不算；引号跟着前一句
        assert_eq!(text(&split_long("Pi is 3.14. Next one.", 15)), ["Pi is 3.14.", "Next one."]);
        assert_eq!(text(&split_long("他说“好。”然后走了，再没回来", 8)), ["他说“好。”", "然后走了，", "再没回来"]);
        // 一个能切的地方都没有：硬切，但不切开表情，也不多出空格
        for (raw, limit) in [("😀".repeat(40), 7), ("字".repeat(40), 9), ("https://".to_string() + &"a%b".repeat(30), 11)] {
            let parts = split_long(&raw, limit);
            assert!(parts.len() > 3 && back(&parts) == raw);
            assert!(parts.iter().all(|p| p.text.encode_utf16().count() <= limit));
        }
        // 加号、百分号按三个算：cn 站要多编码一层
        assert_eq!(split_long("%%%%", 6).len(), 2);
        // 行数怎么切都不变
        let many = (0..300).map(|i| if i % 5 == 0 { String::new() } else { format!("第 {i} 行，内容不长。") }).collect::<Vec<_>>().join("\n");
        for limit in [20, 33, 100, 500] {
            assert_eq!(back(&split_long(&many, limit)), many.trim_start());
        }
    }

    #[test]
    fn bing_401_means_the_quota_is_gone() {
        for body in [json!({"statusCode":401}), json!({"statusCode":"401"})] {
            assert!(matches!(bing_output(&body), Err(AppError::Network(m)) if m == BING_USED_UP));
        }
    }

    /// 谷歌头一个接口被限流、拒绝时还有第二个；两个都不行才报，报的是头一个的状态码
    #[tokio::test]
    async fn google_falls_back_when_the_first_endpoint_refuses() {
        async fn reply(State(second): State<Arc<AtomicU16>>, uri: axum::http::Uri) -> Response {
            if uri.path().ends_with("/t") {
                return StatusCode::FORBIDDEN.into_response();
            }
            let code = StatusCode::from_u16(second.load(SeqCst)).unwrap();
            (code, json!([[["你好", "hello"]], null, "en"]).to_string()).into_response()
        }
        let second = Arc::new(AtomicU16::new(200));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(reply).with_state(second.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let ctx = Ctx { client: &client, text: "hello", from: None, to: "zh" };
        let out = google_at(&ctx, &base, &base).await.unwrap();
        assert_eq!((out.text.as_str(), out.detected.as_deref()), ("你好", Some("en")));
        second.store(429, SeqCst);
        assert!(matches!(google_at(&ctx, &base, &base).await, Err(AppError::Api { status: 403, .. })));
    }

    #[test]
    fn bing_reports_refusal_instead_of_retrying_every_error() {
        let translated = json!([{
            "translations": [{"text":"你好"}],
            "detectedLanguage": {"language":"en"}
        }]);
        let out = bing_output(&translated).unwrap().unwrap();
        assert_eq!(out.text, "你好");
        assert_eq!(out.detected.as_deref(), Some("en"));
        assert!(bing_output(&json!({"statusCode":205})).unwrap().is_none());
        assert!(matches!(
            bing_output(&json!({"statusCode":"403"})),
            Err(AppError::Api { status: 403, .. })
        ));
        assert!(matches!(
            bing_output(&json!({"statusCode":429})),
            Err(AppError::Api { status: 429, .. })
        ));
        assert!(bing_output(&json!({"message":"unrecognized"})).is_err());
    }

    #[test]
    fn transmart_restores_blank_lines_but_rejects_missing_text() {
        let translate = |parts: Value| {
            transmart_output(
                &json!({"header":{"ret_code":"succ"},"auto_translation":parts,"src_lang":"zh-CN"}),
                &["第一段", "", "第二段"],
            )
        };
        for parts in [json!(["one", "", "two"]), json!(["one", "two"])] {
            let out = translate(parts).unwrap();
            assert_eq!(out.text, "one\n\ntwo");
            assert_eq!(out.detected.as_deref(), Some("zh"));
        }
        for parts in [json!(["one"]), json!(["one", null]), json!(["one", "", ""])] {
            assert!(translate(parts).is_err());
        }
    }

    /// 真的联网，把免费源挨个试一遍：`cargo test --lib --locked free_providers_live -- --ignored --nocapture`。
    /// 只提交固定样例，不读本机设置、密钥或翻译记录。腾讯交互翻译的服务器早就连不上了，不算在里面。
    #[tokio::test]
    #[ignore]
    async fn free_providers_live() {
        let client = reqwest::Client::builder()
            .user_agent(crate::net::USER_AGENT)
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let cjk = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
        let kana = |c: char| ('\u{3040}'..='\u{30ff}').contains(&c);
        let numbered = |n: usize| (1..=n).map(|i| format!("Line {i} is short and simple.")).collect::<Vec<_>>().join("\n");
        // 名字、原文、从哪种、到哪种、译文该有的样子（行数另外比）
        type Check<'a> = &'a dyn Fn(&str) -> bool;
        let zh: Check = &|t| t.chars().any(cjk);
        let en: Check = &|t| t.chars().any(|c| c.is_ascii_alphabetic()) && !t.chars().any(cjk);
        let ja: Check = &|t| t.chars().any(kana);
        // 有道会把 C++ 写成小写，那是它的译法；这里看的是加号、百分号、表情有没有在路上丢
        let marks: Check = &|t| ["c++", "%41", "100%", "😀"].iter().all(|m| t.to_lowercase().contains(m));
        let cases: [(&str, String, Option<&str>, &str, Check); 10] = [
            ("英译中", "Hello, world.".into(), Some("en"), "zh", zh),
            ("中译英", "今天天气不错".into(), Some("zh"), "en", en),
            ("日译中", "今日は良い天気ですね。".into(), Some("ja"), "zh", zh),
            ("中译日", "今天天气不错，我们去散步吧。".into(), Some("zh"), "ja", ja),
            ("英译日", "Good morning, everyone.".into(), None, "ja", ja),
            ("日译英", "今日は良い天気ですね。".into(), None, "en", en),
            ("多行", "Hello world\n\nGood morning\nHow are you?".into(), None, "zh", zh),
            ("特殊字符", "I love C++ and 1+1=2, value %41, 100% sure 😀".into(), None, "zh", marks),
            ("一千多字", numbered(40), None, "zh", zh),
            ("四千多字", numbered(150), None, "zh", zh),
        ];
        let mut failed = vec![];
        for name in ["bing", "youdao", "google"] {
            for (case, text, from, to, right) in &cases {
                let ctx = Ctx { client: &client, text, from: *from, to };
                let start = Instant::now();
                let result = match name {
                    "bing" => bing(&ctx).await,
                    "youdao" => youdao(&ctx).await,
                    _ => google(&ctx).await,
                };
                let elapsed = start.elapsed();
                let lines = |t: &str| t.trim().split('\n').count();
                let verdict = match result {
                    Ok(out) if !right(&out.text) => format!("译得不对：{:?}", out.text.chars().take(60).collect::<String>()),
                    Ok(out) if lines(&out.text) != lines(text) => format!("行数不对：{} 变成 {}", lines(text), lines(&out.text)),
                    Ok(_) => "ok".into(),
                    Err(err) => err.for_log(),
                };
                println!("{name} {case}（{} 字）{elapsed:?} {verdict}", text.encode_utf16().count());
                if verdict != "ok" {
                    failed.push(format!("{name} {case}"));
                }
                tokio::time::sleep(Duration::from_millis(1300)).await;
            }
        }
        let long = "字".repeat(BING_MAX + 1);
        let too_long = bing(&Ctx { client: &client, text: &long, from: None, to: "en" }).await;
        assert!(matches!(too_long, Err(AppError::Api { status: 413, .. })));
        assert!(failed.is_empty(), "{failed:?}");
    }

    /// 真的联网请求有道：`cargo test youdao_live -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn youdao_live() {
        let client = reqwest::Client::new();
        for (text, from, to) in [
            ("今天天气不错\n第二行文字。", None, "en"),
            ("Hello world", Some("en"), "ja"),
            ("Bonjour le monde", None, "zh-TW"),
        ] {
            let out = youdao(&Ctx {
                client: &client,
                text,
                from,
                to,
            })
            .await
            .unwrap();
            println!("{text:?} -> {:?} ({:?})", out.text, out.detected);
            assert!(!out.text.trim().is_empty());
        }
    }
}
