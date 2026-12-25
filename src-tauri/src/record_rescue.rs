//! 录完了、还没存好，程序就没了的录像：下次启动接着存。
//!
//! 录完的成品先在 `temp/` 里：停在剪辑窗口等用户决定，或者正在导出、正往保存位置搬。这时从程序坞图标右键退出、
//! 注销、关机、断电，程序当场结束，来不及像 `lib.rs` 的 `quit` 那样先存好；而 `temp/` 每次启动都清空，
//! 这一段就再也找不回来了。
//!
//! 所以录完一段就在它旁边放一个记号（[`mark`]），存好了、用户点了不要了就撤掉（[`unmark`]）。启动时带记号的留下，
//! 别的照旧清掉（[`clear_temp`]）；界面起来之后在后台看一眼文件完不完整，完整的搬到保存位置、告诉用户，
//! 不完整的删掉（[`start`]）。
//!
//! 只认记号，不看见一个完整的文件就捡回来：点了丢掉的、已经存过的都没有记号，不会又冒出来。
//! 搬的是录好的原样，不剪、不混音轨、不加进度条：上次说不定就是导出时崩的，启动时再来一遍会一开就崩。

use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use chrono::{DateTime, Local};
use parking_lot::Mutex;
use tauri::AppHandle;

use crate::settings::CaptureSettings;
use crate::state::state;
use crate::{capture, gif_record, webview_env, wm};

/// 记号是录像旁边的一个空文件，名字多这一截：`rec-1-1700000000000.mp4.done`
const MARK: &str = ".done";

/// 启动时留下的那几段，等 [`start`] 来处理。不能到时候再去翻文件夹：这次运行里新录的也在那儿、也带着记号
static LEFT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn mark_of(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(MARK);
    name.into()
}

/// 这一段录完了，还没存好
pub fn mark(file: &Path) {
    if let Err(err) = std::fs::write(mark_of(file), b"") {
        tracing::warn!("没能给录好的文件做记号，现在突然退出的话会丢：{err}");
    }
}

/// 存好了，或者用户不要了。不要的先撤记号再删文件：文件万一正被占着删不掉，下次启动也不会当成没存的捡回来
pub fn unmark(file: &Path) {
    let _ = std::fs::remove_file(mark_of(file));
}

/// 启动时清空临时目录，录完没存好的留下
pub fn clear_temp(temp: &Path) -> io::Result<()> {
    let left = left_over(temp);
    let cleared = clear_except(temp, &left);
    *LEFT.lock() = left;
    cleared
}

/// 带着记号的录像。只看录制自己起的名字：exFAT 盘上 macOS 会给每个文件（记号也算）配一个 `._` 开头的，别当成录像
fn left_over(temp: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(temp)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("rec-"))
        .map(|e| e.path())
        .filter(|p| p.is_file() && mark_of(p).is_file())
        .collect()
}

