//! 二维码图片都是现画的，密钥是编的。`photo` 照着「拿另一台手机对着屏幕翻拍」来：透视、歪着、明暗不匀、
//! 屏幕的摩尔纹、噪点，最后压成 JPEG。

use super::*;
use crate::totp::uri::tests::export;

const LINK: &str = "otpauth://totp/GitHub:octocat?secret=JBSWY3DPEHPK3PXP&issuer=GitHub";

/// 一份只有自己用的临时目录，用完删掉
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("dato-totp-images-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> Source {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        Source::File(path)
    }

    fn png(&self, name: &str, image: &RgbaImage) -> Source {
        self.file(name, &imaging::encode_png(image).unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 白底二维码，四周留四格白边，一格 `unit` 像素
fn qr(text: &str, unit: u32) -> RgbaImage {
    let code = qrcode::QrCode::new(text).unwrap();
    let size = code.width() as u32;
    let dark = code.to_colors();
    RgbaImage::from_fn((size + 8) * unit, (size + 8) * unit, |x, y| {
        let (cx, cy) = ((x / unit).wrapping_sub(4), (y / unit).wrapping_sub(4));
        let on = cx < size && cy < size && dark[(cy * size + cx) as usize] == qrcode::Color::Dark;
        let v = if on { 0 } else { 255 };
        image::Rgba([v, v, v, 255])
    })
}

struct Shot {
    size: (u32, u32),
    /// 二维码（带白边）左上角在照片的哪儿、边长多少
    at: (f64, f64),
    side: f64,
    /// 歪了多少度
    tilt: f64,
    /// 摩尔纹多重（0–1）
    moire: f64,
}

/// 翻拍出来的照片
fn photo(text: &str, shot: &Shot) -> RgbaImage {
    let code = qr(text, 8);
    let n = f64::from(code.width());
    let (sin, cos) = shot.tilt.to_radians().sin_cos();
    let (w, h) = shot.size;
    let mut seed = 0x9e37_79b9u32;
    RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        // 绕二维码中间转，再让一边近一边远
        let half = shot.side / 2.0;
        let (dx, dy) = (fx - shot.at.0 - half, fy - shot.at.1 - half);
        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
        let depth = 1.0 + 0.12 * v / shot.side;
        let (u, v) = ((u * depth + half) / shot.side * n, (v * depth + half) / shot.side * n);
        // 码外面是一张有花纹的桌面
        let mut light = if u >= 0.0 && v >= 0.0 && u < n && v < n {
            25.0 + f64::from(code.get_pixel(u as u32, v as u32)[0]) * 0.8
        } else {
            95.0 + 30.0 * ((fx / 37.0).sin() + (fy / 53.0).cos())
        };
        // 一边亮一边暗
        light *= 0.7 + 0.3 * fx / f64::from(w);
        let wave = |k: f64| 1.0 + 0.5 * shot.moire * ((fx * 2.1 + fy * 0.23 + k).sin() * (fy * 1.9 - fx * 0.17 + k).cos());
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let noise = f64::from(seed % 25) - 12.0;
        let c = |k| (light * wave(k) + noise).clamp(0.0, 255.0) as u8;
        image::Rgba([c(0.0), c(2.1), c(4.2), 255])
    })
}

/// 往 JPEG 里写上拍照方向（EXIF 0x0112），像素不动
fn with_orientation(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let tiff = [
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".as_slice(),
        &[orientation, 0, 0, 0, 0, 0, 0],
    ]
    .concat();
    let len = (tiff.len() + 2) as u16;
    [&jpeg[..2], &[0xff, 0xe1], &len.to_be_bytes(), &tiff, &jpeg[2..]].concat()
}

fn names(found: &Found) -> Vec<&str> {
    let scan = found.scan.as_ref().expect("认到了");
    scan.entries.iter().map(|e| e.account.as_str()).collect()
}

fn forget(found: &Found) {
    draft::forget(&found.scan.as_ref().unwrap().token);
}

