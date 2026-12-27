//! 图里的两步验证二维码不往外漏：谁拿到那张图，扫一下就能一直生成用户的验证码。
//!
//! 所以带着它的图：不进截图库、不进剪贴板历史（也就不会同步、不会被 MCP 读到）；复制出去带上「别记」的标记；
//! 识字前先抹掉（识字记录会存原图）；上传、交给 AI 之前先问一句。
//!
//! 截图一开始遮罩就会自动扫整屏，扫到的位置记在会话里（[`SessionMarks`]），完成时马上知道选区里有没有。
//! 自动扫关着、还没扫完、码太小没扫到时不知道，等存之前在后台再扫一遍（[`secret_rects`]），不拖慢「复制」。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};

use image::RgbaImage;
use parking_lot::Mutex;
use tauri::AppHandle;

use super::uri;
use crate::platform::{self, MonitorId, PhysicalRect, ScannedCode};
use crate::{i18n, wm};

/// 长截图按这么高一段一段地扫：整张给系统的话会先缩小，码就糊了
const TILE: u32 = 4000;
/// 段和段叠这么多：码正好压在接缝上时，总有一段里是完整的
const OVERLAP: u32 = 1200;
/// 码的四周多抹一圈：扫码给的框贴着码的边，留着边角也可能认得出
const MARGIN: i32 = 12;

// ───────────────────────── 扫一张图 ─────────────────────────

/// 最近扫过的几张图的结果。一次复制会有两处要问（存截图库、进剪贴板历史），图是同一张，只扫一遍；
/// 扫的时候拿着这把锁，后来的那个等结果，不重复干活
static SEEN: Mutex<VecDeque<(u64, Vec<PhysicalRect>)>> = Mutex::new(VecDeque::new());
const SEEN_MAX: usize = 4;

