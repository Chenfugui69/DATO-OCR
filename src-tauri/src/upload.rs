//! 截图上传到用户自己配置的图床（Lsky、兰空、sm.ms、Chevereto、自建服务……），拿回链接写进剪贴板。
//!
//! 只做一种通用的自定义 HTTP 上传：POST multipart，文件放在 `file_field` 字段里，另外可以带几个表单字段和请求头，
//! 从返回的 JSON 里按点号路径（`data.links.url`）取链接。各家图床的差别只在这几样上，预设在前端填好字段。
//!
//! 安全上：
//! - 令牌不进 settings.json，存在密钥表（平台加密）里，请求头 / 表单里用 `{token}` 引用，发请求时才换进去；
//! - 只有用户点了"上传"才发请求，没有任何自动上传；
//! - 只允许 https://；http:// 只给本机和局域网地址（自建服务、PicGo 之类），设置页上有提醒；
//! - 跨主机的重定向不跟（自定义请求头里有令牌，跟过去就泄露给别的主机了），见 `net::Purpose::Upload`；
//! - 返回的内容最多读 1 MB；报错信息里不带地址（reqwest 的错误已经去掉了 URL，见 error.rs）。

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::AppHandle;

use crate::error::{AppError, AppResult};
use crate::net::{self, Purpose};
use crate::platform::{self, ClipboardPayload};
use crate::state::state;
use crate::storage::secrets;
use crate::wm;

/// 密钥表里上传令牌的键
pub const SECRET_TOKEN: &str = "upload.token";
/// 请求头 / 表单值里引用令牌的写法
pub const TOKEN_PLACEHOLDER: &str = "{token}";
/// 服务器返回的内容最多读这么多：正常的上传结果是一小段 JSON，大了多半是接错了地址（返回了整个网页）
const MAX_RESPONSE: usize = 1024 * 1024;
/// 一次最多传这么大的文件（截图库里的 GIF、长截图）
pub const MAX_FILE: usize = 64 * 1024 * 1024;
/// 额外的表单字段 / 请求头最多几个（手改配置写出一大堆时截掉）
const MAX_PAIRS: usize = 32;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyValue {
    pub key: String,
    pub value: String,
}

/// 设置 → 截图 → 上传
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct UploadSettings {
    /// 接口地址；空 = 没设置（工具条上不显示上传按钮）
    pub endpoint: String,
    /// 文件放在哪个表单字段里
    pub file_field: String,
    /// 额外的表单字段（值里可以写 `{token}`）
    pub form: Vec<KeyValue>,
    /// 请求头（值里可以写 `{token}`，比如 `Authorization: Bearer {token}`）
    pub headers: Vec<KeyValue>,
    /// 链接在返回 JSON 里的位置，点号分隔（`data.url`、`data.links.url`、`images.0.url`）；
    /// 空 = 返回的整段文字就是链接
    pub url_path: String,
}

impl Default for UploadSettings {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            file_field: "file".into(),
            form: Vec::new(),
            headers: Vec::new(),
            url_path: "data.url".into(),
        }
    }
}

impl UploadSettings {
    pub fn sanitize(&mut self) {
        self.endpoint = self.endpoint.trim().to_string();
        self.file_field = self.file_field.trim().to_string();
        if self.file_field.is_empty() {
            self.file_field = "file".into();
        }
        self.url_path = self.url_path.trim().to_string();
        for list in [&mut self.form, &mut self.headers] {
            for kv in list.iter_mut() {
                kv.key = kv.key.trim().to_string();
            }
            // 设置页上加了一行还没填键的先留着（不然一加就被清掉了），只截掉太多的
            list.truncate(MAX_PAIRS);
        }
    }
}