#[test]
fn from_a_file_to_a_draft() {
    let dir = Dir::new();
    let found = read(vec![dir.png("网站.png", &qr(LINK, 6))], None);
    assert_eq!(found.failed, []);
    let scan = found.scan.as_ref().unwrap();
    assert_eq!((scan.entries[0].issuer.as_str(), names(&found)), ("GitHub", vec!["octocat"]));
    assert_eq!((scan.batch, scan.missing.len()), (None, 0));
    assert_eq!(draft::get(&scan.token).unwrap().entries[0].secret.bytes(), b"Hello!\xde\xad\xbe\xef");
    // 给页面的里面没有密钥、没有二维码原文
    let json = serde_json::to_string(&found).unwrap();
    assert!(!json.contains("JBSWY3DPEHPK3PXP") && !json.contains("otpauth"), "{json}");
    assert!(!format!("{found:?}").contains("JBSWY3DPEHPK3PXP"));
    forget(&found);
}

#[test]
fn an_export_in_several_pictures() {
    let dir = Dir::new();
    let page = |index: u64| qr(&export(&[&format!("a{index}"), &format!("b{index}")], 42, index, 3), 6);
    // 只拖了第三张和第一张：照手机上的次序排，说得出少了第二张
    let found = read(vec![dir.png("3.png", &page(2)), dir.png("1.png", &page(0))], None);
    assert_eq!(names(&found), ["a0", "b0", "a2", "b2"]);
    let first = found.scan.unwrap();
    assert_eq!(first.batch, None);
    assert_eq!(first.missing, [uri::Missing { pages: vec![2], total: 3 }]);

    // 确认框还开着，又把少的那张拖进来（第一张也又拖了一遍）：并进同一份，旧的那份丢掉
    let found = read(vec![dir.png("1.png", &page(0)), dir.png("2.png", &page(1))], Some(&first.token));
    assert_eq!(names(&found), ["a0", "b0", "a2", "b2", "a1", "b1"]);
    let all = found.scan.as_ref().unwrap();
    assert_eq!(all.missing, []);
    assert!(draft::get(&first.token).is_none());

    // 什么都没认到：开着的那份不动
    let none = read(vec![dir.png("空.png", &RgbaImage::from_pixel(300, 300, image::Rgba([255; 4])))], Some(&all.token));
    assert!(none.scan.is_none());
    assert!(draft::get(&all.token).is_some());

    // 那一份已经加好了、过期了：另起一份
    let gone = all.token.clone();
    draft::forget(&gone);
    let again = read(vec![dir.png("2.png", &page(1))], Some(&gone));
    assert_eq!(names(&again), ["a1", "b1"]);
    let scan = again.scan.as_ref().unwrap();
    assert_eq!((scan.batch, &scan.missing[0].pages), (Some((2, 3)), &vec![1, 3]));
    forget(&again);
}

/// 几张拼在一张长图里（手机上拼的长截图）
#[test]
fn several_codes_in_one_picture() {
    let codes: Vec<RgbaImage> = (0..3).map(|i| qr(&export(&[&format!("n{i}")], 9, i, 3), 6)).collect();
    let (w, h) = codes[0].dimensions();
    let mut page = RgbaImage::from_pixel(w + 200, (h + 300) * 3, image::Rgba([255; 4]));
    for (i, code) in codes.iter().enumerate() {
        imageops::replace(&mut page, code, 100, 100 + i as i64 * i64::from(h + 300));
    }
    let found = read(vec![Source::Image(page)], None);
    assert_eq!(names(&found), ["n0", "n1", "n2"]);
    assert_eq!(found.scan.as_ref().unwrap().missing, []);
    forget(&found);
}

