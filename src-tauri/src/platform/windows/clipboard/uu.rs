//! UU 远程会将本机截图回传、或将另一端的新截图送成单个虚拟 PNG。
//! 给只接受位图的输入框补上图片格式，文件粘贴仍使用原来的文件名和原始字节。

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::AppHandle;
use windows::core::w;
use windows::Win32::System::Com::{
    IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STREAM_SEEK_CUR, STREAM_SEEK_SET,
    TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::{CountClipboardFormats, GetClipboardOwner};
use windows::Win32::System::Ole::{
    OleGetClipboard, OleInitialize, OleUninitialize, ReleaseStgMedium,
};
use windows::Win32::UI::Shell::{
    FD_ATTRIBUTES, FD_FILESIZE, FD_PROGRESSUI, FD_WRITESTIME, FILEDESCRIPTORW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use super::{
    build_hdrop, encode_dib, formats, has, open_for_write, prepare, sequence_number, window_enum,
    write_entries, GlobalLock, GlobalSize, GlobalUnlock, RegisterClipboardFormatW, CF_DIB,
    CF_HDROP, MAX_BACKUP_BYTES,
};
use crate::clipboard::{self, IgnoreGuard};
use crate::error::AppResult;
use crate::platform::LocalImage;
use crate::state::state;

const WINDOW: Duration = Duration::from_secs(120);
const CLOCK_TOLERANCE: Duration = Duration::from_secs(5);
// GameViewer 为截图生成的描述符：属性、修改时间、大小、复制进度。
const SCREENSHOT_FLAGS: u32 =
    (FD_ATTRIBUTES.0 | FD_WRITESTIME.0 | FD_FILESIZE.0 | FD_PROGRESSUI.0) as u32;

struct Proxy {
    origin: u32,
    group: u32,
    contents: u32,
    object: u32,
    ole: u32,
}

impl Proxy {
    fn current(expected: u32) -> Option<Self> {
        // SAFETY: 只查格式及持有者；这里不请求远程的文件数据。
        unsafe {
            let origin = formats().uu_origin;
            if origin == 0 || sequence_number() != expected || !has(origin) {
                return None;
            }
            let proxy = Self {
                origin,
                group: RegisterClipboardFormatW(w!("FileGroupDescriptorW")),
                contents: RegisterClipboardFormatW(w!("FileContents")),
                object: RegisterClipboardFormatW(w!("DataObject")),
                ole: RegisterClipboardFormatW(w!("Ole Private Data")),
            };
            if !proxy.matches(expected) {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(GetClipboardOwner().ok()?, Some(&mut pid));
            window_enum::process_path(pid)?
                .file_name()?
                .eq_ignore_ascii_case("GameViewer.exe")
                .then_some(proxy)
        }
    }

    fn matches(&self, expected: u32) -> bool {
        // 多出文字、实际文件、位图或任何不认识的格式，一律保留现状。
        let ids = [
            self.origin,
            self.group,
            self.contents,
            self.object,
            self.ole,
        ];
        // SAFETY: CountClipboardFormats 是只读查询。
        sequence_number() == expected
            && unsafe { CountClipboardFormats() } == ids.len() as i32
            && ids.iter().all(|&f| f != 0 && has(f))
    }
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Echo(&'a LocalImage),
    Remote,
}

/// UU 自动生成的文件名是截图时的毫秒时间戳。拒绝路径、多项、目录和普通命名的文件。
fn candidate<'a>(
    group: &[u8],
    previous: Option<&'a LocalImage>,
    received: SystemTime,
) -> Option<(String, usize, Source<'a>)> {
    if group.get(..4)? != 1u32.to_le_bytes() {
        return None;
    }
    let bytes = group.get(4..4 + std::mem::size_of::<FILEDESCRIPTORW>())?;
    // SAFETY: 已检查完整长度，FILEDESCRIPTORW 是无指针的 packed 结构体。
    let desc = unsafe { bytes.as_ptr().cast::<FILEDESCRIPTORW>().read_unaligned() };
    let size = desc.nFileSizeLow as usize;
    if desc.dwFlags & FD_FILESIZE.0 as u32 == 0
        || desc.dwFileAttributes & 0x10 != 0
        || desc.nFileSizeHigh != 0
        || !(24..=MAX_BACKUP_BYTES).contains(&size)
    {
        return None;
    }
    let name = desc.cFileName;
    if name[17] != 0 {
        return None;
    }
    let name = String::from_utf16(&name[..17]).ok()?;
    let digits = name.strip_suffix(".png")?;
    if digits.len() != 13 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let when = UNIX_EPOCH.checked_add(Duration::from_millis(digits.parse().ok()?))?;
    if let Some(local) = previous.filter(|local| {
        received
            .duration_since(local.recorded)
            .is_ok_and(|age| age <= WINDOW)
            && when
                .duration_since(local.recorded)
                .unwrap_or_else(|e| e.duration())
                <= CLOCK_TOLERANCE
    }) {
        // 同时间的回传仍然必须核对原图，验证失败不能降级为新截图。
        return Some((name, size, Source::Echo(local)));
    }
    // 另一端独立复制：只匹配最近生成且带 UU 截图特征的文件。判断用到达时间，
    // 避免把普通远程文件、旧截图或时间明显超前的文件主动下载到本机。
    let fresh = match received.duration_since(when) {
        Ok(age) => age <= WINDOW,
        Err(ahead) => ahead.duration() <= CLOCK_TOLERANCE,
    };
    (fresh && desc.dwFlags == SCREENSHOT_FLAGS).then_some((name, size, Source::Remote))
}

struct Medium(STGMEDIUM);

impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: 每次成功 GetData 对应一次释放，联合体内的流不额外释放。
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

impl Medium {
    fn get(obj: &IDataObject, format: u32, index: i32, medium: u32) -> Option<Self> {
        let request = FORMATETC {
            cfFormat: format.try_into().ok()?,
            dwAspect: DVASPECT_CONTENT.0,
            lindex: index,
            tymed: medium,
            ..Default::default()
        };
        // SAFETY: 当前线程初始化了 OLE，request 在调用期间有效。
        unsafe { obj.GetData(&request).ok().map(Self) }
    }

    fn block(obj: &IDataObject, format: u32, limit: usize) -> Option<Vec<u8>> {
        let data = Self::get(obj, format, -1, TYMED_HGLOBAL.0 as u32)?;
        if data.0.tymed != TYMED_HGLOBAL.0 as u32 {
            return None;
        }
        // SAFETY: 先检查媒介类型和长度，锁住期间拷贝，随后由 Medium 释放。
        unsafe {
            let h = data.0.u.hGlobal;
            let size = GlobalSize(h);
            if size == 0 || size > limit {
                return None;
            }
            let ptr = std::ptr::NonNull::new(GlobalLock(h).cast::<u8>())?;
            let bytes = std::slice::from_raw_parts(ptr.as_ptr(), size).to_vec();
            let _ = GlobalUnlock(h);
            Some(bytes)
        }
    }

    fn png(obj: &IDataObject, format: u32, size: usize) -> Option<Vec<u8>> {
        let data = Self::get(obj, format, 0, TYMED_ISTREAM.0 as u32)?;
        if data.0.tymed != TYMED_ISTREAM.0 as u32 {
            return None;
        }
        // SAFETY: 只借用 Medium 中的流，读取量不超过已分配的缓冲。
        unsafe {
            let stream = data.0.u.pstm.as_ref()?;
            // UU 会重复交出同一个流。先确保可以回卷，读取失败也还原位置。
            let mut pos = 0;
            if stream.Seek(0, STREAM_SEEK_CUR, Some(&mut pos)).is_err() || pos >= size as u64 {
                pos = 0;
            }
            stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
            let mut bytes = vec![0; size];
            let mut read = 0;
            while read < size {
                let mut got = 0;
                let buf = &mut bytes[read..];
                let result = stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut got));
                if result.is_err() || got == 0 || got as usize > buf.len() {
                    break;
                }
                read += got as usize;
            }
            stream.Seek(pos as i64, STREAM_SEEK_SET, None).ok()?;
            (read == size).then_some(bytes)
        }
    }
}

struct RemoteImage {
    name: String,
    bytes: Vec<u8>,
    image: image::RgbaImage,
    origin: Vec<u8>,
    is_echo: bool,
}

fn verify(bytes: &[u8], source: Source<'_>) -> Option<image::RgbaImage> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let dimensions =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png)
            .into_dimensions()
            .ok()?;
    if !clipboard::image_size_ok(dimensions.0.into(), dimensions.1.into())
        || matches!(source, Source::Echo(local) if dimensions != local.dimensions)
    {
        return None;
    }
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    match source {
        Source::Echo(local) if clipboard::image_hash(&image) != local.hash => None,
        // 本机截图在入库时已检查过。远端截图不可把两步验证二维码明文写入临时目录。
        Source::Remote if crate::totp::guard::has_secret(&image) => None,
        _ => Some(image),
    }
}

fn receive(proxy: &Proxy, job: &Job) -> Option<RemoteImage> {
    let expected = job.sequence;
    // SAFETY: 仅在初始化了 OLE 的工作线程使用对象，不带出线程。
    let obj = unsafe { OleGetClipboard() }.ok()?;
    if !proxy.matches(expected) {
        return None;
    }
    let group = Medium::block(&obj, proxy.group, 1024)?;
    let (name, size, source) = candidate(&group, job.previous.as_ref(), job.received)?;
    if sequence_number() != expected || !clipboard::want_images(false) {
        return None;
    }
    let bytes = Medium::png(&obj, proxy.contents, size)?;
    if sequence_number() != expected {
        return None;
    }
    // 仅沿用这次 UU 传输的来源标记，避免重新同步。
    let origin = Medium::block(&obj, proxy.origin, 64)?;
    drop(obj);
    let image = verify(&bytes, source)?;
    Some(RemoteImage {
        name,
        bytes,
        image,
        origin,
        is_echo: matches!(source, Source::Echo(_)),
    })
}

fn publish(app: &AppHandle, proxy: &Proxy, expected: u32, remote: RemoteImage) -> AppResult<()> {
    if !proxy.matches(expected) || !clipboard::want_images(false) {
        return Ok(());
    }
    // 应用临时目录由下次启动清理。文件名已限定为 13 位数字和 .png。
    let dir = state(app)
        .paths
        .temp()
        .join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir(&dir)?;
    let path = dir.join(&remote.name);
    let is_echo = remote.is_echo;
    let mut published = false;
    let result = (|| -> AppResult<()> {
        std::fs::write(&path, &remote.bytes)?;
        let entries = prepare(remote.entries(proxy, &path))?;
        let guard = open_for_write()?;
        // 等待传输、解码或打开剪贴板期间，用户可能已经复制了其他内容。
        if !proxy.matches(expected) || !clipboard::want_images(false) {
            return Ok(());
        }
        let ignore = IgnoreGuard::begin(app);
        let seq = write_entries(&guard, entries)?;
        published = true;
        ignore.finish_at(seq);
        drop(guard);
        if is_echo {
            tracing::info!("UU 远程回传了相同截图，已保留文件并补回图片格式");
        } else {
            tracing::info!("UU 远程传入新截图，已保留文件并补充图片格式");
        }
        Ok(())
    })();
    if !published {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(dir);
    }
    result
}

impl RemoteImage {
    fn entries(self, proxy: &Proxy, path: &Path) -> Vec<(u32, Vec<u8>)> {
        vec![
            (formats().png, self.bytes),
            (u32::from(CF_DIB.0), encode_dib(&self.image)),
            (u32::from(CF_HDROP.0), build_hdrop(&[path.to_owned()])),
            (formats().drop_effect, 1u32.to_le_bytes().to_vec()),
            (proxy.origin, self.origin),
        ]
    }
}

struct Job {
    sequence: u32,
    received: SystemTime,
    previous: Option<LocalImage>,
}

// 传输慢时只排队最新的一次复制。相同序号的重复通知不得丢掉第一次附带的本机指纹。
#[derive(Default)]
struct Queue {
    active: Option<u32>,
    pending: Option<Job>,
}

impl Queue {
    fn start_or_queue(&mut self, job: Job) -> Option<Job> {
        if self.active.is_none() {
            self.active = Some(job.sequence);
            return Some(job);
        }
        if self.active != Some(job.sequence)
            && self.pending.as_ref().map(|p| p.sequence) != Some(job.sequence)
        {
            self.pending = Some(job);
        }
        None
    }

    fn next(&mut self) -> Option<Job> {
        let job = self.pending.take();
        self.active = job.as_ref().map(|j| j.sequence);
        job
    }
}

fn process(app: &AppHandle, job: Job) {
    let Some(proxy) = Proxy::current(job.sequence) else {
        return;
    };
    // SAFETY: 工作线程为独立 STA，所有 COM 对象均在 OleUninitialize 前释放。
    let remote = unsafe {
        if OleInitialize(None).is_err() {
            return;
        }
        let result = receive(&proxy, &job);
        OleUninitialize();
        result
    };
    if let Some(remote) = remote {
        if let Err(err) = publish(app, &proxy, job.sequence, remote) {
            tracing::warn!("补充截图格式失败：{err}");
        }
    }
}

pub(crate) fn check_remote_image(app: &AppHandle, previous: Option<LocalImage>, sequence: u32) {
    static QUEUE: parking_lot::Mutex<Queue> = parking_lot::Mutex::new(Queue {
        active: None,
        pending: None,
    });
    if sequence_number() != sequence || !has(formats().uu_origin) {
        return;
    }
    let mut queue = QUEUE.lock();
    let Some(first) = queue.start_or_queue(Job {
        sequence,
        previous,
        received: SystemTime::now(),
    }) else {
        return;
    };
    let app = app.clone();
    // 不在监听线程或入库线程获取远程文件。处理时释放队列锁，用户随时可以再复制。
    if let Err(err) = std::thread::Builder::new()
        .name("clipboard-remote-image".into())
        .spawn(move || {
            let mut next = Some(first);
            while let Some(job) = next {
                process(&app, job);
                next = QUEUE.lock().next();
            }
        })
    {
        queue.active = None;
        tracing::warn!("无法启动远程截图处理线程：{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(name: &str) -> Vec<u8> {
        let mut bytes = vec![0; 4 + std::mem::size_of::<FILEDESCRIPTORW>()];
        bytes[0] = 1;
        bytes[4] = 64;
        bytes[72] = 120;
        for (out, c) in bytes[76..].chunks_exact_mut(2).zip(name.encode_utf16()) {
            out.copy_from_slice(&c.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn only_a_single_timestamp_png_near_the_local_copy_can_be_read() {
        let recorded = UNIX_EPOCH + Duration::from_millis(1_788_000_000_000);
        let local = LocalImage {
            sequence: 10,
            recorded,
            dimensions: (23, 12),
            hash: String::new(),
        };
        let check = |bytes: &[u8]| candidate(bytes, Some(&local), recorded);
        let valid = group("1788000000012.png");
        assert!(matches!(check(&valid), Some((_, 120, Source::Echo(_)))));
        for name in [
            "work.png",
            "1788000000012.zip",
            "1788000006000.png",
            "../1788000000.png",
            "1788000000012.png.cmd",
        ] {
            assert!(check(&group(name)).is_none(), "{name}");
        }
        for (index, value) in [(0, 2), (4, 0), (40, 16), (68, 1), (72, 0), (75, 8)] {
            let mut bad = valid.clone();
            bad[index] = value;
            assert!(check(&bad).is_none());
        }
        assert!(check(&valid[..20]).is_none());
    }

    #[test]
    fn mac_screenshot_needs_no_prior_windows_copy_but_ordinary_transfers_stay_virtual() {
        let now = UNIX_EPOCH + Duration::from_millis(1_788_000_000_000);
        let remote = |name| {
            let mut bytes = group(name);
            bytes[4..8].copy_from_slice(&0x4064u32.to_le_bytes());
            bytes
        };
        let valid = remote("1787999999300.png");
        assert!(matches!(
            candidate(&valid, None, now),
            Some((_, 120, Source::Remote))
        ));
        let earlier = LocalImage {
            sequence: 6,
            recorded: now - Duration::from_secs(90),
            dimensions: (5, 3),
            hash: String::new(),
        };
        assert!(matches!(
            candidate(&valid, Some(&earlier), now),
            Some((_, 120, Source::Remote))
        ));
        assert!(candidate(&group("1787999999300.png"), None, now).is_none());
        for name in [
            "work.png",
            "1787999999300.zip",
            "1787999879000.png",
            "1788000005001.png",
            "../1788000000.png",
        ] {
            assert!(candidate(&remote(name), None, now).is_none(), "{name}");
        }
        for (index, value) in [(0, 2), (40, 16), (68, 1), (72, 0), (75, 8)] {
            let mut bad = valid.clone();
            bad[index] = value;
            assert!(candidate(&bad, None, now).is_none());
        }
        let image = image::RgbaImage::from_pixel(23, 12, image::Rgba([18, 43, 222, 255]));
        let png = crate::imaging::encode_png_small(&image).unwrap();
        assert_eq!(verify(&png, Source::Remote).unwrap(), image);
        assert!(verify(&png[..18], Source::Remote).is_none());
        assert!(verify(b"not a PNG", Source::Remote).is_none());
    }

    #[test]
    fn slow_transfer_keeps_only_latest_pending_copy_with_its_original_fingerprint() {
        let mut q = Queue::default();
        let job = |sequence| Job {
            sequence,
            received: SystemTime::now(),
            previous: None,
        };
        assert_eq!(q.start_or_queue(job(41)).unwrap().sequence, 41);
        assert!(q.start_or_queue(job(41)).is_none());
        assert!(q.start_or_queue(job(42)).is_none());
        let mut last = job(43);
        last.previous = Some(LocalImage {
            sequence: 42,
            recorded: last.received,
            dimensions: (8, 8),
            hash: String::new(),
        });
        assert!(q.start_or_queue(last).is_none());
        assert!(q.start_or_queue(job(43)).is_none());
        let next = q.next().unwrap();
        assert_eq!(next.sequence, 43);
        assert_eq!(next.previous.unwrap().sequence, 42);
        assert!(q.next().is_none());
        assert!(q.start_or_queue(job(44)).is_some());
    }

    #[test]
    fn reencoded_image_matches_but_one_changed_pixel_is_never_restored() {
        let mut image = image::RgbaImage::from_pixel(23, 12, image::Rgba([18, 43, 222, 255]));
        let local = LocalImage {
            sequence: 41,
            recorded: SystemTime::now(),
            dimensions: image.dimensions(),
            hash: clipboard::image_hash(&image),
        };
        let png = crate::imaging::encode_png_small(&image).unwrap();
        assert_eq!(verify(&png, Source::Echo(&local)).unwrap(), image);
        image.get_pixel_mut(0, 0).0[2] -= 1;
        assert!(verify(
            &crate::imaging::encode_png(&image).unwrap(),
            Source::Echo(&local)
        )
        .is_none());
        assert!(verify(&png[..18], Source::Echo(&local)).is_none());
    }
}