fn clear_except(temp: &Path, keep: &[PathBuf]) -> io::Result<()> {
    if keep.is_empty() {
        if temp.exists() {
            std::fs::remove_dir_all(temp)?;
        }
        return std::fs::create_dir_all(temp);
    }
    let mut result = Ok(());
    for entry in std::fs::read_dir(temp)?.flatten() {
        let path = entry.path();
        if keep.iter().any(|k| *k == path || mark_of(k) == path) {
            continue;
        }
        let gone = if entry.file_type().is_ok_and(|t| t.is_dir()) {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        result = result.and(gone);
    }
    result
}

/// 换数据位置时把没存好的录像带到新的临时目录去（`paths.rs`）。没有的话什么都不建
pub fn carry(from: &Path, to: &Path) -> io::Result<()> {
    for file in left_over(from) {
        let there = to.join(file.file_name().unwrap_or_default());
        std::fs::create_dir_all(to)?;
        std::fs::copy(&file, &there)?;
        // 跨盘拷的文件时间会变成现在，存的时候要按录的时间起名
        let _ = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .and_then(|at| File::options().append(true).open(&there)?.set_modified(at));
        mark(&there);
    }
    Ok(())
}

/// 上次留下的录像搬到保存位置，在后台做。界面起来之后调一次
pub fn start(app: &AppHandle) {
    let left = std::mem::take(&mut *LEFT.lock());
    if left.is_empty() {
        return;
    }
    let app = app.clone();
    // 线程起不来的话文件和记号都还在，下次启动再说
    let _ = std::thread::Builder::new()
        .name("rec-rescue".into())
        .spawn(move || run(&app, left));
}

fn run(app: &AppHandle, left: Vec<PathBuf>) {
    // 让出启动高峰，也等主窗口先出来，提示条才看得到
    std::thread::sleep(Duration::from_secs(2));
    // 可能要跨盘拷好几个 GB：这时候退出、自动重启都等它搬完
    let _work = webview_env::working(webview_env::Work::Encode);
    let settings = state(app).settings.read().capture.clone();
    let (mut saved, mut failed) = (0, None);
    for file in left {
        let bytes = std::fs::metadata(&file).map_or(0, |m| m.len());
        match rescue(&file, &settings) {
            Ok(Some(path)) => {
                saved += 1;
                tracing::info!(bytes, "上次录完没来得及存的录像，已经存好");
                // 和正常录完一样，GIF 也进截图库
                if path.extension().is_some_and(|e| e == "gif") {
                    if let Err(err) = crate::library::add_gif(app, &path) {
                        tracing::warn!("GIF 存进截图库失败：{err}");
                    }
                }
            }
            Ok(None) => tracing::warn!(bytes, "上次留下的录像不完整，删掉了"),
            Err(err) => {
                tracing::error!(bytes, "上次留下的录像没存成，留着下次启动再试：{err}");
                failed = Some(err);
            }
        }
    }
    if saved > 0 {
        let dir = capture::save_directory(&settings);
        wm::toast(app, "success", format!("上次没来得及保存的录像，已经放到 {}", dir.display()));
    }
    if let Some(err) = failed {
        wm::toast(app, "error", format!("上次的录像还没存成，先留着，下次启动再试：{err}"));
    }
}

/// 完整的搬到保存位置，返回搬到了哪；不完整的删掉，返回 None。出错（保存位置在没接上的盘上、盘满了）时文件和记号都不动
fn rescue(file: &Path, settings: &CaptureSettings) -> io::Result<Option<PathBuf>> {
    if !is_complete(file)? {
        unmark(file);
        let _ = std::fs::remove_file(file);
        return Ok(None);
    }
    let ext = file.extension().unwrap_or_default().to_string_lossy();
    gif_record::store(file, settings, recorded_at(file), &ext).map(Some)
}

/// 什么时候录完的：文件名里写这个时间，不写现在
fn recorded_at(file: &Path) -> DateTime<Local> {
    std::fs::metadata(file)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| DateTime::from_timestamp(d.as_secs() as i64, 0))
        .map_or_else(Local::now, |t| t.with_timezone(&Local))
}

// ───────────────────────── 文件完不完整 ─────────────────────────
//
// 记号是录完才放的，照理都完整；断电时最后写的那一截可能没进磁盘，所以还要看一眼。
// 只顺着文件自己写的长度从头走到尾，不解画面：几个 GB 的视频也很快，坏文件也不会让解码库崩

fn is_complete(file: &Path) -> io::Result<bool> {
    let len = std::fs::metadata(file)?.len();
    let mut r = BufReader::new(File::open(file)?);
    let whole = match file.extension().and_then(|e| e.to_str()) {
        Some("mp4") => whole_mp4(&mut r, len),
        Some("gif") => whole_gif(&mut r, len),
        Some("png") => whole_apng(&mut r, len),
        _ => Ok(false),
    };
    match whole {
        // 走着走着文件就没了：后半截不在
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => Ok(false),
        other => other,
    }
}

type Reader = BufReader<File>;

fn skip(r: &mut Reader, bytes: u32) -> io::Result<()> {
    r.seek_relative(i64::from(bytes))
}

fn byte(r: &mut Reader) -> io::Result<u8> {
    let mut b = [0];
    r.read_exact(&mut b)?;
    Ok(b[0])
}

/// MP4 是一个个方块接起来的。画面在 `mdat`，怎么放在 `moov`；`moov` 最后才写，没有它哪个播放器都打不开
fn whole_mp4(r: &mut Reader, len: u64) -> io::Result<bool> {
    let (mut media, mut index) = (false, false);
    let mut at = 0;
    while at < len {
        let Some((kind, head, size)) = mp4_box(r, at, len)? else { return Ok(false) };
        match &kind {
            b"mdat" => media |= size > head,
            b"moov" => index |= has_track(r, at + head, at + size)?,
            _ => {}
        }
        at += size;
    }
    Ok(media && index)
}

fn has_track(r: &mut Reader, mut at: u64, end: u64) -> io::Result<bool> {
    let mut found = false;
    while at < end {
        let Some((kind, _, size)) = mp4_box(r, at, end)? else { return Ok(false) };
        found |= &kind == b"trak";
        at += size;
    }
    Ok(found)
}

