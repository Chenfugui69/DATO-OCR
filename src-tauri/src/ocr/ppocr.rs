//! PaddleOCR（Mac 版，可选下载）：在本进程里用 ONNX Runtime 跑百度的 PP-OCRv6 模型。
//!
//! Windows 上用的 PaddleOCR-json（paddle.rs）上游只发布 Windows 程序，Mac 上跑不了；模型本身是跨平台的，
//! 所以这里直接加载 RapidOCR 转好的 ONNX 模型（Apache-2.0）：一个找字在哪（检测），一个认是什么字（识别），
//! 字表写在识别模型的元数据里。下载、校验、ONNX Runtime 动态库和本地公式识别（latex.rs）共用一套。
//!
//! 步骤照着 RapidOCR 的 Python 实现（ch_ppocr_det、ch_ppocr_rec）：
//! 1. 检测：图缩到合适的大小、补成 32 的倍数，模型给出每个像素"是字"的概率；
//!    过阈值的像素连成块，每块取最小外接矩形，再往外扩一圈（模型训练时框是往里缩的）
//! 2. 识别：按框把每一行从**原图**里抠出来摆正、缩到 48 高送进去，几行同时认；
//!    每一列取概率最大的字，连着重复的只算一个，空白符去掉（CTC）
//!
//! 和上游不一样的地方：长截图按高度分段检测（上游整张缩到 2000 以内，字会小到认不出）；
//! 没有带"这行是不是倒着的"分类模型，上下颠倒的图认不了。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::{Rgb, RgbImage, RgbaImage};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::Tensor;
use parking_lot::Mutex;
use tauri::AppHandle;

use super::latex::{self, Asset, Progress, Runtime, LIB};
use super::reflow::{aabb, OcrBlock};
use super::seam::{self, Span, Tile};
use crate::error::{AppError, AppResult};
use crate::net;
use crate::state::state;

const DET: Asset = Asset {
    name: "det.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6/det/PP-OCRv6_det_small.onnx",
    size: 9_929_594,
    sha256: "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f",
};

const REC: Asset = Asset {
    name: "rec.onnx",
    url: "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6/rec/PP-OCRv6_rec_small.onnx",
    size: 21_234_383,
    sha256: "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884",
};

/// 这台电脑能不能用：Mac 上和本地公式识别是同一个动态库，看它行不行（Windows 用 paddle.rs 那个）
pub fn supported() -> bool {
    cfg!(target_os = "macos") && latex::supported()
}

fn root(paths: &crate::paths::AppPaths) -> PathBuf {
    paths.root().join("engines")
}

/// 装好的目录（两个模型和动态库都在）
pub fn installed_dir(paths: &crate::paths::AppPaths) -> Option<PathBuf> {
    let dir = root(paths).join("ppocr");
    [LIB, DET.name, REC.name]
        .iter()
        .all(|f| dir.join(f).exists())
        .then_some(dir)
}

/// 要下载多少字节。装过本地公式识别的话动态库是同一个，直接拿来用，不再下
pub fn download_size(paths: &crate::paths::AppPaths) -> u64 {
    let runtime = match latex::runtime() {
        Some(Runtime::TarGz { size, .. }) if latex::installed_dir(paths).is_none() => *size,
        _ => 0,
    };
    DET.size + REC.size + runtime
}

