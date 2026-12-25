//! 系统自带的文字识别（Vision 框架）。
//!
//! macOS 上这就是主力引擎：离线、零体积、中英文混排的准确率很高，不需要再带一个
//! RapidOCR。每个结果是一行文字和它的包围盒。

use image::RgbaImage;
use objc2::rc::{autoreleasepool, Retained};
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

use super::util;
use crate::error::{AppError, AppResult};
use crate::platform::SysOcrLine;

/// 识别语言，排前面的优先。简体中文的模型同时认英文和数字。
const LANGUAGES: [&str; 3] = ["zh-Hans", "zh-Hant", "en-US"];

pub fn available() -> bool {
    true
}

/// 又高又窄的图（长截图）要竖着切成几块分别认。Vision 对这种图很不可靠：实测 1601×13500 一行都不给、
/// 也不报错（长截图识字成了"没有识别出文字"），1601×6642 的一块里也会整段漏掉十几行；
/// 高不超过宽的两倍左右时稳定。只切高度超过 `TILE_FROM` 且高宽比超过 2 的图，普通截图不受影响
const TILE_FROM: u32 = 4096;
/// 每块至少这么高（很窄的长图按宽的两倍切会切得太碎）
const TILE_MIN: u32 = 2048;
/// 每块最多这么多像素（很宽的长图按宽的两倍切会太大）
const MAX_TILE_PIXELS: u64 = 8_000_000;
/// 相邻两块重叠的高度：一行字落在接缝上时，总有一块把它完整地包进去
const TILE_OVERLAP: u32 = 240;

pub fn recognize(image: &RgbaImage) -> AppResult<Vec<SysOcrLine>> {
    let (w, h) = image.dimensions();
    let tile = tile_height(w, h);
    if tile >= h {
        return recognize_one(image);
    }
    let mut lines = Vec::new();
    let mut top = 0u32;
    loop {
        let bottom = (top + tile).min(h);
        let part = image::imageops::crop_imm(image, 0, top, w, bottom - top).to_image();
        // 重叠区里的行两块都会认到：每块只要中心落在自己"管"的那一段里的（上下各让出半个重叠区，首尾块除外）
        let keep_from = if top == 0 { 0.0 } else { f64::from(top + TILE_OVERLAP / 2) };
        let keep_to = if bottom == h { f64::from(h) } else { f64::from(bottom - TILE_OVERLAP / 2) };
        for mut line in recognize_one(&part)? {
            line.y += f64::from(top);
            let center = line.y + line.height / 2.0;
            if center >= keep_from && center < keep_to {
                lines.push(line);
            }
        }
        if bottom == h {
            break;
        }
        top = bottom - TILE_OVERLAP;
    }
    Ok(lines)
}

/// 每块多高：不用切时返回图高
fn tile_height(w: u32, h: u32) -> u32 {
    if w == 0 || h <= TILE_FROM || h <= w.saturating_mul(2) {
        return h;
    }
    let by_pixels = (MAX_TILE_PIXELS / u64::from(w)).min(u64::from(u32::MAX)) as u32;
    let rows = w.saturating_mul(2).max(TILE_MIN).min(by_pixels);
    // 宽到一块装不下几行的不切（切了也没用，还会切出一堆细条）
    if rows < TILE_OVERLAP * 4 {
        return h;
    }
    rows
}

fn recognize_one(image: &RgbaImage) -> AppResult<Vec<SysOcrLine>> {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let cg = util::cgimage_from_rgba(image, true).ok_or_else(|| AppError::msg("图片转换失败"))?;
    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        let languages: Vec<Retained<NSString>> =
            LANGUAGES.iter().map(|l| NSString::from_str(l)).collect();
        request.setRecognitionLanguages(&NSArray::from_retained_slice(&languages));

        // SAFETY: cg 是有效的 CGImage，处理器创建时会持有它。
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &*cg.0.cast_const().cast(),
                &NSDictionary::new(),
            )
        };
        let requests: Retained<NSArray<VNRequest>> =
            NSArray::from_slice(&[&**request as &VNRequest]);
        handler
            .performRequests_error(&requests)
            .map_err(|err| AppError::msg(format!("识别失败：{}", err.localizedDescription())))?;

        let mut lines = Vec::new();
        for observation in request.results().iter().flat_map(|r| r.iter()) {
            let Some(best) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            // 包围盒是 0–1 的比例坐标，原点在左下角
            let b = unsafe { observation.boundingBox() };
            lines.push(SysOcrLine {
                text,
                x: b.origin.x * w,
                y: (1.0 - b.origin.y - b.size.height) * h,
                width: b.size.width * w,
                height: b.size.height * h,
                confidence: best.confidence(),
            });
        }
        Ok(lines)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn tall_images_are_tiled() {
        // 普通截图、不太高的图整张认
        assert_eq!(super::tile_height(2560, 1600), 1600);
        assert_eq!(super::tile_height(1200, 3800), 3800);
        assert_eq!(super::tile_height(3000, 5000), 5000);
        // 长截图切块：大约宽的两倍高，每块不超过像素上限
        assert_eq!(super::tile_height(1601, 13897), 3202);
        assert_eq!(super::tile_height(400, 20000), super::TILE_MIN);
        assert!(u64::from(super::tile_height(3800, 32000)) * 3800 <= super::MAX_TILE_PIXELS);
        // 宽到一块装不下几行的不切
        assert_eq!(super::tile_height(20000, 50000), 50000);
    }

    /// 真机烟雾测试：`CHENOCR_SMOKE_IMAGE=图片路径 cargo test -- --ignored smoke_recognize --nocapture`
    #[test]
    #[ignore]
    fn smoke_recognize() {
        let path = std::env::var("CHENOCR_SMOKE_IMAGE").unwrap();
        let image = image::open(&path).unwrap().to_rgba8();
        let started = std::time::Instant::now();
        let lines = super::recognize(&image).unwrap();
        println!(
            "{} lines in {}ms ({}x{})",
            lines.len(),
            started.elapsed().as_millis(),
            image.width(),
            image.height()
        );
        for l in &lines {
            println!(
                "[{:.0},{:.0} {:.0}x{:.0}] {}",
                l.x, l.y, l.width, l.height, l.text
            );
        }
        assert!(!lines.is_empty());
    }
}