/// `at` 处的方块：类型、开头占多长、一共多长。伸到 `end` 外面去的不算
fn mp4_box(r: &mut Reader, at: u64, end: u64) -> io::Result<Option<([u8; 4], u64, u64)>> {
    r.seek(SeekFrom::Start(at))?;
    let (mut size, mut kind) = ([0; 4], [0; 4]);
    r.read_exact(&mut size)?;
    r.read_exact(&mut kind)?;
    let (head, size) = match u32::from_be_bytes(size) {
        // 一直到结尾
        0 => (8, end - at),
        // 太大了写不下，长度另写在后面
        1 => {
            let mut long = [0; 8];
            r.read_exact(&mut long)?;
            (16, u64::from_be_bytes(long))
        }
        n => (8, u64::from(n)),
    };
    Ok((size >= head && size <= end - at).then_some((kind, head, size)))
}

/// GIF：文件头，一串扩展块和帧，最后一个 0x3B
fn whole_gif(r: &mut Reader, len: u64) -> io::Result<bool> {
    let mut head = [0; 13];
    r.read_exact(&mut head)?;
    if !head.starts_with(b"GIF8") {
        return Ok(false);
    }
    skip_colors(r, head[10])?;
    let mut frames = 0u32;
    loop {
        match byte(r)? {
            0x21 => {
                byte(r)?;
                skip_blocks(r)?;
            }
            0x2C => {
                let mut frame = [0; 9];
                r.read_exact(&mut frame)?;
                skip_colors(r, frame[8])?;
                byte(r)?;
                skip_blocks(r)?;
                frames += 1;
            }
            0x3B => return Ok(frames > 0 && r.stream_position()? == len),
            _ => return Ok(false),
        }
    }
}

/// 调色板，有没有、多大写在 `flags` 里
fn skip_colors(r: &mut Reader, flags: u8) -> io::Result<()> {
    if flags & 0x80 == 0 {
        return Ok(());
    }
    skip(r, 3 << ((flags & 7) + 1))
}

/// 一串小块，每块开头写着自己多长，0 = 完了
fn skip_blocks(r: &mut Reader) -> io::Result<()> {
    loop {
        match byte(r)? {
            0 => return Ok(()),
            n => skip(r, u32::from(n))?,
        }
    }
}

