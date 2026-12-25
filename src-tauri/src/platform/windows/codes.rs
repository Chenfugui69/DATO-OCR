//! 二维码 / 条码识别：rxing（ZXing 的 Rust 移植）。二维码、Data Matrix、PDF417、Aztec 和常见的一维条码
//! （EAN、UPC、Code 128、Code 39…）都认。rxing 没认出二维码时再拿 rqrr 试一遍（它对糊了、缺角的二维码宽容些）。

use image::RgbaImage;
use rxing::{BarcodeFormat, DecodeHints};

use crate::error::AppResult;
use crate::platform::ScannedCode;

/// 比这大的图（整块 4K 屏）不用 rxing 的"尽力找"模式：几百万像素上要好几秒
const TRY_HARDER_MAX_PIXELS: u32 = 2_500_000;

pub fn scan(image: &RgbaImage) -> AppResult<Vec<ScannedCode>> {
    let (w, h) = image.dimensions();
    if w == 0 || h == 0 {
        return Ok(Vec::new());
    }
    let started = std::time::Instant::now();
    let mut out: Vec<ScannedCode> = Vec::new();
    find(image, false, &mut out);
    if !out.iter().any(|c| c.kind == "QR") {
        for c in super::super::generic::scan_codes(image)? {
            if !out.iter().any(|o| o.text == c.text) {
                out.push(c);
            }
        }
    }
    // 深色网页上的码可能是黑底白格的，正着认不出来（macOS 的 Vision 认得）。漏了的话，带两步验证密钥的图
    // 会当成普通截图存进截图库
    find(image, true, &mut out);
    tracing::debug!(
        count = out.len(),
        pixels = w * h,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "识别二维码 / 条码"
    );
    Ok(out)
}

/// 用 rxing 找一遍，新找到的加进 `out`。`inverted`：黑白反过来找，这时只要二维码 ——
/// 一维码反着找，容易把深色界面上的线条、文字误认成条码
fn find(image: &RgbaImage, inverted: bool, out: &mut Vec<ScannedCode>) {
    let (w, h) = image.dimensions();
    let flip = if inverted { 255 } else { 0 };
    // 和常见的灰度公式一致（整数版）
    let luma: Vec<u8> = image
        .pixels()
        .map(|p| {
            ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000) as u8 ^ flip
        })
        .collect();
    let mut hints = DecodeHints {
        TryHarder: Some(w * h <= TRY_HARDER_MAX_PIXELS),
        PossibleFormats: inverted.then(|| [BarcodeFormat::QR_CODE].into_iter().collect()),
        ..DecodeHints::default()
    };
    // 没认出码时 rxing 报 NotFound，不算错
    if let Ok(results) = rxing::helpers::detect_multiple_in_luma_with_hints(luma, w, h, &mut hints)
    {
        for r in results {
            let text = r.getText().to_string();
            if text.is_empty()
                || out.iter().any(|c| c.text == text)
                || likely_noise(r.getBarcodeFormat(), &text)
            {
                continue;
            }
            let pts = r.getPoints();
            if pts.is_empty() {
                continue;
            }
            let x0 = pts
                .iter()
                .map(|p| f64::from(p.x))
                .fold(f64::INFINITY, f64::min);
            let x1 = pts
                .iter()
                .map(|p| f64::from(p.x))
                .fold(f64::NEG_INFINITY, f64::max);
            let mut y0 = pts
                .iter()
                .map(|p| f64::from(p.y))
                .fold(f64::INFINITY, f64::min);
            let mut y1 = pts
                .iter()
                .map(|p| f64::from(p.y))
                .fold(f64::NEG_INFINITY, f64::max);
            // 一维码只给扫描线的两头：按宽的四分之一往上下撑开，框才看得见
            if y1 - y0 < 4.0 {
                let pad = ((x1 - x0) * 0.12).max(6.0);
                y0 = (y0 - pad).max(0.0);
                y1 = (y1 + pad).min(f64::from(h));
            }
            out.push(ScannedCode {
                kind: format_name(r.getBarcodeFormat()).into(),
                text,
                x: x0,
                y: y0,
                width: (x1 - x0).max(1.0),
                height: (y1 - y0).max(1.0),
            });
        }
    }
}

/// 多半是把界面上的竖线、文字误认成的一维码，不是真的（350 张没有码的界面截图里冒出过 12 个，都是这两种）：
/// - UPC-E：只有几根线、校验也弱，一律不要。真用它的是北美的小包装，截图里几乎碰不到
/// - Codabar：没有校验，去掉起止符不足 4 位的不要（误认出来的都是「$$」）。真用它的（借书证、快递单、血袋）都比这长
fn likely_noise(format: &BarcodeFormat, text: &str) -> bool {
    match format {
        BarcodeFormat::UPC_E => true,
        BarcodeFormat::CODABAR => {
            // rxing 平时已经去掉了起止符（A 到 D），这里再认一遍，免得它哪天改了
            let ends = |c: char| matches!(c.to_ascii_uppercase(), 'A'..='D');
            text.trim_start_matches(ends).trim_end_matches(ends).chars().count() < 4
        }
        _ => false,
    }
}

/// 和 macOS 那边给的名字一致：QR、EAN-13、Code 128……
fn format_name(f: &BarcodeFormat) -> &'static str {
    match f {
        BarcodeFormat::QR_CODE
        | BarcodeFormat::MICRO_QR_CODE
        | BarcodeFormat::RECTANGULAR_MICRO_QR_CODE => "QR",
        BarcodeFormat::EAN_13 => "EAN-13",
        BarcodeFormat::EAN_8 => "EAN-8",
        BarcodeFormat::UPC_A => "UPC-A",
        BarcodeFormat::UPC_E => "UPC-E",
        BarcodeFormat::CODE_128 => "Code 128",
        BarcodeFormat::CODE_39 => "Code 39",
        BarcodeFormat::CODE_93 => "Code 93",
        BarcodeFormat::CODABAR => "Codabar",
        BarcodeFormat::ITF => "ITF",
        BarcodeFormat::DATA_MATRIX => "Data Matrix",
        BarcodeFormat::PDF_417 => "PDF417",
        BarcodeFormat::AZTEC => "Aztec",
        BarcodeFormat::MAXICODE => "MaxiCode",
        _ => "Barcode",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stray_barcodes_are_dropped() {
        for (format, text) in [
            (BarcodeFormat::UPC_E, "12899784"),
            (BarcodeFormat::CODABAR, "$$"),
            (BarcodeFormat::CODABAR, "A$$B"),
            (BarcodeFormat::CODABAR, "123"),
        ] {
            assert!(likely_noise(&format, text), "{text}");
        }
        for (format, text) in [
            (BarcodeFormat::CODABAR, "1234"),
            (BarcodeFormat::CODABAR, "A21234567890B"),
            (BarcodeFormat::EAN_8, "12345670"),
            (BarcodeFormat::CODE_128, "$$"),
            (BarcodeFormat::QR_CODE, "1"),
        ] {
            assert!(!likely_noise(&format, text), "{text}");
        }
    }

    /// 真机烟雾测试：`CHENOCR_SMOKE_CODES=条码图片 cargo test -- --ignored smoke_scan_barcodes --nocapture`
    #[test]
    #[ignore]
    fn smoke_scan_barcodes() {
        let path = std::env::var("CHENOCR_SMOKE_CODES").unwrap();
        let image = image::open(&path).unwrap().to_rgba8();
        let codes = scan(&image).unwrap();
        println!("{codes:?}");
        assert!(!codes.is_empty());
    }
}