/// 图里两步验证的二维码在哪（没有就是空的）。要几十到几百毫秒，只在后台线程上调
pub fn secret_rects(image: &RgbaImage) -> Vec<PhysicalRect> {
    let key = fingerprint(image);
    let mut seen = SEEN.lock();
    if let Some((_, rects)) = seen.iter().find(|(k, _)| *k == key) {
        return rects.clone();
    }
    let started = std::time::Instant::now();
    let rects = scan(image);
    tracing::debug!(
        found = rects.len(),
        width = image.width(),
        height = image.height(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "查图里有没有两步验证的二维码"
    );
    seen.push_back((key, rects.clone()));
    while seen.len() > SEEN_MAX {
        seen.pop_front();
    }
    rects
}

pub fn has_secret(image: &RgbaImage) -> bool {
    !secret_rects(image).is_empty()
}

fn scan(image: &RgbaImage) -> Vec<PhysicalRect> {
    let mut out = Vec::new();
    for (top, height) in tiles(image.height()) {
        let part;
        let tile = if height == image.height() {
            image
        } else {
            part = image::imageops::crop_imm(image, 0, top, image.width(), height).to_image();
            &part
        };
        match platform::scan_codes(tile) {
            Ok(codes) => out.extend(
                codes
                    .iter()
                    .filter(|c| uri::is_otpauth(&c.text))
                    .map(|c| rect_of(c, 0, top as i32)),
            ),
            Err(err) => tracing::warn!("查图里的二维码失败：{err}"),
        }
    }
    out
}

/// 一张图分成几段（从哪儿起、多高）
fn tiles(height: u32) -> Vec<(u32, u32)> {
    if height <= TILE + OVERLAP {
        return vec![(0, height)];
    }
    let mut out = Vec::new();
    let mut top = 0;
    loop {
        let h = TILE.min(height - top);
        out.push((top, h));
        if top + h >= height {
            return out;
        }
        top += TILE - OVERLAP;
    }
}

fn rect_of(code: &ScannedCode, dx: i32, dy: i32) -> PhysicalRect {
    let (x0, y0) = (code.x.floor() as i32 - MARGIN, code.y.floor() as i32 - MARGIN);
    let (x1, y1) = (
        (code.x + code.width).ceil() as i32 + MARGIN,
        (code.y + code.height).ceil() as i32 + MARGIN,
    );
    PhysicalRect::new(x0 + dx, y0 + dy, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32)
}

/// 认同一张图用。只在内存里用一下，不需要密码学强度，要快：4K 的图几毫秒
pub(crate) fn fingerprint(image: &RgbaImage) -> u64 {
    const K: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut hash = (u64::from(image.width()) << 32 | u64::from(image.height())).wrapping_mul(K);
    for chunk in image.as_raw().chunks_exact(8) {
        let word = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
    }
    hash
}

/// 把图里的两步验证二维码涂掉（识字前用：识字记录里会存这张图）。返回涂了没有
pub fn redact(image: &mut RgbaImage) -> bool {
    let rects = secret_rects(image);
    for rect in &rects {
        fill(image, *rect);
    }
    !rects.is_empty()
}

/// 存成文件的图（识字记录里的那张）：有的话抹掉再存回去。在后台线程上调
pub fn redact_file(path: &std::path::Path) {
    let done = crate::imaging::load(path).and_then(|mut image| {
        if !redact(&mut image) {
            return Ok(false);
        }
        super::backup::write_atomic(path, &crate::imaging::encode_png(&image)?)?;
        Ok(true)
    });
    match done {
        Ok(true) => tracing::info!("存下来的图里有两步验证的二维码，抹掉了"),
        Ok(false) => {}
        // 图可能刚被用户删了
        Err(err) => tracing::debug!("查存下来的图里有没有两步验证的二维码失败：{err}"),
    }
}

/// 涂成一整块浅灰：不留一点原来的明暗
fn fill(image: &mut RgbaImage, rect: PhysicalRect) {
    let whole = PhysicalRect::new(0, 0, image.width(), image.height());
    let Some(r) = rect.intersect(&whole) else { return };
    for y in r.y as u32..r.y as u32 + r.height {
        for x in r.x as u32..r.x as u32 + r.width {
            image.put_pixel(x, y, image::Rgba([0xe6, 0xe7, 0xea, 0xff]));
        }
    }
}

// ───────────────────────── 截图会话 ─────────────────────────

#[derive(Default)]
struct Marks {
    /// 整块屏都扫过了：没扫到的地方可以当作没有
    whole: bool,
    rects: Vec<PhysicalRect>,
}

/// 这次截图里已经扫到的两步验证二维码的位置，按屏幕记（本屏局部物理坐标）。只记位置，不记内容
#[derive(Default)]
pub struct SessionMarks(Mutex<HashMap<MonitorId, Marks>>);

impl SessionMarks {
    /// 刚扫完一块（`area`：扫的是哪儿；`codes` 的坐标已经是本屏的）
    pub fn note(&self, monitor: MonitorId, screen: (u32, u32), area: PhysicalRect, codes: &[ScannedCode]) {
        let whole = area.x <= 0
            && area.y <= 0
            && area.x + area.width as i32 >= screen.0 as i32
            && area.y + area.height as i32 >= screen.1 as i32;
        let mut marks = self.0.lock();
        let marks = marks.entry(monitor).or_default();
        marks.whole |= whole;
        for code in codes.iter().filter(|c| uri::is_otpauth(&c.text)) {
            let rect = rect_of(code, 0, 0);
            if !marks.rects.contains(&rect) {
                marks.rects.push(rect);
            }
        }
    }

    /// 这几个选区里有没有。还没扫完是 None
    pub fn known(&self, monitor: MonitorId, selections: &[PhysicalRect]) -> Option<bool> {
        let marks = self.0.lock();
        let marks = marks.get(&monitor)?;
        let hit = marks
            .rects
            .iter()
            .any(|r| selections.iter().any(|s| s.intersect(r).is_some()));
        (hit || marks.whole).then_some(hit)
    }
}

// ───────────────────────── 完成截图时 ─────────────────────────

/// 图要交到别处去了（识字存档、自动存文件、上传、AI）：还不知道有没有，就扫一遍再说。
/// `known` 是遮罩自动扫码时已经知道的（[`SessionMarks::known`]）
pub fn must_know(image: &RgbaImage, known: Option<bool>) -> bool {
    known.unwrap_or_else(|| has_secret(image))
}

/// 图上画过东西、剪过形状：框到了二维码，也可能已经被盖掉了。以最后那张图为准再看一眼
pub fn recheck(image: &RgbaImage, known: Option<bool>, edited: bool) -> Option<bool> {
    if edited && known == Some(true) {
        Some(has_secret(image))
    } else {
        known
    }
}

/// 图里有密钥、要发到别处去：先问用户。会一直等到用户点了为止，不能在主线程上调。
/// 默认按钮是不发，直接关掉也是不发
pub fn confirm_send(app: &AppHandle) -> bool {
    let ok = platform::ask_risky(
        app,
        &i18n::text("图里有两步验证的密钥"),
        &i18n::text("发出去后，别人扫一下就能拿到你的验证码。确定要发吗？"),
        &i18n::text("仍然发送"),
        &i18n::text("取消"),
    );
    tracing::info!(ok, "图里有两步验证的二维码，问过用户要不要发出去");
    ok
}

/// 告诉用户这张图没有存下来。一次复制可能从两处走到这里，隔得近的只说一次
pub fn tell_kept_out(app: &AppHandle) {
    static LAST: AtomicI64 = AtomicI64::new(0);
    let now = crate::storage::now_ms();
    if now - LAST.swap(now, Ordering::SeqCst) < 4000 {
        return;
    }
    wm::toast(app, "info", "图里有两步验证的二维码，没有存进截图库和剪贴板历史");
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "otpauth://totp/Example:alice?secret=JBSWY3DPEHPK3PXP&issuer=Example";

    /// 白底上画一个二维码，左上角在 (x, y)
    fn draw(image: &mut RgbaImage, text: &str, x: u32, y: u32, unit: u32) -> u32 {
        let code = qrcode::QrCode::new(text).unwrap();
        let size = code.width() as u32;
        for (i, dark) in code.to_colors().iter().enumerate() {
            let (cx, cy) = (i as u32 % size, i as u32 / size);
            let v = if *dark == qrcode::Color::Dark { 0 } else { 255 };
            for dy in 0..unit {
                for dx in 0..unit {
                    image.put_pixel(x + cx * unit + dx, y + cy * unit + dy, image::Rgba([v, v, v, 255]));
                }
            }
        }
        size * unit
    }

    fn page(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255]))
    }

    #[test]
    fn finds_the_code_and_wipes_it() {
        let mut image = page(900, 700);
        let side = draw(&mut image, LINK, 200, 150, 5);
        let rects = secret_rects(&image);
        assert_eq!(rects.len(), 1);
        let r = rects[0];
        assert!(r.x <= 200 && r.y <= 150);
        assert!(r.x + r.width as i32 >= 200 + side as i32 && r.y + r.height as i32 >= 150 + side as i32, "{r:?}");
        assert!(redact(&mut image));
        assert!(!has_secret(&image));
        assert!(platform::scan_codes(&image).unwrap().is_empty());
    }

    /// 从一张真的二维码图开始：系统认码 → 收掉密钥、给名字 → 按编号取回来，密钥一个字节不差
    #[test]
    fn from_a_picture_to_an_account() {
        // 谷歌验证器导出的那种（别人公开的示例）、中文名字、转义过的
        for (text, issuer) in [
            (LINK, "Example"),
            ("otpauth://totp/%E5%85%AC%E5%8F%B8:me?secret=JBSWY3DPEHPK3PXP", "公司"),
            ("otpauth-migration://offline?data=CjEKCkhlbGxvId6tvu8SGEV4YW1wbGU6YWxpY2VAZ29vZ2xlLmNvbRoHRXhhbXBsZTAC", "Example"),
        ] {
            let mut image = page(900, 700);
            draw(&mut image, text, 120, 90, 6);
            let views = crate::totp::shield(platform::scan_codes(&image).unwrap());
            assert_eq!(views.len(), 1, "{text}");
            assert_eq!(views[0].code.text, "");
            let otp = views[0].otp.clone().unwrap();
            assert_eq!(otp.entries[0].issuer, issuer);
            let kept = crate::totp::draft::get(&otp.token).unwrap();
            assert_eq!(kept.entries[0].secret.bytes(), b"Hello!\xde\xad\xbe\xef");
            crate::totp::draft_forget(&otp.token);
        }
    }

    /// 深色网页上黑白反过来的码：手机扫得出来，这里也得认得（Windows 的扫码库正着找认不出）
    #[test]
    fn inverted_codes_are_caught_too() {
        let mut image = page(700, 600);
        draw(&mut image, LINK, 100, 100, 6);
        for p in image.pixels_mut() {
            p.0 = [255 - p.0[0], 255 - p.0[1], 255 - p.0[2], 255];
        }
        assert!(redact(&mut image));
        assert!(!has_secret(&image));
    }

    #[test]
    fn ordinary_codes_are_left_alone() {
        let mut image = page(700, 600);
        draw(&mut image, "https://example.com/", 100, 100, 6);
        assert!(!has_secret(&image));
        let before = image.clone();
        assert!(!redact(&mut image));
        assert_eq!(image, before);
    }

    #[test]
    fn long_pictures_are_scanned_in_pieces() {
        assert_eq!(tiles(900), [(0, 900)]);
        assert_eq!(tiles(5200), [(0, 5200)]);
        for height in [5201, 8000, 20_000, 33_333] {
            let parts = tiles(height);
            assert_eq!(parts[0].0, 0);
            let last = parts[parts.len() - 1];
            assert_eq!(last.0 + last.1, height);
            // 任何一块 1200 高的地方都完整地落在某一段里
            for y in (0..height - OVERLAP).step_by(97) {
                assert!(parts.iter().any(|(t, h)| *t <= y && y + OVERLAP <= t + h), "{height} {y}");
            }
        }
        // 码压在第一段的边上
        let mut image = page(700, 9000);
        draw(&mut image, LINK, 100, 3900, 5);
        assert!(!secret_rects(&image).is_empty());
        assert!(redact(&mut image));
        assert!(!has_secret(&image));
    }

    #[test]
    fn a_session_knows_where_the_code_is() {
        let marks = SessionMarks::default();
        let screen = (1000, 800);
        let main = MonitorId(1);
        let sel = |x, y, w, h| [PhysicalRect::new(x, y, w, h)];
        let code = |text: &str| ScannedCode {
            kind: "QR".into(),
            text: text.into(),
            x: 300.0,
            y: 300.0,
            width: 100.0,
            height: 100.0,
        };
        assert_eq!(marks.known(main, &sel(0, 0, 1000, 800)), None);
        // 只扫了选区，没扫到：别处有没有还不知道
        marks.note(main, screen, PhysicalRect::new(0, 0, 200, 200), &[]);
        assert_eq!(marks.known(main, &sel(0, 0, 100, 100)), None);
        // 整屏扫完了
        marks.note(main, screen, PhysicalRect::new(0, 0, 1000, 800), &[code(LINK), code("https://a.com")]);
        assert_eq!(marks.0.lock()[&main].rects.len(), 1, "普通的二维码不算");
        assert_eq!(marks.known(main, &sel(0, 0, 200, 200)), Some(false));
        assert_eq!(marks.known(main, &sel(380, 380, 200, 200)), Some(true));
        // 几个选区里有一个框到了
        let many = [PhysicalRect::new(0, 0, 50, 50), PhysicalRect::new(350, 350, 10, 10)];
        assert_eq!(marks.known(main, &many), Some(true));
        // 别的屏幕没扫过
        assert_eq!(marks.known(MonitorId(2), &sel(380, 380, 200, 200)), None);
    }

    #[test]
    fn covering_the_code_makes_the_picture_safe() {
        let mut image = page(700, 600);
        let side = draw(&mut image, LINK, 100, 100, 5);
        assert_eq!(recheck(&image, Some(true), true), Some(true));
        assert!(must_know(&image, None));
        // 没扫完的时候不在这里扫：复制不能为它等
        assert_eq!(recheck(&image, None, true), None);
        // 用户自己打了码
        fill(&mut image, PhysicalRect::new(90, 90, side + 20, side + 20));
        assert_eq!(recheck(&image, Some(true), true), Some(false));
        // 没画过东西：框到了就算，哪怕只框到一半（别人的扫码器可能还认得出）
        assert_eq!(recheck(&image, Some(true), false), Some(true));
        assert!(!must_know(&image, None));
    }
}