/// 下载、核对、放好。先放进 `ppocr.tmp`，都成功了才换成 `ppocr`。
/// `progress` 收 0~1 的进度，`extracting` 在开始解压时调一次
pub async fn install(
    app: &AppHandle,
    progress: impl Fn(f32) + Send + Sync + 'static,
    extracting: impl Fn(),
) -> AppResult<()> {
    // 下载、安装中：界面出问题要自动重启时等它做完（见 `webview_env`）
    let _work = crate::webview_env::working(crate::webview_env::Work::Download);
    let paths = &state(app).paths;
    let base = root(paths);
    let staging = base.join("ppocr.tmp");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let client = net::client(app, net::Purpose::Download);
    let progress = Arc::new(Progress::new(download_size(paths), progress));
    let result = async {
        for asset in [&DET, &REC] {
            let path = staging.join(asset.name);
            net::while_online(app, latex::fetch_ranges(&client, asset.url, asset.size, &path, &progress)).await?;
            latex::verify(&path, asset.size, asset.sha256)?;
        }
        match (latex::installed_dir(paths), latex::runtime()) {
            // 那边的被改动过就不拿来用，照样下一份
            (Some(dir), Some(rt)) if rt.verify_lib(&dir.join(LIB)).is_ok() => {
                std::fs::copy(dir.join(LIB), staging.join(LIB))?;
            }
            (_, Some(rt @ Runtime::TarGz { url, size, sha256, .. })) => {
                let archive = staging.join("runtime.tgz");
                net::while_online(app, latex::fetch_ranges(&client, url, *size, &archive, &progress)).await?;
                latex::verify(&archive, *size, sha256)?;
                extracting();
                let out = staging.join(LIB);
                tokio::task::spawn_blocking(move || {
                    let r = latex::extract_dylib(&archive, &out);
                    let _ = std::fs::remove_file(&archive);
                    r
                })
                .await
                .map_err(|e| AppError::msg(format!("解压失败：{e}")))??;
                rt.verify_lib(&staging.join(LIB))?;
            }
            _ => return Err(AppError::msg("PaddleOCR 只支持 macOS 14 起的 Apple 芯片 Mac 和 64 位 Windows")),
        }
        unload();
        let target = base.join("ppocr");
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        std::fs::rename(&staging, &target)?;
        AppResult::Ok(())
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// 删掉已安装的模型
pub fn remove(app: &AppHandle) -> AppResult<()> {
    unload();
    let dir = root(&state(app).paths).join("ppocr");
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

// ───────────────────────── 推理 ─────────────────────────

struct Model {
    det: Session,
    /// 几个一样的识别会话，每个只用一个线程、同时各认一行。比一个会话开几个线程快三倍多：
    /// 一行字的计算量小，线程之间光顾着互相等了
    rec: Vec<Session>,
    /// 类别号 → 字：0 是空白符，最后一个是空格
    chars: Vec<String>,
}

static MODEL: Mutex<Option<(Model, Instant)>> = Mutex::new(None);

fn ort_err(e: impl std::fmt::Display) -> AppError {
    AppError::msg(format!("PaddleOCR 识别出错：{e}"))
}

/// 同时认几行 / 检测开几个线程。按性能核的数量来（M 系列多半占一半左右），把能效核也拉进来反而更慢
fn workers() -> usize {
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4))
}

/// 和公式识别的 `latex::session` 不一样的地方：图的大小次次不同，ONNX Runtime 的内存池会按最大的一次
/// 留着、越用越多，所以关掉
fn session(path: &Path, threads: usize) -> AppResult<Session> {
    Session::builder()
        .map_err(ort_err)?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(ort_err)?
        .with_intra_threads(threads)
        .map_err(ort_err)?
        .with_memory_pattern(false)
        .map_err(ort_err)?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
        .map_err(ort_err)?
        .commit_from_file(path)
        .map_err(ort_err)
}

impl Model {
    fn load(dir: &Path) -> AppResult<Self> {
        latex::ensure_runtime(dir)?;
        let workers = workers();
        let det = session(&dir.join(DET.name), workers)?;
        let rec = (0..workers)
            .map(|_| session(&dir.join(REC.name), 1))
            .collect::<AppResult<Vec<_>>>()?;
        let table = rec[0]
            .metadata()
            .map_err(ort_err)?
            .custom("character")
            .ok_or_else(|| AppError::msg("识别模型里没有字表"))?;
        let mut chars = vec![String::new()];
        chars.extend(table.lines().map(str::to_string));
        chars.push(" ".into());
        Ok(Self { det, rec, chars })
    }
}

fn unload() {
    *MODEL.lock() = None;
}

/// 闲置超过 `idle` 就把模型从内存里卸掉（正在识别时拿不到锁，不算闲置）
pub fn unload_if_idle(idle: Duration) {
    if let Some(mut slot) = MODEL.try_lock() {
        if slot.as_ref().is_some_and(|(_, used)| used.elapsed() > idle) {
            *slot = None;
            tracing::info!("PaddleOCR 模型闲置，已卸载");
        }
    }
}

/// 识别一张图。要在后台线程调
pub fn recognize(app: &AppHandle, image: &RgbaImage) -> AppResult<Vec<OcrBlock>> {
    let dir = installed_dir(&state(app).paths)
        .ok_or_else(|| AppError::msg("还没有下载 PaddleOCR 引擎"))?;
    let mut slot = MODEL.lock();
    if slot.is_none() {
        let t = Instant::now();
        *slot = Some((Model::load(&dir)?, Instant::now()));
        tracing::info!(elapsed_ms = t.elapsed().as_millis() as u64, "PaddleOCR 模型已加载");
    }
    let Some((model, used)) = slot.as_mut() else {
        return Err(AppError::msg("识字引擎不可用"));
    };
    let result = run(model, image);
    *used = Instant::now();
    result
}

fn run(model: &mut Model, image: &RgbaImage) -> AppResult<Vec<OcrBlock>> {
    if image.width() < 2 || image.height() < 2 {
        return Ok(Vec::new());
    }
    let image = flatten(image);
    let started = Instant::now();
    let quads = detect(&mut model.det, &image)?;
    let detect_ms = started.elapsed().as_millis() as u64;
    let lines: Vec<RgbImage> = quads.iter().map(|q| crop_line(&image, q)).collect();
    let texts = read_lines(&mut model.rec, &model.chars, &lines)?;
    let total_ms = started.elapsed().as_millis() as u64;
    tracing::debug!(lines = lines.len(), detect_ms, total_ms, "PaddleOCR");
    #[cfg(test)]
    println!("找字 {detect_ms}ms，一共 {total_ms}ms");
    Ok(quads
        .into_iter()
        .zip(texts)
        .filter(|(_, (text, score))| *score >= MIN_TEXT_SCORE && !text.trim().is_empty())
        .map(|(quad, (text, score))| OcrBlock { text, quad, score, words: Vec::new() })
        .collect())
}

/// 透明的地方垫白底
fn flatten(image: &RgbaImage) -> RgbImage {
    let mut out = RgbImage::new(image.width(), image.height());
    for (d, s) in out.pixels_mut().zip(image.pixels()) {
        let a = u32::from(s[3]);
        *d = Rgb([s[0], s[1], s[2]].map(|c| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8));
    }
    out
}

/// 0~255 → -1~1，按模型要的顺序（蓝、绿、红三个平面）写进 `out`。
/// `stride` 是平面一行多宽（图比它窄时右边留 0）
fn fill_planes(img: &RgbImage, out: &mut [f32], stride: usize, height: usize) {
    let plane = stride * height;
    for (x, y, p) in img.enumerate_pixels() {
        let at = y as usize * stride + x as usize;
        for (c, channel) in [2usize, 1, 0].into_iter().enumerate() {
            out[c * plane + at] = f32::from(p[channel]) / 127.5 - 1.0;
        }
    }
}

// ───────────── 检测 ─────────────

type Quad = [[f64; 2]; 4];

/// 送进检测模型的图最宽多少像素。再宽的图先缩到这么宽
const TILE: u32 = 2048;
/// 竖着一段多高（检测用的像素）。检测占的内存和这一段的面积成正比，分矮一点峰值就低
const TILE_HEIGHT: u32 = 1280;
/// 相邻两段重叠多少（检测用的像素）。一行字只要比它的一半矮，就一定完整落在某一段里
const OVERLAP: u32 = 256;
/// 短边不到这么多就放大（小选区里的小字放大了才找得准）
const MIN_SIDE: u32 = 736;
/// 很扁的图（一行字）上下补白到这个宽高比，不然放大后宽得离谱
const MAX_ASPECT: f64 = 8.0;
const PIXEL_THRESHOLD: f32 = 0.3;
const BOX_THRESHOLD: f64 = 0.5;
const UNCLIP: f64 = 1.6;
const MAX_BOXES: usize = 3000;
const MIN_TEXT_SCORE: f64 = 0.5;

/// 找出图里每一行字的位置（原图像素坐标，左上、右上、右下、左下）
fn detect(session: &mut Session, image: &RgbImage) -> AppResult<Vec<Quad>> {
    let (w, h) = image.dimensions();
    let shrink = (f64::from(TILE) / f64::from(w)).min(1.0);
    let mut found = Vec::new();
    for (top, bottom) in tiles(h, shrink) {
        let part = image::imageops::crop_imm(image, 0, top, w, bottom - top).to_image();
        let mut lines = detect_tile(session, &part)?;
        for p in lines.iter_mut().flatten() {
            p[1] += f64::from(top);
        }
        found.push(Tile { top: f64::from(top), bottom: f64::from(bottom), lines });
    }
    // 重叠的地方两段都会认到，一行只留一份
    let mut quads = seam::share(found, span);
    quads.truncate(MAX_BOXES);
    Ok(quads)
}

/// 重叠区里的行留哪一份：斜着的一行外框很高，行高按字本身算
fn span(quad: &Quad) -> Span {
    let outer = aabb(quad);
    Span {
        middle: quad.iter().map(|p| p[1]).sum::<f64>() / 4.0,
        height: side(quad[0], quad[3]),
        top: outer.y,
        bottom: outer.bottom(),
        left: outer.x,
        right: outer.right(),
    }
}

/// 竖着怎么分段：每段的上、下，都是原图像素
fn tiles(height: u32, shrink: f64) -> Vec<(u32, u32)> {
    let tile = (f64::from(TILE_HEIGHT) / shrink).floor().max(1.0) as u32;
    let overlap = (f64::from(OVERLAP) / shrink).round() as u32;
    // 只比一段高一点点的不分，整张缩一点送进去
    if height <= tile + overlap {
        return vec![(0, height)];
    }
    let step = tile - overlap;
    let mut out = Vec::new();
    let mut top = 0;
    loop {
        let bottom = (top + tile).min(height);
        out.push((top, bottom));
        if bottom == height {
            return out;
        }
        top += step;
    }
}

/// 一段送进检测模型时的大小：先定放大 / 缩小多少，再把宽高凑成 32 的倍数
fn det_size(w: u32, h: u32) -> (u32, u32) {
    let (fw, fh) = (f64::from(w), f64::from(h));
    let grow = (f64::from(MIN_SIDE) / fw.min(fh)).max(1.0);
    let fit = f64::from(TILE) / fw.max(fh);
    let scale = grow.min(fit.max(f64::MIN_POSITIVE));
    let round = |v: f64| ((v * scale / 32.0).round() as u32).max(1) * 32;
    (round(fw), round(fh))
}

fn detect_tile(session: &mut Session, part: &RgbImage) -> AppResult<Vec<Quad>> {
    let (w, h) = part.dimensions();
    // 太扁的上下补白，字贴着边也找不准
    let pad = if f64::from(w) / f64::from(h) > MAX_ASPECT || h < 32 {
        ((f64::from(w) / MAX_ASPECT).max(64.0) as u32).saturating_sub(h).div_ceil(2).max(16)
    } else {
        0
    };
    let padded;
    let source = if pad > 0 {
        let mut canvas = RgbImage::from_pixel(w, h + pad * 2, edge_color(part));
        image::imageops::replace(&mut canvas, part, 0, i64::from(pad));
        padded = canvas;
        &padded
    } else {
        part
    };
    let (dw, dh) = det_size(source.width(), source.height());
    let resized = image::imageops::resize(source, dw, dh, image::imageops::FilterType::Triangle);
    let mut data = vec![0f32; (dw * dh * 3) as usize];
    fill_planes(&resized, &mut data, dw as usize, dh as usize);
    let input =
        Tensor::from_array((vec![1i64, 3, i64::from(dh), i64::from(dw)], data)).map_err(ort_err)?;
    let out = session.run(ort::inputs![input]).map_err(ort_err)?;
    let (shape, prob) = out[0].try_extract_tensor::<f32>().map_err(ort_err)?;
    let (ph, pw) = match shape.as_ref() {
        [.., ph, pw] => (*ph as usize, *pw as usize),
        _ => (0, 0),
    };
    if pw == 0 || ph == 0 || prob.len() < pw * ph {
        return Err(AppError::msg("PaddleOCR 识别出错：检测模型的输出不对"));
    }
    let (sx, sy) = (f64::from(w) / pw as f64, f64::from(source.height()) / ph as f64);
    let mut quads: Vec<Quad> = boxes_from_map(&prob[..pw * ph], pw, ph)
        .into_iter()
        .map(|q| {
            q.map(|[x, y]| {
                [
                    (x * sx).clamp(0.0, f64::from(w)),
                    (y * sy - f64::from(pad)).clamp(0.0, f64::from(h)),
                ]
            })
        })
        .filter(|q| side(q[0], q[1]) > 3.0 && side(q[0], q[3]) > 3.0)
        .collect();
    quads.sort_by(|a, b| a[0][1].total_cmp(&b[0][1]).then(a[0][0].total_cmp(&b[0][0])));
    Ok(quads)
}

/// 补边用什么颜色：左上角那个像素（多半就是底色，补出来不会多一条明显的边）
fn edge_color(img: &RgbImage) -> Rgb<u8> {
    *img.get_pixel(0, 0)
}

fn side(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// 概率图 → 框（概率图的像素坐标）：过阈值的像素连成块，每块取最小外接矩形、扩一圈
fn boxes_from_map(prob: &[f32], w: usize, h: usize) -> Vec<Quad> {
    // 2×2 膨胀：断开一个像素的笔画连起来（和上游的 use_dilation 一样）
    let on = |x: usize, y: usize| prob[y * w + x] > PIXEL_THRESHOLD;
    let mut mask = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            mask[y * w + x] = on(x, y)
                || (x > 0 && on(x - 1, y))
                || (y > 0 && on(x, y - 1))
                || (x > 0 && y > 0 && on(x - 1, y - 1));
        }
    }
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !mask[start] {
            continue;
        }
        // 收集这一块：每行只留最左和最右（外接矩形只看轮廓）
        let mut rows: std::collections::BTreeMap<usize, (usize, usize)> = Default::default();
        mask[start] = false;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            let row = rows.entry(y).or_insert((x, x));
            *row = (row.0.min(x), row.1.max(x));
            for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let n = ny * w + nx;
                    if mask[n] {
                        mask[n] = false;
                        stack.push(n);
                    }
                }
            }
        }
        let points: Vec<[f64; 2]> = rows
            .iter()
            .flat_map(|(&y, &(a, b))| [[a as f64, y as f64], [b as f64, y as f64]])
            .collect();
        let rect = min_area_rect(&points);
        if rect.w.min(rect.h) < 3.0 || mean_inside(prob, w, h, &rect) < BOX_THRESHOLD {
            continue;
        }
        // 往外扩：距离 = 面积 × 系数 ÷ 周长
        let d = rect.w * rect.h * UNCLIP / (2.0 * (rect.w + rect.h));
        let grown = Rect { w: rect.w + d * 2.0, h: rect.h + d * 2.0, ..rect };
        out.push(order(grown.corners()));
    }
    out
}

