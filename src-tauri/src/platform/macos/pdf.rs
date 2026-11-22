//! PDF 一页页渲染成位图（批量识字用）。
//!
//! 用系统 CoreGraphics 自带的 PDF 解析（`CGPDFDocument` → 位图上下文），不另加依赖。
//! 文档对象只在批量识字那条后台线程里用，不跨线程。

use std::path::Path;

use image::RgbaImage;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize, CFURL};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGInterpolationQuality, CGPDFBox, CGPDFDocument, CGPDFPage,
};

use crate::error::{AppError, AppResult};

pub struct PdfDocument(CFRetained<CGPDFDocument>);

impl PdfDocument {
    pub fn open(path: &Path) -> AppResult<Self> {
        let url = CFURL::from_file_path(path).ok_or_else(|| AppError::msg("打不开这个 PDF"))?;
        let doc = CGPDFDocument::with_url(Some(&url))
            .ok_or_else(|| AppError::msg("打不开这个 PDF（文件可能已损坏，或者不是 PDF）"))?;
        // 只限制打印 / 复制、打开密码为空的 PDF 系统会自己解开；要密码才能看的这里不问密码
        if CGPDFDocument::is_encrypted(Some(&doc)) && !CGPDFDocument::is_unlocked(Some(&doc)) {
            return Err(AppError::msg("这个 PDF 设了打开密码，先去掉密码再识别"));
        }
        Ok(Self(doc))
    }

    pub fn page_count(&self) -> usize {
        CGPDFDocument::number_of_pages(Some(&self.0))
    }

    fn page(&self, index: usize) -> AppResult<CFRetained<CGPDFPage>> {
        // CoreGraphics 的页码从 1 开始
        CGPDFDocument::page(Some(&self.0), index + 1)
            .ok_or_else(|| AppError::msg("PDF 里没有这一页"))
    }

    /// 这一页显示出来的大小（点，1/72 英寸）：按裁切框算，页面自带的旋转已经算进去了
    pub fn page_size(&self, index: usize) -> AppResult<(f64, f64)> {
        let page = self.page(index)?;
        let rect = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let (w, h) = (rect.size.width.abs(), rect.size.height.abs());
        if rotated(&page) {
            Ok((h, w))
        } else {
            Ok((w, h))
        }
    }

    /// 把这一页画成 `width`×`height` 的位图（白底、sRGB）。
    pub fn render_page(&self, index: usize, width: u32, height: u32) -> AppResult<RgbaImage> {
        if width == 0 || height == 0 {
            return Err(AppError::msg("这一页是空的"));
        }
        let page = self.page(index)?;
        let (pt_w, pt_h) = self.page_size(index)?;
        if pt_w < 1.0 || pt_h < 1.0 {
            return Err(AppError::msg("这一页是空的"));
        }
        let (w, h) = (width as usize, height as usize);
        let mut buf = vec![0u8; w * h * 4];
        // SAFETY: 读系统导出的常量
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        // SAFETY: 位图上下文直接写进 buf（行宽 w*4、h 行），上下文在 buf 被读之前就释放了，期间 buf 不移动
        let ctx = unsafe {
            CGBitmapContextCreate(
                buf.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                srgb.as_deref(),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .ok_or_else(|| AppError::msg("渲染 PDF 页面失败"))?;
        let c = Some(&*ctx);
        let full = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
        // 先铺白底：PDF 页面本身多半是透明的，识字引擎看透明底会把字当成黑底黑字
        CGContext::set_rgb_fill_color(c, 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(c, full);
        CGContext::set_interpolation_quality(c, CGInterpolationQuality::High);
        // 先按"像素 / 点"放大，再用系统给的变换把裁切框（连同页面自带的旋转）摆进整张图。
        // 系统的变换只会缩小不会放大，所以放大这一步得自己做
        CGContext::scale_ctm(c, w as f64 / pt_w, h as f64 / pt_h);
        let target = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(pt_w, pt_h));
        let transform =
            CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, target, 0, true);
        CGContext::concat_ctm(c, transform);
        // 裁切框外面的内容不画
        CGContext::clip_to_rect(c, CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox));
        CGContext::draw_pdf_page(c, Some(&page));
        drop(ctx);
        // 白底上画的，每个像素都不透明，预乘和不预乘一样
        RgbaImage::from_raw(width, height, buf).ok_or_else(|| AppError::msg("渲染 PDF 页面失败"))
    }
}

/// 页面带 90° / 270° 旋转：显示出来宽高要对调
fn rotated(page: &CGPDFPage) -> bool {
    CGPDFPage::rotation_angle(Some(page)).rem_euclid(180) == 90
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手写的一页 PDF（200×100 点）：左下角一个黑色方块（10,10 起、50×50）。
    /// xref 偏移不准没关系，CoreGraphics 会自己重建
    const PDF: &str = "%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >> endobj\n\
4 0 obj << /Length 27 >> stream\n0 0 0 rg 10 10 50 50 re f\nendstream endobj\n\
trailer << /Root 1 0 R >>\n%%EOF\n";

    #[test]
    fn renders_a_page_upright_on_white() {
        let path = std::env::temp_dir().join(format!("dato-pdf-test-{}.pdf", std::process::id()));
        std::fs::write(&path, PDF).unwrap();
        let doc = PdfDocument::open(&path).unwrap();
        assert_eq!(doc.page_count(), 1);
        assert_eq!(doc.page_size(0).unwrap(), (200.0, 100.0));
        let img = doc.render_page(0, 400, 200).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(img.dimensions(), (400, 200));
        // 方块在 PDF 的左下角 → 位图（第一行是顶上）里是左下角
        assert_eq!(img.get_pixel(60, 140).0, [0, 0, 0, 255]);
        assert_eq!(img.get_pixel(60, 40).0, [255, 255, 255, 255]);
        assert_eq!(img.get_pixel(300, 140).0, [255, 255, 255, 255]);
        assert!(doc.render_page(1, 10, 10).is_err());
    }

    #[test]
    fn rejects_files_that_are_not_pdf() {
        let path = std::env::temp_dir().join(format!("dato-pdf-bad-{}.pdf", std::process::id()));
        std::fs::write(&path, b"not a pdf").unwrap();
        assert!(PdfDocument::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