#[test]
fn photos_of_a_screen() {
    let ten: Vec<String> = (0..10).map(|i| format!("alice{i}@example.com")).collect();
    let ten: Vec<&str> = ten.iter().map(String::as_str).collect();
    let dense = export(&ten, 1, 0, 1);
    let shots = [
        ("正着、清楚", LINK, Shot { size: (3024, 4032), at: (700.0, 1200.0), side: 1500.0, tilt: 0.0, moire: 0.2 }),
        ("歪着", LINK, Shot { size: (4032, 3024), at: (1300.0, 700.0), side: 1300.0, tilt: 23.0, moire: 0.4 }),
        ("只占一个角", LINK, Shot { size: (4032, 3024), at: (3300.0, 2350.0), side: 420.0, tilt: -8.0, moire: 0.3 }),
        ("倒着、摩尔纹很重", LINK, Shot { size: (4032, 3024), at: (1200.0, 800.0), side: 1400.0, tilt: 184.0, moire: 1.0 }),
        ("十个账号", &dense, Shot { size: (3024, 4032), at: (500.0, 900.0), side: 2000.0, tilt: 5.0, moire: 0.4 }),
        ("十个账号、离得远", &dense, Shot { size: (4032, 3024), at: (300.0, 1500.0), side: 1000.0, tilt: -12.0, moire: 0.3 }),
    ];
    let dir = Dir::new();
    for (what, text, shot) in &shots {
        let jpeg = imaging::encode_jpeg(&photo(text, shot), 82).unwrap();
        // 手机竖着拍的：像素横着存，另外记一个方向
        for (orientation, bytes) in [(1, jpeg.clone()), (6, with_orientation(&jpeg, 6))] {
            let started = Instant::now();
            let found = read(vec![dir.file("IMG.JPG", &bytes)], None);
            let took = started.elapsed();
            assert_eq!(found.failed, [], "{what}，方向 {orientation}");
            assert_eq!(names(&found).len(), if *text == LINK { 1 } else { 10 }, "{what}");
            assert!(took < TIME_LIMIT, "{what} 用了 {took:?}");
            println!("{what}，方向 {orientation}：{took:?}");
            forget(&found);
        }
    }
}

#[test]
fn small_and_odd_pictures() {
    // 一格两个像素的小图；没留白边的；透明底的；深色界面里黑白反过来的
    let tiny = qr(LINK, 2);
    let full = qr(LINK, 6);
    let edge = 4 * 6;
    let tight = imageops::crop_imm(&full, edge, edge, full.width() - edge * 2, full.height() - edge * 2).to_image();
    let mut clear = full.clone();
    let mut dark = full.clone();
    for (c, d) in clear.pixels_mut().zip(dark.pixels_mut()) {
        if c[0] > 0 {
            *c = image::Rgba([0, 0, 0, 0]);
        }
        *d = image::Rgba([255 - d[0], 255 - d[1], 255 - d[2], 255]);
    }
    let dir = Dir::new();
    for (what, image) in [("小图", tiny), ("没有白边", tight), ("透明底", clear), ("反色", dark)] {
        let found = read(vec![dir.png("a.png", &image)], None);
        assert_eq!(found.failed, [], "{what}");
        assert_eq!(names(&found), ["octocat"], "{what}");
        forget(&found);
    }
}

/// iPhone 照片默认的格式。用系统自带的 sips 转一张出来；这台机器编不了 HEIC（虚拟机）就跳过
#[cfg(target_os = "macos")]
#[test]
fn iphone_photos() {
    let dir = Dir::new();
    let shot = Shot { size: (3024, 4032), at: (900.0, 1500.0), side: 1100.0, tilt: 11.0, moire: 0.4 };
    let (from, to) = (dir.0.join("a.jpg"), dir.0.join("IMG_0001.HEIC"));
    std::fs::write(&from, imaging::encode_jpeg(&photo(LINK, &shot), 90).unwrap()).unwrap();
    let done = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "heic"])
        .arg(&from)
        .arg("--out")
        .arg(&to)
        .output();
    if !done.is_ok_and(|o| o.status.success()) || !to.exists() {
        println!("这台机器编不了 HEIC，跳过");
        return;
    }
    assert_eq!(kind_of(&std::fs::read(&to).unwrap()), Some(Kind::Heic));
    let found = read(vec![Source::File(to)], None);
    assert_eq!(found.failed, []);
    assert_eq!(names(&found), ["octocat"]);
    forget(&found);
}