/// 斜着的矩形：中心、两条边的长度、第一条边的方向（单位向量）
#[derive(Clone, Copy, Debug)]
struct Rect {
    cx: f64,
    cy: f64,
    w: f64,
    h: f64,
    dir: [f64; 2],
}

impl Rect {
    fn corners(&self) -> Quad {
        let [ux, uy] = self.dir;
        let (a, b) = (self.w / 2.0, self.h / 2.0);
        [(-a, -b), (a, -b), (a, b), (-a, b)]
            .map(|(p, q)| [self.cx + p * ux - q * uy, self.cy + p * uy + q * ux])
    }
}

/// 凸包（单调链）
fn hull(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(pts.len() + 1);
    for pass in 0..2 {
        let base = out.len();
        let mut add = |p: [f64; 2]| {
            while out.len() >= base + 2 && cross(out[out.len() - 2], out[out.len() - 1], p) <= 0.0 {
                out.pop();
            }
            out.push(p);
        };
        if pass == 0 {
            pts.iter().copied().for_each(&mut add);
        } else {
            pts.iter().rev().copied().for_each(&mut add);
        }
        // 每一趟的终点是下一趟的起点
        out.pop();
    }
    out
}

/// 面积最小的外接矩形：它一定有一条边贴着凸包的某条边，挨条试
fn min_area_rect(points: &[[f64; 2]]) -> Rect {
    let hull = hull(points);
    let measure = |dir: [f64; 2]| {
        let [ux, uy] = dir;
        let (mut a0, mut a1, mut b0, mut b1) =
            (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for [x, y] in &hull {
            let (a, b) = (x * ux + y * uy, y * ux - x * uy);
            a0 = a0.min(a);
            a1 = a1.max(a);
            b0 = b0.min(b);
            b1 = b1.max(b);
        }
        let (a, b) = ((a0 + a1) / 2.0, (b0 + b1) / 2.0);
        Rect { cx: a * ux - b * uy, cy: a * uy + b * ux, w: a1 - a0, h: b1 - b0, dir }
    };
    // 正着的先算：一样大时用它
    let mut best = measure([1.0, 0.0]);
    for i in 0..hull.len() {
        let (p, q) = (hull[i], hull[(i + 1) % hull.len()]);
        let len = side(p, q);
        if len < 1e-9 {
            continue;
        }
        let rect = measure([(q[0] - p[0]) / len, (q[1] - p[1]) / len]);
        if rect.w * rect.h < best.w * best.h - 1e-6 {
            best = rect;
        }
    }
    best
}

/// 矩形里面的平均概率
fn mean_inside(prob: &[f32], w: usize, h: usize, rect: &Rect) -> f64 {
    let corners = rect.corners();
    let range = |axis: usize, limit: usize| {
        let lo = corners.iter().map(|c| c[axis]).fold(f64::INFINITY, f64::min).floor();
        let hi = corners.iter().map(|c| c[axis]).fold(f64::NEG_INFINITY, f64::max).ceil();
        (lo.max(0.0) as usize, (hi.max(0.0) as usize).min(limit - 1))
    };
    let ((x0, x1), (y0, y1)) = (range(0, w), range(1, h));
    let [ux, uy] = rect.dir;
    let (mut sum, mut n) = (0f64, 0u32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (dx, dy) = (x as f64 - rect.cx, y as f64 - rect.cy);
            let (a, b) = (dx * ux + dy * uy, dy * ux - dx * uy);
            if a.abs() <= rect.w / 2.0 + 0.5 && b.abs() <= rect.h / 2.0 + 0.5 {
                sum += f64::from(prob[y * w + x]);
                n += 1;
            }
        }
    }
    if n == 0 {
        0.0
    } else {
        sum / f64::from(n)
    }
}