/// APNG：最后是 IEND；总帧数写完才回去填，得和真有的帧数对得上
fn whole_apng(r: &mut Reader, len: u64) -> io::Result<bool> {
    let mut sign = [0; 8];
    r.read_exact(&mut sign)?;
    if sign != *b"\x89PNG\r\n\x1a\n" {
        return Ok(false);
    }
    let (mut told, mut frames) = (0, 0u32);
    loop {
        let (mut size, mut kind) = ([0; 4], [0; 4]);
        r.read_exact(&mut size)?;
        r.read_exact(&mut kind)?;
        let size = u32::from_be_bytes(size);
        match &kind {
            b"acTL" => {
                let mut n = [0; 4];
                r.read_exact(&mut n)?;
                told = u32::from_be_bytes(n);
                skip(r, size)?;
                continue;
            }
            b"fcTL" => frames += 1,
            _ => {}
        }
        skip(r, size)?;
        // 每块后面还有 4 个字节的校验码
        skip(r, 4)?;
        if &kind == b"IEND" {
            return Ok(frames > 0 && frames == told && r.stream_position()? == len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dato-rescue-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_gif(path: &Path) {
        let mut enc = gif::Encoder::new(File::create(path).unwrap(), 40, 30, &[]).unwrap();
        enc.set_repeat(gif::Repeat::Infinite).unwrap();
        for i in 0..4u8 {
            // 花一点，数据才分得成好几块
            let mut px: Vec<u8> = (0..40 * 30 * 4u32).map(|n| (n * 7 + u32::from(i) * 31) as u8 | 1).collect();
            enc.write_frame(&gif::Frame::from_rgba(40, 30, &mut px)).unwrap();
        }
    }

    fn make_apng(path: &Path) {
        let mut w = crate::apng::ApngWriter::create(path, 20, 10, true).unwrap();
        for i in 0..3 {
            let frame = crate::apng::ApngFrame { x: 0, y: 0, width: 20, height: 10, rgba: vec![i * 60; 20 * 10 * 4] };
            w.write(&frame, 100).unwrap();
        }
        w.finish().unwrap();
    }

    fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes(), kind.as_slice(), body].concat()
    }

    /// 和两个平台写出来的一样的摆法：ftyp、mdat（长的那种开头）、moov 在最后
    fn make_mp4(path: &Path) {
        let mut mdat = [&1u32.to_be_bytes(), b"mdat".as_slice(), &(16 + 500u64).to_be_bytes()].concat();
        mdat.extend(std::iter::repeat_n(7u8, 500));
        let moov = boxed(b"moov", &[boxed(b"mvhd", &[0; 100]), boxed(b"trak", &[0; 60])].concat());
        std::fs::write(path, [boxed(b"ftyp", b"mp42\0\0\0\0"), boxed(b"free", b""), mdat, moov].concat()).unwrap();
    }

    const KINDS: [(&str, fn(&Path)); 3] = [("mp4", make_mp4), ("gif", make_gif), ("png", make_apng)];

    /// 三种格式：写完的算完整；从哪儿断开、后半截全是零（断电时会这样）、换成别的内容都不算
    #[test]
    fn only_whole_files_count() {
        let dir = folder("whole");
        for (ext, make) in KINDS {
            let file = dir.join(format!("a.{ext}"));
            make(&file);
            assert!(is_complete(&file).unwrap(), "{ext}");
            let all = std::fs::read(&file).unwrap();
            for cut in 0..all.len() {
                std::fs::write(&file, &all[..cut]).unwrap();
                assert!(!is_complete(&file).unwrap(), "{ext} 断在 {cut} / {}", all.len());
            }
            let half = all.len() / 2;
            std::fs::write(&file, [&all[..half], &vec![0; all.len() - half]].concat()).unwrap();
            assert!(!is_complete(&file).unwrap(), "{ext} 后半截是零");
            std::fs::write(&file, vec![0; all.len()]).unwrap();
            assert!(!is_complete(&file).unwrap(), "{ext} 全是零");
            std::fs::write(&file, b"<html></html>".repeat(40)).unwrap();
            assert!(!is_complete(&file).unwrap(), "{ext} 是别的东西");
        }
        // 动图录到一半：帧都在，结尾还没写
        let half = dir.join("half.png");
        let mut w = crate::apng::ApngWriter::create(&half, 2, 2, true).unwrap();
        w.write(&crate::apng::ApngFrame { x: 0, y: 0, width: 2, height: 2, rgba: vec![9; 16] }, 50).unwrap();
        drop(w);
        assert!(!is_complete(&half).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 从录完到下次启动走一遍：只有录完没存、也没说不要的那几段会回来
    #[test]
    fn only_unsaved_recordings_come_back() {
        let (temp, out) = (folder("temp"), folder("out"));
        let settings = CaptureSettings {
            save_directory: Some(out.join("录像").to_string_lossy().into_owned()),
            file_name_template: "录制_{yyyy}".into(),
            ..Default::default()
        };
        for (ext, make) in KINDS {
            // 停在剪辑窗口里
            let kept = temp.join(format!("rec-1-1.{ext}"));
            make(&kept);
            mark(&kept);
            // 点了不要，文件却一时没删掉
            let thrown = temp.join(format!("rec-2-2.{ext}"));
            make(&thrown);
            mark(&thrown);
            unmark(&thrown);
            // 导出到一半的
            make(&temp.join(format!("rec-1-1-edit.{ext}")));
        }
        // 断电时没写完整的
        let broken = temp.join("rec-3-3.mp4");
        std::fs::write(&broken, b"\0\0\0\x08ftyp").unwrap();
        mark(&broken);
        // 正常存好的：录像挪走了，记号也撤了
        let saved = temp.join("rec-4-4.gif");
        make_gif(&saved);
        mark(&saved);
        gif_record::store(&saved, &settings, Local::now(), "gif").unwrap();
        // 别的临时文件，和丢了录像的记号
        std::fs::create_dir(temp.join("longshot-9")).unwrap();
        std::fs::write(temp.join("longshot-9/1.png"), b"x").unwrap();
        std::fs::write(temp.join("a.bmp"), b"x").unwrap();
        std::fs::write(temp.join("rec-5-5.gif.done"), b"").unwrap();
        // exFAT 盘上的伴生文件
        std::fs::write(temp.join("._rec-1-1.gif"), b"x").unwrap();
        std::fs::write(temp.join("._rec-1-1.gif.done"), b"x").unwrap();

        // 下次启动
        let left = left_over(&temp);
        clear_except(&temp, &left).unwrap();
        let count = |dir: &Path| std::fs::read_dir(dir).unwrap().count();
        assert_eq!((left.len(), count(&temp)), (4, 8));
        let old = std::time::SystemTime::now() - Duration::from_secs(800 * 86_400);
        File::options().append(true).open(temp.join("rec-1-1.mp4")).unwrap().set_modified(old).unwrap();
        let back = left.iter().filter_map(|f| rescue(f, &settings).unwrap()).count();
        assert_eq!((back, count(&temp)), (3, 0));

        let mut names: Vec<String> = std::fs::read_dir(out.join("录像"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let (then, now) = (DateTime::<Local>::from(old).format("%Y"), Local::now().format("%Y"));
        let mut want = [
            format!("录制_{now}.gif"),
            // 上面正常存的那个占了名字
            format!("录制_{now}_1.gif"),
            format!("录制_{now}.png"),
            // 名字里是录的那天，不是现在
            format!("录制_{then}.mp4"),
        ];
        want.sort();
        assert_eq!(names, want);

        // 再启动一次：什么都没有了
        assert!(left_over(&temp).is_empty());
        clear_except(&temp, &[]).unwrap();
        assert_eq!(count(&temp), 0);
        for dir in [temp, out] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// 换数据位置：没存好的录像跟着走（旧目录会被删掉），录的时间不变；别的临时文件不带
    #[test]
    fn unsaved_recordings_move_with_the_data() {
        let (from, to) = (folder("from"), folder("to").join("temp"));
        carry(&from, &to).unwrap();
        assert!(!to.exists());
        make_gif(&from.join("rec-1-1.gif"));
        let then = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
        File::options().append(true).open(from.join("rec-1-1.gif")).unwrap().set_modified(then).unwrap();
        mark(&from.join("rec-1-1.gif"));
        make_gif(&from.join("rec-2-2.gif"));
        std::fs::write(from.join("a.bmp"), b"x").unwrap();
        carry(&from, &to).unwrap();
        assert_eq!(left_over(&to), [to.join("rec-1-1.gif")]);
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 2);
        assert!(is_complete(&to.join("rec-1-1.gif")).unwrap());
        assert_eq!(recorded_at(&to.join("rec-1-1.gif")), recorded_at(&from.join("rec-1-1.gif")));
        for dir in [&from, to.parent().unwrap()] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// 保存位置这会儿用不了：录像和记号都留着，下次启动还认得
    #[test]
    fn a_recording_waits_for_its_folder() {
        let dir = folder("wait");
        let file = dir.join("rec-1-1.gif");
        make_gif(&file);
        mark(&file);
        // 该是文件夹的地方是个文件：建不出来
        std::fs::write(dir.join("占着"), b"x").unwrap();
        let settings = CaptureSettings {
            save_directory: Some(dir.join("占着/里面").to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(rescue(&file, &settings).is_err());
        assert_eq!(left_over(&dir), [file.clone()]);
        assert!(is_complete(&file).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 系统真的写出来的 MP4：正写着的不算，写完了算，剪辑导出的也算
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    #[ignore = "要用系统的视频编码器：cargo test --lib a_real_video -- --ignored --nocapture"]
    fn a_real_video_is_whole_only_after_it_is_finished() {
        use crate::platform::{export_video, VideoEdit, VideoEncoding, VideoOptions, VideoWriter};
        let dir = folder("video");
        let (raw, cut) = (dir.join("raw.mp4"), dir.join("cut.mp4"));
        let options = VideoOptions { system_audio: false, microphone: false, encoding: VideoEncoding::default() };
        let mut w = VideoWriter::create(&raw, 320, 240, 30, options).unwrap();
        w.start(std::time::Instant::now());
        for i in 0..90u64 {
            let frame = image::RgbaImage::from_fn(320, 240, |x, y| image::Rgba([(x + i as u32) as u8, y as u8, 90, 255]));
            w.push(&frame, i * 33).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        let so_far = std::fs::metadata(&raw).map_or(0, |m| m.len());
        println!("写到一半 {so_far} 字节：{:?}", is_complete(&raw));
        assert!(!is_complete(&raw).unwrap_or(false));
        w.finish(3000).unwrap();
        assert!(is_complete(&raw).unwrap());
        let edit = VideoEdit { start_ms: 500, end_ms: 2000, speed: 1.0 };
        export_video(&raw, &cut, edit, VideoEncoding::default(), true).unwrap();
        assert!(is_complete(&cut).unwrap());
        println!("成品 {} 字节，剪过的 {} 字节", raw.metadata().unwrap().len(), cut.metadata().unwrap().len());
        // 尾巴少一截（断电）
        let all = std::fs::read(&raw).unwrap();
        std::fs::write(&raw, &all[..all.len() - 1]).unwrap();
        assert!(!is_complete(&raw).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