#[test]
fn says_why_a_picture_did_not_work() {
    let dir = Dir::new();
    let blank = RgbaImage::from_pixel(400, 300, image::Rgba([240, 240, 240, 255]));
    let good = imaging::encode_png(&qr(LINK, 6)).unwrap();
    // 只写了个文件头，说自己有几万像素见方
    let mut huge = good.clone();
    huge[16..24].copy_from_slice(&[0, 0, 0xff, 0xff, 0, 0, 0xff, 0xff]);
    let crc = crc32fast::hash(&huge[12..29]).to_be_bytes();
    huge[29..33].copy_from_slice(&crc);
    std::fs::create_dir(dir.0.join("文件夹")).unwrap();
    let long = std::fs::File::create(dir.0.join("很大.jpg")).unwrap();
    long.set_len(MAX_BYTES + 1).unwrap();

    let found = read(
        vec![
            dir.png("空白.png", &blank),
            dir.png("网址.png", &qr("https://example.com/", 6)),
            dir.file("说明.txt", b"otpauth is mentioned here"),
            dir.file("改了名.png", b"%PDF-1.7 not an image"),
            dir.file("空文件.png", b""),
            dir.file("坏了.png", &good[..60]),
            dir.file("巨大.png", &huge),
            Source::File(dir.0.join("很大.jpg")),
            Source::File(dir.0.join("文件夹")),
            Source::File(dir.0.join("没有这个.png")),
            dir.png("好的.png", &qr(LINK, 6)),
        ],
        None,
    );
    let why = |name: &str| found.failed.iter().find(|f| f.name == name).map(|f| f.why);
    assert_eq!(why("空白.png"), Some(Why::NoCode));
    assert_eq!(why("网址.png"), Some(Why::OtherCode));
    assert_eq!(why("说明.txt"), Some(Why::NotImage));
    assert_eq!(why("改了名.png"), Some(Why::NotImage));
    assert_eq!(why("空文件.png"), Some(Why::NotImage));
    assert_eq!(why("坏了.png"), Some(Why::Unreadable));
    assert_eq!(why("巨大.png"), Some(Why::TooBig));
    assert_eq!(why("很大.jpg"), Some(Why::TooBig));
    assert_eq!(why("文件夹"), Some(Why::NotImage));
    assert_eq!(why("没有这个.png"), Some(Why::Unreadable));
    assert_eq!(why("好的.png"), None);
    // 坏的不影响好的
    assert_eq!(names(&found), ["octocat"]);
    forget(&found);

    let many = (0..MAX_IMAGES + 2).map(|_| Source::Image(blank.clone())).collect();
    let found = read(many, None);
    assert_eq!(found.failed.len(), MAX_IMAGES + 1);
    assert_eq!(found.failed.last().unwrap().why, Why::TooMany);
    assert!(read(vec![], None).scan.is_none());
}

/// 是两步验证、但一个都加不进来的：照样给页面，让它说原因
#[test]
fn codes_that_can_not_be_added() {
    let found = read(vec![Source::Image(qr("otpauth://totp/Old:me?secret=JBSWY3DPEHPK3PXP&algorithm=MD5", 6))], None);
    let scan = found.scan.as_ref().unwrap();
    assert_eq!((scan.entries.len(), scan.skipped[0].name.as_str()), (0, "Old"));
    forget(&found);
}

#[test]
fn heic_is_told_from_its_header() {
    let file = |brand: &[u8]| [&[0, 0, 0, 24], b"ftyp".as_slice(), brand, &[0; 12]].concat();
    assert_eq!(kind_of(&file(b"heic")), Some(Kind::Heic));
    assert_eq!(kind_of(&file(b"mif1")), Some(Kind::Heic));
    assert_eq!(kind_of(&file(b"avif")), Some(Kind::Other));
    // 视频
    assert_eq!(kind_of(&file(b"isom")), None);
    assert_eq!(kind_of(b"RIFF\0\0\0\0WEBPVP8 "), Some(Kind::Other));
    assert_eq!(kind_of(b"hi"), None);
}