/// 四个角排成左上、右上、右下、左下
fn order(mut q: Quad) -> Quad {
    q.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let (l, r) = (&mut [q[0], q[1]], &mut [q[2], q[3]]);
    l.sort_by(|a, b| a[1].total_cmp(&b[1]));
    r.sort_by(|a, b| a[1].total_cmp(&b[1]));
    [l[0], r[0], r[1], l[1]]
}

// ───────────── 识别 ─────────────

/// 识别模型的输入高度
const LINE_HEIGHT: u32 = 48;
/// 一行最窄按多宽补（训练时的宽度）、最宽到多少（再长的横向压缩）
const LINE_MIN_WIDTH: u32 = 320;
const LINE_MAX_WIDTH: u32 = 4096;

/// 按框把一行从原图里抠出来摆正。竖着的（高是宽的 1.5 倍以上）逆时针转 90 度，和训练时一样
fn crop_line(image: &RgbImage, quad: &Quad) -> RgbImage {
    let w = side(quad[0], quad[1]).max(side(quad[3], quad[2])).round().max(1.0) as u32;
    let h = side(quad[0], quad[3]).max(side(quad[1], quad[2])).round().max(1.0) as u32;
    let (iw, ih) = image.dimensions();
    let sample = |x: f64, y: f64| -> Rgb<u8> {
        let x = x.clamp(0.0, f64::from(iw - 1));
        let y = y.clamp(0.0, f64::from(ih - 1));
        let (x0, y0) = (x.floor() as u32, y.floor() as u32);
        let (fx, fy) = (x - f64::from(x0), y - f64::from(y0));
        let (x1, y1) = ((x0 + 1).min(iw - 1), (y0 + 1).min(ih - 1));
        let px = [
            image.get_pixel(x0, y0),
            image.get_pixel(x1, y0),
            image.get_pixel(x0, y1),
            image.get_pixel(x1, y1),
        ];
        let weight = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
        Rgb([0, 1, 2].map(|c| {
            let v: f64 = px.iter().zip(weight).map(|(p, k)| f64::from(p[c]) * k).sum();
            v.round() as u8
        }))
    };
    let [tl, tr, br, bl] = *quad;
    let out = RgbImage::from_fn(w, h, |x, y| {
        // 像素中心对像素中心；四个角之间双线性插值
        let (u, v) = ((f64::from(x) + 0.5) / f64::from(w), (f64::from(y) + 0.5) / f64::from(h));
        let at = |i: usize| {
            (tl[i] * (1.0 - u) + tr[i] * u) * (1.0 - v) + (bl[i] * (1.0 - u) + br[i] * u) * v
        };
        sample(at(0) - 0.5, at(1) - 0.5)
    });
    if f64::from(h) >= f64::from(w) * 1.5 {
        image::imageops::rotate270(&out)
    } else {
        out
    }
}

