//! 取应用图标（剪贴板来源应用显示用，规格 05 §1.6）。

use std::path::Path;

use image::RgbaImage;
use objc2::rc::{autoreleasepool, Retained};
use objc2_app_kit::{NSImage, NSWorkspace};
use objc2_foundation::NSString;

use super::{geometry, util};

/// 剪贴板卡片标题栏里的图标有 40 多点，Retina 屏上就是 80–100 像素；按 256 取，缩小显示才清楚
const ICON_SIZE: u32 = 256;

/// `path` 是 .app 的路径（见 `window_enum::app_info_of`）。
pub fn extract(path: &Path) -> Option<RgbaImage> {
    pixels(&NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&path.to_string_lossy())))
}

/// 见 `platform::extension_icon`。`iconForFile` 对已经不在了的文件给的是一张空白纸，按扩展名问才对得上
pub fn of_extension(ext: &str) -> Option<RgbaImage> {
    autoreleasepool(|_| {
        // 新写法 iconForContentType 要多带一个类型库，结果一样（png、pdf、docx、zip、不认识的都比过）
        #[allow(deprecated)]
        pixels(&NSWorkspace::sharedWorkspace().iconForFileType(&NSString::from_str(ext)))
    })
}

fn pixels(icon: &NSImage) -> Option<RgbaImage> {
    let mut rect = geometry::rect(0.0, 0.0, f64::from(ICON_SIZE), f64::from(ICON_SIZE));
    // SAFETY: 建议矩形是栈上的变量；图标里有多种尺寸，系统按这个矩形挑最接近的一份。
    let cg = unsafe { icon.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    util::rgba_from_cgimage(
        Retained::as_ptr(&cg).cast_mut().cast(),
        ICON_SIZE,
        ICON_SIZE,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 按扩展名问到的和拿真文件问到的是同一张：文件删了、在网络盘上也不会变成白纸
    #[test]
    fn icon_by_extension_is_the_real_one() {
        for ext in ["png", "pdf", "zip"] {
            let file = std::env::temp_dir().join(format!("dato-icon-{}.{ext}", uuid::Uuid::new_v4()));
            std::fs::write(&file, "x").unwrap();
            let real = extract(&file);
            std::fs::remove_file(&file).unwrap();
            assert!(real.is_some() && of_extension(ext) == real, "{ext}");
        }
    }
}
