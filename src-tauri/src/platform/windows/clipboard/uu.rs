//! UU 远程有时把刚复制的本机图片回传成单个虚拟 PNG 文件。聊天框此时读不到
//! 位图。只有确认像素完全相同才同时提供图片和文件；不接管其余远程复制。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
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
use windows::Win32::UI::Shell::FILEDESCRIPTORW;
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
static BUSY: AtomicBool = AtomicBool::new(false);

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

/// UU 自动生成的文件名是截图时的毫秒时间戳。拒绝路径、多项、目录和普通命名的文件。
fn candidate(group: &[u8], recorded: SystemTime) -> Option<(String, usize)> {
    if group.get(..4)? != 1u32.to_le_bytes() {
        return None;
    }
    let bytes = group.get(4..4 + std::mem::size_of::<FILEDESCRIPTORW>())?;
    // SAFETY: 已检查完整长度，FILEDESCRIPTORW 是无指针的 packed 结构体。
    let desc = unsafe { bytes.as_ptr().cast::<FILEDESCRIPTORW>().read_unaligned() };
    let size = desc.nFileSizeLow as usize;
    if desc.dwFlags & 0x40 == 0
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
    let timestamp = digits.parse::<u128>().ok()?;
    (recorded
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .abs_diff(timestamp)
        <= 5000)
        .then_some((name, size))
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

struct Echo {
    name: String,
    bytes: Vec<u8>,
    image: image::RgbaImage,
    origin: Vec<u8>,
}

fn verify(bytes: &[u8], local: &LocalImage) -> Option<image::RgbaImage> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || !clipboard::encoded_image_ok(bytes) {
        return None;
    }
    let dimensions =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png)
            .into_dimensions()
            .ok()?;
    if dimensions != local.dimensions {
        return None;
    }
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    (clipboard::image_hash(&image) == local.hash).then_some(image)
}

fn receive(proxy: &Proxy, local: &LocalImage, expected: u32) -> Option<Echo> {
    // SAFETY: 仅在初始化了 OLE 的工作线程使用对象，不带出线程。
    let obj = unsafe { OleGetClipboard() }.ok()?;
    if !proxy.matches(expected) {
        return None;
    }
    let group = Medium::block(&obj, proxy.group, 1024)?;
    let (name, size) = candidate(&group, local.recorded)?;
    if sequence_number() != expected {
        return None;
    }
    let bytes = Medium::png(&obj, proxy.contents, size)?;
    if sequence_number() != expected {
        return None;
    }
    let image = verify(&bytes, local)?;
    // 仅沿用这次实际回传的来源标记，避免重新同步；绝不附到新截图或其他内容上。
    let origin = Medium::block(&obj, proxy.origin, 64)?;
    Some(Echo {
        name,
        bytes,
        image,
        origin,
    })
}

fn publish(app: &AppHandle, proxy: &Proxy, expected: u32, echo: Echo) -> AppResult<()> {
    if !proxy.matches(expected) || !clipboard::want_images(false) {
        return Ok(());
    }
    // 应用临时目录由下次启动清理。文件名已限定为 13 位数字和 .png。
    let dir = state(app)
        .paths
        .temp()
        .join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir(&dir)?;
    let path = dir.join(&echo.name);
    let mut published = false;
    let result = (|| -> AppResult<()> {
        std::fs::write(&path, &echo.bytes)?;
        let entries = prepare(echo.entries(proxy, &path))?;
        let guard = open_for_write()?;
        // 等待传输、解码或打开剪贴板期间，用户可能已经复制了其他内容。
        if !proxy.matches(expected) {
            return Ok(());
        }
        let ignore = IgnoreGuard::begin(app);
        let seq = write_entries(&guard, entries)?;
        published = true;
        ignore.finish_at(seq);
        drop(guard);
        tracing::info!("UU 远程回传了相同截图，已保留文件并补回图片格式");
        Ok(())
    })();
    if !published {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(dir);
    }
    result
}

impl Echo {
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

pub(crate) fn check_image_echo(app: &AppHandle, local: LocalImage, expected: u32) {
    if !local.recorded.elapsed().is_ok_and(|age| age <= WINDOW) {
        return;
    }
    let Some(proxy) = Proxy::current(expected) else {
        return;
    };
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }
    let release = Release;
    let app = app.clone();
    // 远端文件流可能很慢，不能占用剪贴板、监听线程、入库线程或界面线程。
    let _ = std::thread::Builder::new()
        .name("clipboard-image-echo".into())
        .spawn(move || {
            let _release = release;
            if !proxy.matches(expected) {
                return;
            }
            // SAFETY: 新建的 STA；所有 COM 对象都在对应的 OleUninitialize 前释放。
            let echo = unsafe {
                if OleInitialize(None).is_err() {
                    return;
                }
                let result = receive(&proxy, &local, expected);
                OleUninitialize();
                result
            };
            if let Some(echo) = echo {
                if let Err(err) = publish(&app, &proxy, expected, echo) {
                    tracing::warn!("补充截图格式失败：{err}");
                }
            }
        });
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
        let valid = group("1788000000012.png");
        assert_eq!(candidate(&valid, recorded).unwrap().1, 120);
        for name in [
            "work.png",
            "1788000000012.zip",
            "1788000006000.png",
            "../1788000000.png",
            "1788000000012.png.cmd",
        ] {
            assert!(candidate(&group(name), recorded).is_none(), "{name}");
        }
        for (index, value) in [(0, 2), (4, 0), (40, 16), (68, 1), (72, 0), (75, 8)] {
            let mut bad = valid.clone();
            bad[index] = value;
            assert!(candidate(&bad, recorded).is_none());
        }
        assert!(candidate(&valid[..20], recorded).is_none());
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
        assert_eq!(verify(&png, &local).unwrap(), image);
        image.get_pixel_mut(0, 0).0[2] -= 1;
        assert!(verify(&crate::imaging::encode_png(&image).unwrap(), &local).is_none());
        assert!(verify(&png[..18], &local).is_none());
    }
}