/// 一行缩到 48 高之后多宽
fn line_width(img: &RgbImage) -> u32 {
    let ratio = f64::from(img.width()) / f64::from(img.height().max(1));
    ((f64::from(LINE_HEIGHT) * ratio).ceil() as u32).clamp(1, LINE_MAX_WIDTH)
}

/// 认每一行是什么字，返回（文字、平均把握）。几个会话同时认，谁闲着谁拿下一行
fn read_lines(
    sessions: &mut [Session],
    chars: &[String],
    lines: &[RgbImage],
) -> AppResult<Vec<(String, f64)>> {
    let next = AtomicUsize::new(0);
    let done: Vec<AppResult<Vec<(usize, (String, f64))>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = sessions
            .iter_mut()
            .map(|session| {
                let next = &next;
                scope.spawn(move || {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(line) = lines.get(i) else {
                            return Ok(mine);
                        };
                        mine.push((i, read_line(session, chars, line)?));
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(AppError::msg("识字引擎不可用"))))
            .collect()
    });
    let mut result = vec![(String::new(), 0.0); lines.len()];
    for part in done {
        for (i, text) in part? {
            result[i] = text;
        }
    }
    Ok(result)
}

fn read_line(session: &mut Session, chars: &[String], line: &RgbImage) -> AppResult<(String, f64)> {
    let w = line_width(line);
    let (width, height) = (w.max(LINE_MIN_WIDTH) as usize, LINE_HEIGHT as usize);
    let small =
        image::imageops::resize(line, w, LINE_HEIGHT, image::imageops::FilterType::Triangle);
    let mut data = vec![0f32; 3 * width * height];
    fill_planes(&small, &mut data, width, height);
    let input = Tensor::from_array((vec![1i64, 3, height as i64, width as i64], data))
        .map_err(ort_err)?;
    let out = session.run(ort::inputs![input]).map_err(ort_err)?;
    let (shape, prob) = out[0].try_extract_tensor::<f32>().map_err(ort_err)?;
    let classes = shape.last().copied().unwrap_or(0) as usize;
    if classes != chars.len() || prob.len() < classes {
        return Err(AppError::msg("PaddleOCR 识别出错：识别模型的输出和字表对不上"));
    }
    Ok(decode(prob, classes, chars))
}

