//! 内存图片仓库 + `shot:` 自定义协议。
//!
//! 冻结的屏幕画面、贴图、长图编辑器里的图都放这里，WebView 用
//! `http://shot.localhost/<id>` 取（Windows 上自定义协议的形式）。
//!
//! 为什么不走 IPC：4K 一张 33MB，base64 过 IPC 要近一秒；自定义协议直接回二进制。
//! 为什么不落盘：用完即丢的东西没必要写文件再读回来。
//!
//! 只要一个小方块预览的，地址后面加 `?s=<像素>`：先截成不超过 1:1.6 的一块，再把短边缩到这么大。
//! 整张给的话一张 5K 截图约 44MB，只为画一个几十像素的方块。

use std::collections::HashMap;
use std::sync::Arc;

use image::RgbaImage;
use parking_lot::RwLock;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::imaging;
use crate::state::AppState;

pub const SCHEME: &str = "shot";

#[derive(Default)]
pub struct ImageStore {
    images: RwLock<HashMap<String, Arc<RgbaImage>>>,
}

impl ImageStore {
    pub fn put(&self, id: impl Into<String>, image: Arc<RgbaImage>) {
        self.images.write().insert(id.into(), image);
    }

    pub fn get(&self, id: &str) -> Option<Arc<RgbaImage>> {
        self.images.read().get(id).cloned()
    }

    pub fn remove(&self, id: &str) {
        self.images.write().remove(id);
    }

    pub fn remove_prefix(&self, prefix: &str) {
        self.images.write().retain(|k, _| !k.starts_with(prefix));
    }
}

/// 应用自己页面的来源：Windows（WebView2）是 `http://tauri.localhost`（开了 https 方案时是 https），
/// macOS 是 `tauri://localhost`；调试版的页面来自开发服务器
fn is_app_origin(origin: &str) -> bool {
    matches!(
        origin,
        "http://tauri.localhost" | "https://tauri.localhost" | "tauri://localhost"
    ) || (cfg!(debug_assertions) && origin == "http://localhost:1420")
}

/// 预览小图最大能要多大（像素，短边）
const MAX_THUMB: u32 = 1024;
/// 预览小图先截成这个比例以内：长截图整张缩小只剩一条线，要的是看得出顶上是什么
const THUMB_RATIO: f64 = 1.6;

/// 地址里的 `?s=168`（别的参数不管）
fn thumb_side(query: Option<&str>) -> Option<u32> {
    query?
        .split('&')
        .find_map(|kv| kv.strip_prefix("s="))?
        .parse()
        .ok()
        .filter(|s| (1..=MAX_THUMB).contains(s))
}

/// 从顶上（横的从左边）截一块、短边缩到 `side`。本来就不大的只截不放大
fn thumbnail(img: &RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let keep = |long: u32, short: u32| long.min((f64::from(short) * THUMB_RATIO).ceil() as u32);
    let (cw, ch) = if h >= w { (w, keep(h, w)) } else { (keep(w, h), h) };
    let view = image::imageops::crop_imm(img, 0, 0, cw, ch);
    let s = f64::from(side) / f64::from(cw.min(ch).max(1));
    if s >= 1.0 {
        return view.to_image();
    }
    let scale = |v: u32| ((f64::from(v) * s).round() as u32).max(1);
    image::imageops::resize(&*view, scale(cw), scale(ch), image::imageops::FilterType::Triangle)
}

fn respond(
    status: StatusCode,
    mime: &str,
    body: Vec<u8>,
    origin: Option<&str>,
) -> Response<Vec<u8>> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if let Ok(v) = mime.parse() {
        headers.insert(header::CONTENT_TYPE, v);
    }
    // 自定义协议对 WebView 而言是跨源的，没有这个头 fetch 会被静默拒绝。
    // 只回给应用自己的页面（不用 `*`）：图库里是冻结的屏幕画面，别的来源的页面不该读得到。
    // `<img>` 不带 crossorigin 时不看这个头，照样显示
    if let Some(origin) = origin.filter(|o| is_app_origin(o)) {
        if let Ok(v) = origin.parse() {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
        }
        if let Ok(v) = "Origin".parse() {
            headers.insert(header::VARY, v);
        }
    }
    if let Ok(v) = "no-store".parse() {
        headers.insert(header::CACHE_CONTROL, v);
    }
    response
}

pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let id = request.uri().path().trim_matches('/').to_string();
    let side = thumb_side(request.uri().query());
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    // 编码放到工作线程，别占着 WebView 的协议回调线程
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        // 对话里的图被挤出内存之后，历史目录里还有一份
        let image = state.images.get(&id).or_else(|| {
            let rel = crate::commands::ai::stored_copy(&state, &id)?;
            imaging::load(&state.paths.abs(&rel)).ok().map(Arc::new)
        });
        let encoded = image.map(|img| match side {
            Some(side) => imaging::encode_for_webview(&thumbnail(&img, side)),
            None => imaging::encode_for_webview(&img),
        });
        let response = match encoded {
            Some(encoded) => match encoded {
                Ok((bytes, mime)) => respond(StatusCode::OK, mime, bytes, origin.as_deref()),
                Err(err) => respond(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "text/plain",
                    err.to_string().into_bytes(),
                    origin.as_deref(),
                ),
            },
            None => respond(
                StatusCode::NOT_FOUND,
                "text/plain",
                b"not found".to_vec(),
                origin.as_deref(),
            ),
        };
        responder.respond(response);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_cut_before_they_are_shrunk() {
        let size = |w, h, s| thumbnail(&RgbaImage::new(w, h), s).dimensions();
        // 长截图：只要顶上那一块
        assert_eq!(size(1290, 12000, 168), (168, 269));
        assert_eq!(size(6000, 900, 168), (269, 168));
        assert_eq!(size(2560, 1440, 168), (269, 168));
        // 小图不放大
        assert_eq!(size(100, 60, 168), (96, 60));
        assert_eq!(size(1, 5000, 168), (1, 2));
    }

    #[test]
    fn only_a_sane_size_is_accepted() {
        assert_eq!(thumb_side(Some("s=168")), Some(168));
        assert_eq!(thumb_side(Some("v=3&s=88")), Some(88));
        for bad in [None, Some(""), Some("v=3"), Some("s=0"), Some("s=99999"), Some("s=abc")] {
            assert_eq!(thumb_side(bad), None);
        }
    }
}