/// 接口地址能不能用：只认 https，http 只给本机 / 局域网
pub fn check_endpoint(endpoint: &str) -> AppResult<url::Url> {
    if endpoint.trim().is_empty() {
        return Err(AppError::msg(
            "还没设置上传接口，先到 设置 → 截图 → 上传 里填好",
        ));
    }
    let url = url::Url::parse(endpoint.trim()).map_err(|_| AppError::msg("上传接口地址不对"))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_local_host(&url) => Ok(url),
        "http" => Err(AppError::msg(
            "上传接口只支持 https://（http:// 只能用于本机和局域网地址）",
        )),
        _ => Err(AppError::msg("上传接口地址不对")),
    }
}

/// 本机、局域网的地址（http 明文传也只在自己网里走）
pub fn is_local_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.to_ascii_lowercase();
            d == "localhost"
                || [".localhost", ".local", ".lan", ".home.arpa", ".internal"]
                    .iter()
                    .any(|s| d.ends_with(s))
        }
        Some(url::Host::Ipv4(ip)) => is_local_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => is_local_ip(IpAddr::V6(ip)),
        None => false,
    }
}

fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            let seg = v6.segments()[0];
            // fc00::/7 唯一本地地址、fe80::/10 链路本地
            v6.is_loopback() || (seg & 0xfe00) == 0xfc00 || (seg & 0xffc0) == 0xfe80
        }
    }
}

/// 把 `{token}` 换成令牌；用到了令牌却还没存时报错（别把字面的 `{token}` 发出去）
fn fill(value: &str, token: Option<&str>) -> AppResult<String> {
    if !value.contains(TOKEN_PLACEHOLDER) {
        return Ok(value.to_string());
    }
    let token = token.ok_or_else(|| AppError::msg("请求头或表单里用到了令牌，但还没填上传令牌"))?;
    Ok(value.replace(TOKEN_PLACEHOLDER, token))
}

/// multipart 里的字段名、文件名：引号、换行会把格式弄坏（也能借此塞进别的字段），照浏览器的做法转义
fn quote(name: &str) -> String {
    name.replace('"', "%22").replace(['\r', '\n'], " ")
}