/// CTC 解码：每列取最大的，连着重复的算一个，去掉空白符
fn decode(prob: &[f32], classes: usize, chars: &[String]) -> (String, f64) {
    let mut text = String::new();
    let (mut sum, mut n, mut last) = (0f64, 0u32, 0usize);
    for column in prob.chunks_exact(classes) {
        let (best, p) = column
            .iter()
            .enumerate()
            .fold((0, f32::NEG_INFINITY), |acc, (i, &v)| if v > acc.1 { (i, v) } else { acc });
        if best != 0 && best != last {
            text.push_str(&chars[best]);
            sum += f64::from(p);
            n += 1;
        }
        last = best;
    }
    (text, if n == 0 { 0.0 } else { sum / f64::from(n) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_drops_blanks_and_repeats() {
        let chars: Vec<String> = ["", "你", "好", " "].map(String::from).to_vec();
        let picks = [0usize, 1, 1, 0, 1, 2, 2, 3, 0];
        let mut prob = Vec::new();
        for p in picks {
            let mut column = [0.05f32; 4];
            column[p] = 0.85;
            prob.extend(column);
        }
        let (text, score) = decode(&prob, 4, &chars);
        assert_eq!(text, "你你好 ");
        assert!((score - 0.85).abs() < 1e-6);
        assert_eq!(decode(&[1.0, 0.0, 0.0, 0.0], 4, &chars), (String::new(), 0.0));
    }

    #[test]
    fn rect_hugs_a_tilted_strip() {
        // 斜 30 度、100×20 的矩形，四个角加几个里面的点
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let at = |x: f64, y: f64| [50.0 + x * c - y * s, 80.0 + x * s + y * c];
        let pts = [at(-50., -10.), at(50., -10.), at(50., 10.), at(-50., 10.), at(0., 0.), at(20., 5.)];
        let r = min_area_rect(&pts);
        assert!((r.w.max(r.h) - 100.0).abs() < 1e-6 && (r.w.min(r.h) - 20.0).abs() < 1e-6, "{r:?}");
        assert!((r.cx - 50.0).abs() < 1e-6 && (r.cy - 80.0).abs() < 1e-6);
        let q = order(r.corners());
        assert!((q[0][0] - at(-50., -10.)[0]).abs() < 1e-6 && (q[0][1] - at(-50., -10.)[1]).abs() < 1e-6);
        // 一个点、一条线也不出错
        assert_eq!(min_area_rect(&[[3.0, 4.0]]).w, 0.0);
        assert_eq!(min_area_rect(&[[0.0, 0.0], [4.0, 0.0]]).h, 0.0);
    }

    #[test]
    fn probability_map_gives_one_box_per_strip() {
        let (w, h) = (200usize, 100usize);
        let mut prob = vec![0f32; w * h];
        for (x0, y0) in [(20, 20), (20, 60)] {
            for y in y0..y0 + 10 {
                for x in x0..x0 + 120 {
                    prob[y * w + x] = 0.9;
                }
            }
        }
        // 一个孤立的噪点不算
        prob[5 * w + 180] = 0.9;
        let boxes = boxes_from_map(&prob, w, h);
        assert_eq!(boxes.len(), 2);
        let b = boxes[0];
        // 往外扩了一圈，把原来那条包在里面
        assert!(b[0][0] < 20.0 && b[0][1] < 20.0 && b[2][0] > 139.0 && b[2][1] > 29.0, "{b:?}");
        assert!(b[2][1] < 45.0);
    }

    #[test]
    fn tall_images_are_tiled_without_gaps() {
        assert_eq!(tiles(1200, 1.0).len(), 1);
        for (height, shrink) in [(9000u32, 1.0), (30_000, 0.7), (1537, 1.0)] {
            let t = tiles(height, shrink);
            assert!(t.len() > 1);
            assert_eq!(t[0].0, 0);
            assert_eq!(t.last().map(|x| x.1), Some(height));
            // 段和段之间有重叠
            assert!(t.windows(2).all(|pair| pair[1].0 < pair[0].1), "{t:?}");
        }
    }

    #[test]
    fn detection_size_is_a_multiple_of_32_and_bounded() {
        for (w, h) in [(100, 40), (1470, 956), (2048, 2048), (2048, 2300), (3, 900), (2000, 250)] {
            let (dw, dh) = det_size(w, h);
            assert!(dw % 32 == 0 && dh % 32 == 0 && dw >= 32 && dh >= 32);
            assert!(dw <= TILE + 32 && dh <= TILE + 32, "{w}x{h} -> {dw}x{dh}");
        }
        assert_eq!(det_size(368, 368), (736, 736));
    }

    #[test]
    fn upright_crop_keeps_pixels() {
        let img = RgbImage::from_fn(40, 30, |x, y| Rgb([x as u8, y as u8, 7]));
        let line = crop_line(&img, &[[5.0, 6.0], [25.0, 6.0], [25.0, 16.0], [5.0, 16.0]]);
        assert_eq!(line.dimensions(), (20, 10));
        assert_eq!(line.get_pixel(0, 0), &Rgb([5, 6, 7]));
        assert_eq!(line.get_pixel(19, 9), &Rgb([24, 15, 7]));
        // 竖排的转成横的：上面的转到左边
        let line = crop_line(&img, &[[5.0, 2.0], [10.0, 2.0], [10.0, 22.0], [5.0, 22.0]]);
        assert_eq!(line.dimensions(), (20, 5));
    }

    /// 真模型：`CHENOCR_PPOCR_DIR=模型目录 CHENOCR_TEST_OCR_IMAGE=图片 cargo test --lib --release -- --ignored smoke_ppocr --nocapture`
    #[test]
    #[ignore]
    fn smoke_ppocr() {
        let dir = PathBuf::from(std::env::var("CHENOCR_PPOCR_DIR").unwrap());
        let t = Instant::now();
        let mut model = Model::load(&dir).unwrap();
        println!("加载 {:?}，{} 个字", t.elapsed(), model.chars.len());
        for path in std::env::var("CHENOCR_TEST_OCR_IMAGE").unwrap().split(':') {
            let img = image::open(path).unwrap().to_rgba8();
            let t = Instant::now();
            let blocks = run(&mut model, &img).unwrap();
            println!("── {path} {}x{} {:?} {} 块", img.width(), img.height(), t.elapsed(), blocks.len());
            for b in &blocks {
                println!("{:.2} {:?} {}", b.score, b.quad[0].map(|v| v.round()), b.text);
            }
        }
    }
}
