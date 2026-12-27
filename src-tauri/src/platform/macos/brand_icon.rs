//! 运行时换程序坞里的图标（只影响正在运行的这个进程，不碰磁盘上的 .app）。

use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::{NSData, NSProcessInfo};
use tauri::{AppHandle, WebviewWindow};

use crate::brand_icon::DEFAULT;
use crate::brand_ids::VARIANTS;

/// 每款两份：原图给 macOS 13–15；macOS 26 起系统会给包里的图标重新套外形、加高光和阴影，运行时换上去的图
/// 没有这一道，所以另备一份系统画好的，和旁边别的图标摆在一起才一样
macro_rules! variant {
    ($id:literal) => {
        (
            include_bytes!(concat!("../../../icons/variants/", $id, "-mac.png")).as_slice(),
            include_bytes!(concat!("../../../icons/variants/", $id, "-mac26.png")).as_slice(),
        )
    };
}

/// 顺序和 `VARIANTS` 一致
const IMAGES: [(&[u8], &[u8]); VARIANTS.len()] = [
    variant!("blue"),
    variant!("black"),
    variant!("white"),
    variant!("classic"),
    variant!("orange"),
    variant!("pink"),
    variant!("gray"),
    variant!("wine"),
];

/// 换成第几款；None = 默认那款。主线程上调。
///
/// 默认那款也要给图，不能传空让系统「用回包里的」：程序坞自己记着这个程序以前的图标，
/// 从 0.3.5（默认是现在的「原版」）升上来的，传空显示的还是旧的那张
pub fn apply(_app: &AppHandle, variant: Option<usize>) {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("换程序坞图标要在主线程上做，这次没换");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let index = variant.or_else(|| VARIANTS.iter().position(|id| *id == DEFAULT));
    let image = index.and_then(|i| IMAGES.get(i)).and_then(|(plain, rendered)| {
        // 用旧 SDK 编出来的程序，在 macOS 26 上问到的是 16（系统跳过了 16–25 这些号）
        let new_look = NSProcessInfo::processInfo().operatingSystemVersion().majorVersion >= 16;
        let data = NSData::with_bytes(if new_look { rendered } else { plain });
        NSImage::initWithData(NSImage::alloc(), &data)
    });
    // SAFETY: 主线程上；图坏了是空，等于用包里的图标
    unsafe { app.setApplicationIconImage(image.as_deref()) };
}

/// macOS 的窗口没有自己的图标
pub fn apply_to_window(_window: &WebviewWindow, _variant: Option<usize>) {}

/// 系统菜单栏自己适配主题，无需替换程序坞图标。
pub fn refresh_taskbar(_app: &AppHandle, _variant: Option<usize>) -> bool {
    false
}

/// 菜单栏图标是单色的，不跟着换
pub fn tray(_variant: Option<usize>) -> Option<tauri::image::Image<'static>> {
    None
}