#[test]
fn every_corner_is_looked_at() {
    for (w, h) in [(2001, 40), (4032, 3024), (3024, 4032), (1179, 9000), (12_000, 6600)] {
        let parts = views(w, h);
        assert!(parts.len() <= 28, "{w}×{h} 要看 {} 遍", parts.len());
        let long = w.max(h);
        assert_eq!((parts[0].side, parts[1].side), (2000, long));
        let tiles: Vec<_> = parts.iter().filter(|p| (p.width, p.height) != (w, h)).collect();
        for p in &tiles {
            assert!(p.x + p.width <= w && p.y + p.height <= h, "{p:?}");
        }
        // 半块见方的码，不管在哪儿，总有一块里是完整的
        let half = (long / 3).max(1600) / 2;
        for y in (0..h.saturating_sub(half).max(1)).step_by(131) {
            for x in (0..w.saturating_sub(half).max(1)).step_by(131) {
                let whole = |p: &&View| p.x <= x && p.y <= y && x + half.min(w) <= p.x + p.width && y + half.min(h) <= p.y + p.height;
                assert!(tiles.iter().any(whole), "{w}×{h} ({x}, {y})");
            }
        }
    }
    assert_eq!(views(1170, 1000).iter().map(|p| p.side).collect::<Vec<_>>(), [1170]);
    assert_eq!(views(300, 200).iter().map(|p| p.side).collect::<Vec<_>>(), [300, 600]);
}

#[test]
fn a_drag_only_counts_what_looks_like_an_image() {
    for name in ["a.PNG", "IMG_1.HEIC", "/x/y/z.jpeg", "b.webp"] {
        assert!(looks_like_image(Path::new(name)), "{name}");
    }
    for name in ["a.pdf", "png", "a.png.txt", "文件夹"] {
        assert!(!looks_like_image(Path::new(name)), "{name}");
    }
}

/// 拖进来的只能取一次，放久了作废
#[test]
fn stashed_files_are_taken_once() {
    let dir = Dir::new();
    let Source::File(path) = dir.png("a.png", &qr(LINK, 6)) else { unreachable!() };
    stash(vec![path.clone()]);
    let found = read_stashed(None);
    assert_eq!(names(&found), ["octocat"]);
    forget(&found);
    assert!(read_stashed(None).scan.is_none());
    let Some(old) = Instant::now().checked_sub(STASH_TTL + Duration::from_secs(1)) else { return };
    *STASH.lock() = Some((old, vec![path]));
    assert!(read_stashed(None).scan.is_none());
}

/// 日志开到最细：里面只有张数，没有文件名、账号、密钥
#[test]
fn the_log_only_has_counts() {
    use std::io::Write;
    #[derive(Clone, Default)]
    struct Sink(std::sync::Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let dir = Dir::new();
    let sources = vec![dir.png("银行截图.png", &qr(LINK, 6)), dir.file("坏的.png", b"\x89PNG\r\n\x1a\nxx")];
    let sink = Sink::default();
    let writer = sink.clone();
    let log = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let found = tracing::subscriber::with_default(log, || {
        // 日志第一次走到时才登记「有没有人听」，别的测试抢先走到就登记成没人听，这里什么都收不到。
        // 先走一遍，保证已经登记，再让它重新问一次
        let _ = read(Vec::new(), None);
        tracing::callsite::rebuild_interest_cache();
        read(sources, None)
    });
    assert_eq!((names(&found), found.failed[0].why), (vec!["octocat"], Why::Unreadable));
    forget(&found);
    let log = String::from_utf8(sink.0.lock().clone()).unwrap();
    assert!(log.contains("从图片里认两步验证的二维码"), "日志真的收到了：{log}");
    for leak in ["银行截图", "坏的", "GitHub", "octocat", "JBSWY3DPEHPK3PXP", "otpauth"] {
        assert!(!log.contains(leak), "日志里有 {leak}：{log}");
    }
}