/// 拼 multipart/form-data 的请求体（reqwest 的 multipart 要另开特性，这里自己拼，格式见 RFC 7578）
pub fn multipart_body(
    boundary: &str,
    fields: &[(String, String)],
    file_field: &str,
    file_name: &str,
    mime: &str,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(data.len() + 512);
    for (k, v) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", quote(k)).as_bytes(),
        );
        body.extend_from_slice(v.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {mime}\r\n\r\n",
            quote(file_field),
            quote(file_name)
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// 按点号路径在 JSON 里取值：`data.links.url`；数组用下标（`images.0.url`，也认 `images[0].url`）
pub fn json_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let normalized = path.replace('[', ".").replace(']', "");
    let mut cur = value;
    for seg in normalized.split('.').filter(|s| !s.is_empty()) {
        cur = match cur {
            Value::Object(map) => map.get(seg)?,
            Value::Array(list) => list.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// 服务器的报错说明（常见的几个字段），截短了附在错误后面，方便看出是令牌不对还是文件太大
fn server_message(value: &Value) -> Option<String> {
    for key in ["message", "msg", "error.message", "error", "detail", "status_txt"] {
        if let Some(Value::String(s)) = json_path(value, key) {
            let s = s.trim();
            if !s.is_empty() {
                return Some(s.chars().take(160).collect());
            }
        }
    }
    None
}

/// 从返回的内容里取出链接
pub fn extract_url(body: &str, url_path: &str) -> AppResult<String> {
    let found = if url_path.trim().is_empty() {
        body.trim().to_string()
    } else {
        let value: Value =
            serde_json::from_str(body).map_err(|_| AppError::msg("返回的不是 JSON，找不到链接"))?;
        match json_path(&value, url_path.trim()) {
            Some(Value::String(s)) => s.trim().to_string(),
            _ => {
                return Err(match server_message(&value) {
                    Some(msg) => AppError::msg(format!("返回里没找到链接（{}）：{msg}", url_path.trim())),
                    None => AppError::msg(format!("返回里没找到链接（{}）", url_path.trim())),
                })
            }
        }
    };
    // 只收 http(s) 链接：返回 javascript: 之类的东西别写进剪贴板
    let ok = url::Url::parse(&found).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    if !ok {
        return Err(AppError::msg("返回的链接不是 http(s) 地址"));
    }
    Ok(found)
}

/// 文件名只留 ASCII（有的服务端不认 multipart 里的中文文件名），别的字换成下划线
pub fn ascii_file_name(name: &str) -> String {
    let out: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect();
    if out.trim_matches('_').is_empty() {
        "image".into()
    } else {
        out
    }
}

/// 读返回的内容，超过上限就停
async fn read_limited(mut resp: reqwest::Response) -> AppResult<String> {
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() + chunk.len() > MAX_RESPONSE {
            return Err(AppError::msg("服务器返回的内容太大"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 用当前设置上传一个文件，返回链接。`file_name` 要带扩展名
pub async fn upload(app: &AppHandle, data: Vec<u8>, file_name: &str, mime: &str) -> AppResult<String> {
    net::while_online(app, upload_online(app, data, file_name, mime)).await
}

async fn upload_online(app: &AppHandle, data: Vec<u8>, file_name: &str, mime: &str) -> AppResult<String> {
    // 上传中：界面出问题要自动重启时等它传完（见 `webview_env`）
    let _work = crate::webview_env::working(crate::webview_env::Work::Upload);
    let st = state(app);
    let (cfg, offline) = {
        let s = st.settings.read();
        (s.capture.upload.clone(), s.general.offline_mode)
    };
    if offline {
        return Err(AppError::msg("已开启离线模式，不能上传"));
    }
    let url = check_endpoint(&cfg.endpoint)?;
    if data.len() > MAX_FILE {
        return Err(AppError::msg(format!("文件太大，超过 {} MB", MAX_FILE / 1024 / 1024)));
    }
    let token = secrets::get(&st.db, SECRET_TOKEN)?;
    let token = token.as_deref();

    let mut fields = Vec::new();
    for kv in cfg.form.iter().filter(|kv| !kv.key.is_empty()) {
        fields.push((kv.key.clone(), fill(&kv.value, token)?));
    }
    let mut headers = reqwest::header::HeaderMap::new();
    for kv in cfg.headers.iter().filter(|kv| !kv.key.is_empty()) {
        let name = reqwest::header::HeaderName::from_bytes(kv.key.as_bytes())
            .map_err(|_| AppError::msg(format!("请求头 {} 不合法", kv.key)))?;
        let mut value = reqwest::header::HeaderValue::from_str(&fill(&kv.value, token)?)
            .map_err(|_| AppError::msg(format!("请求头 {} 不合法", kv.key)))?;
        // 带令牌的头不进 reqwest 的调试输出
        value.set_sensitive(kv.value.contains(TOKEN_PLACEHOLDER));
        headers.insert(name, value);
    }
    let boundary = format!("----DatoOcr{}", uuid::Uuid::new_v4().simple());
    let body = multipart_body(
        &boundary,
        &fields,
        &cfg.file_field,
        &ascii_file_name(file_name),
        mime,
        &data,
    );
    drop(data);

    let resp = net::client(app, Purpose::Upload)
        .post(url)
        .headers(headers)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header(reqwest::header::ACCEPT, "application/json, text/plain, */*")
        .body(body)
        .send()
        .await?;
    let status = resp.status();
    let text = read_limited(resp).await?;
    if !status.is_success() {
        let detail = serde_json::from_str::<Value>(&text).ok().as_ref().and_then(server_message);
        return Err(match detail {
            Some(msg) => AppError::msg(format!("上传失败：HTTP {}（{msg}）", status.as_u16())),
            None => AppError::msg(format!("上传失败：HTTP {}", status.as_u16())),
        });
    }
    let link = extract_url(&text, &cfg.url_path)?;
    tracing::info!(bytes = text.len(), "上传完成");
    Ok(link)
}

/// 上传、把链接写进剪贴板、提示一下。返回链接
pub async fn upload_and_copy(
    app: &AppHandle,
    data: Vec<u8>,
    file_name: &str,
    mime: &str,
) -> AppResult<String> {
    let link = upload(app, data, file_name, mime).await?;
    platform::clipboard_write(&ClipboardPayload::Text {
        text: link.clone(),
        html: None,
        rtf: None,
    })?;
    wm::toast(app, "success", "已上传，链接已复制到剪贴板");
    Ok(link)
}

/// 上传一张图（PNG），给截图完成动作、编辑窗口用。会阻塞当前线程：只能在自己开的线程里调，
/// 不能在异步运行时的线程上（那样 block_on 会直接崩，release 是 abort）
pub fn upload_image_blocking(app: &AppHandle, image: &image::RgbaImage) -> AppResult<String> {
    let png = crate::imaging::encode_png(image)?;
    let settings = state(app).settings.read().capture.clone();
    wm::toast(app, "info", "正在上传…");
    tauri::async_runtime::block_on(upload_and_copy(app, png, &png_name(&settings), "image/png"))
}

/// 传上去的文件叫什么：和存到本地的同一个样式，扩展名只有一个 `.png`。截图上传的总是无损的 PNG，
/// 设置里的 JPG 管的是存成文件，所以选了 JPG 也不能叫 `.jpg`（有的图床照扩展名认类型）
fn png_name(settings: &crate::settings::CaptureSettings) -> String {
    let name = crate::capture::file_name(settings);
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    format!("{stem}.png")
}

/// 文件扩展名 → MIME（截图库里有 PNG / JPG / GIF / APNG / WebP / MP4）
pub fn mime_of(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png" | "apng") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// 设置页的状态：令牌存了没有（打码显示）
pub fn token_masked(app: &AppHandle) -> Option<String> {
    secrets::get(&state(app).db, SECRET_TOKEN)
        .ok()
        .flatten()
        .map(|s| secrets::masked(&s))
}

pub fn set_token(app: &AppHandle, value: Option<&str>) -> AppResult<()> {
    secrets::set(&state(app).db, SECRET_TOKEN, value)
}

/// 测试上传用的小图：16×16 的一块主题蓝
pub fn test_png() -> AppResult<Vec<u8>> {
    let img = image::RgbaImage::from_pixel(16, 16, image::Rgba([0x0a, 0x84, 0xff, 0xff]));
    crate::imaging::encode_png(&img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_path_walks_objects_and_arrays() {
        let v = json!({"data": {"url": "https://a/b.png", "links": {"url": "https://c"}}, "images": [{"url": "https://d"}]});
        assert_eq!(json_path(&v, "data.url"), Some(&json!("https://a/b.png")));
        assert_eq!(json_path(&v, "data.links.url"), Some(&json!("https://c")));
        assert_eq!(json_path(&v, "images.0.url"), Some(&json!("https://d")));
        assert_eq!(json_path(&v, "images[0].url"), Some(&json!("https://d")));
        assert_eq!(json_path(&v, "images.1.url"), None);
        assert_eq!(json_path(&v, "data.url.more"), None);
        assert_eq!(json_path(&v, "nope"), None);
        assert_eq!(json_path(&v, ""), Some(&v));
    }

    #[test]
    fn extract_url_checks_the_link() {
        assert_eq!(
            extract_url(r#"{"data":{"url":" https://i.example.com/x.png "}}"#, "data.url").ok(),
            Some("https://i.example.com/x.png".into())
        );
        // 返回的就是链接本身
        assert_eq!(
            extract_url("https://i.example.com/y.png\n", "").ok(),
            Some("https://i.example.com/y.png".into())
        );
        assert!(extract_url(r#"{"data":{"url":"javascript:alert(1)"}}"#, "data.url").is_err());
        assert!(extract_url("<html>", "data.url").is_err());
        let err = extract_url(r#"{"success":false,"message":"Token invalid"}"#, "data.url")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("data.url") && err.contains("Token invalid"), "{err}");
    }

    #[test]
    fn multipart_body_layout() {
        let fields = vec![("token".to_string(), "abc".to_string()), ("a\"b".to_string(), "1".to_string())];
        let body = multipart_body("XYZ", &fields, "file", "shot.png", "image/png", b"PNGDATA");
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("--XYZ\r\nContent-Disposition: form-data; name=\"token\"\r\n\r\nabc\r\n"));
        // 字段名里的引号转义掉，不能提前结束 name="…"
        assert!(text.contains("name=\"a%22b\""));
        assert!(text.contains(
            "--XYZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"shot.png\"\r\nContent-Type: image/png\r\n\r\nPNGDATA\r\n--XYZ--\r\n"
        ));
    }

    #[test]
    fn endpoint_rules() {
        assert!(check_endpoint("https://img.example.com/api/v1/upload").is_ok());
        assert!(check_endpoint("http://127.0.0.1:36677/upload").is_ok());
        assert!(check_endpoint("http://192.168.1.5/upload").is_ok());
        assert!(check_endpoint("http://nas.local/upload").is_ok());
        assert!(check_endpoint("http://[::1]:8080/").is_ok());
        assert!(check_endpoint("http://img.example.com/upload").is_err());
        assert!(check_endpoint("http://8.8.8.8/upload").is_err());
        assert!(check_endpoint("ftp://example.com/").is_err());
        assert!(check_endpoint("not a url").is_err());
        assert!(check_endpoint("  ").is_err());
    }

    #[test]
    fn token_placeholder() {
        assert_eq!(fill("Bearer {token}", Some("t1")).ok(), Some("Bearer t1".into()));
        assert_eq!(fill("application/json", None).ok(), Some("application/json".into()));
        assert!(fill("Bearer {token}", None).is_err());
    }

    #[test]
    fn file_names_and_mime() {
        assert_eq!(ascii_file_name("DATO OCR_20241122.png"), "DATO_OCR_20241122.png");
        assert_eq!(ascii_file_name("截图.png"), "__.png");
        assert_eq!(ascii_file_name("截图"), "image");
        assert_eq!(mime_of(std::path::Path::new("a/b.JPG")), "image/jpeg");
        assert_eq!(mime_of(std::path::Path::new("a/b.gif")), "image/gif");
    }

    /// `capture::file_name` 自己带扩展名：以前又接了一个，传上去是 `….png.png`、`….jpg.png`
    #[test]
    fn uploaded_screenshots_have_exactly_one_extension() {
        let name = |format: &str| {
            png_name(&crate::settings::CaptureSettings {
                file_name_template: "shot v1.2".into(),
                image_format: format.into(),
                ..Default::default()
            })
        };
        assert_eq!(name("png"), "shot v1.2.png");
        assert_eq!(name("jpg"), "shot v1.2.png");
        assert_eq!(ascii_file_name(&name("jpg")), "shot_v1.2.png");
    }

    #[test]
    fn sanitize_fills_defaults() {
        let mut s = UploadSettings {
            endpoint: "  https://x/ ".into(),
            file_field: " ".into(),
            url_path: " data.url ".into(),
            form: (0..40).map(|i| KeyValue { key: format!(" k{i} "), value: String::new() }).collect(),
            headers: Vec::new(),
        };
        s.sanitize();
        assert_eq!(s.endpoint, "https://x/");
        assert_eq!(s.file_field, "file");
        assert_eq!(s.url_path, "data.url");
        assert_eq!(s.form.len(), 32);
        assert_eq!(s.form[0].key, "k0");
    }
}
