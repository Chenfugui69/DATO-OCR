//! 截图库：每次截图完成都存一份（文件 + 数据库），主窗口「截图库」页查看（规格 02 §3.8.5）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use image::RgbaImage;
use parking_lot::Mutex;
use tauri::{AppHandle, Emitter};

use crate::error::{AppError, AppResult};
use crate::paths::thumb_rel;
use crate::state::state;
use crate::storage::screenshots::{self, NewShot};
use crate::{events, imaging};

/// 截图库里 GIF 的 kind（另外两种是 normal、longshot）
pub const KIND_GIF: &str = "gif";

/// 正往截图库里存的有几张
static WRITING: AtomicU32 = AtomicU32::new(0);

/// 存的时候拿着，丢掉就算存完了
struct Writing;

impl Writing {
    fn begin() -> Self {
        WRITING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 还有没存完的：退出之前要等一等（见 lib.rs 的 `quit`）
pub fn is_writing() -> bool {
    WRITING.load(Ordering::SeqCst) > 0
}

/// 另起线程去存，不耽误用户要的事。起线程之前就记上"正在存"：不然刚复制完就退出，
/// 线程还没跑起来，退出那边看着像没有东西要等
pub fn later(work: impl FnOnce() + Send + 'static) {
    let writing = Writing::begin();
    std::thread::spawn(move || {
        let _writing = writing;
        work();
    });
}

/// 存一张。存之前先看图里有没有两步验证的二维码，有就不存（密钥就在那张图里）。
/// 这一眼要几十到几百毫秒，所以只在后台线程上、用户要的事情做完之后调
pub fn add(
    app: &AppHandle,
    image: &RgbaImage,
    kind: &str,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
) -> AppResult<i64> {
    let _writing = Writing::begin();
    if crate::totp::guard::has_secret(image) {
        crate::totp::guard::tell_kept_out(app);
        return Err(AppError::msg("图里有两步验证的二维码，没有存进截图库"));
    }
    store(app, image, kind, source_app, annotated, scale, None)
}

/// 一份还会接着改的图（拼图窗口里的）在截图库里是哪一条，和那一条存的是什么内容。
/// 同样的内容再输出一次不存第二遍；挪过、标过再输出，更新原来那条，不留下一串没调好的稿子
#[derive(Debug, Default)]
pub struct Shelf {
    /// 存的是什么内容、编号
    row: Mutex<Option<(u64, i64)>>,
    /// 「复制并保存」自动存过的文件
    file: Mutex<Option<(u64, PathBuf)>>,
    /// 用户自己输出过了，关窗时不用再替他存
    given: AtomicBool,
}

impl Shelf {
    /// 用户输出过了（复制、另存这些真的做成了）
    pub fn give(&self) {
        self.given.store(true, Ordering::SeqCst);
    }

    /// 用户输出的这份另起线程去存。排上队就算输出过，不等后面的事：上传要等网络，等传完再算的话，
    /// 传着的时候、没传成以后关窗，又会替用户存一遍
    pub fn give_later(self: Arc<Self>, put: impl FnOnce(&Self) + Send + 'static) {
        self.give();
        later(move || put(&self));
    }

    /// 没输出就关窗、退出时要不要替用户存一份。`to_library`：「截图存进截图库」开着没有。
    /// 问几次都行：退出时存过一次、等录像的工夫又改了，要照最后的样子再存；没改的 `put` 认得出来，不多存
    pub fn wanted(&self, to_library: bool) -> bool {
        to_library && !self.given.load(Ordering::SeqCst)
    }

    /// 已经在截图库里有一条了。正在存的话等它存完，别在主线程上调
    pub fn stored(&self) -> bool {
        self.row.lock().is_some()
    }

    /// 同 `add`，只在后台线程上调
    pub fn put(
        &self,
        app: &AppHandle,
        image: &RgbaImage,
        source_app: Option<String>,
        annotated: bool,
        scale: f64,
    ) -> AppResult<i64> {
        let _writing = Writing::begin();
        let alive = |id| state(app).db.with(|c| screenshots::get(c, id)).is_ok();
        self.settle(crate::totp::guard::fingerprint(image), alive, |over| {
            if crate::totp::guard::has_secret(image) {
                crate::totp::guard::tell_kept_out(app);
                return Err(AppError::msg("图里有两步验证的二维码，没有存进截图库"));
            }
            store(app, image, "normal", source_app, annotated, scale, over)
        })
    }

    /// 存的时候一直拿着锁：刚输出完又马上关窗，两处会同时来存，后来的要看得到前一个存了什么。
    /// 这把锁只归这一份图，主线程不碰。`alive`：那一条还在不在（用户可能已经在截图库里删了）
    fn settle(
        &self,
        content: u64,
        alive: impl Fn(i64) -> bool,
        store: impl FnOnce(Option<i64>) -> AppResult<i64>,
    ) -> AppResult<i64> {
        let mut last = self.row.lock();
        let kept = last.filter(|&(_, id)| alive(id));
        if let Some((_, id)) = kept.filter(|&(stored, _)| stored == content) {
            return Ok(id);
        }
        let id = store(kept.map(|(_, id)| id))?;
        *last = Some((content, id));
        Ok(id)
    }

    /// 「复制并保存」：连着复制同一张，文件只存一个。挪过再复制的另存一个 ——
    /// 用户文件夹里的东西不去改写，他可能已经拿去用了
    pub fn save_once(
        &self,
        image: &RgbaImage,
        save: impl FnOnce() -> AppResult<PathBuf>,
    ) -> AppResult<()> {
        let content = crate::totp::guard::fingerprint(image);
        let mut last = self.file.lock();
        if last.as_ref().is_some_and(|(saved, path)| *saved == content && path.exists()) {
            return Ok(());
        }
        *last = Some((content, save()?));
        Ok(())
    }
}

/// 先存、再在旁边看有没有两步验证的二维码，有就删掉。截图转识字用：识字窗口等着要编号，等不了那一眼
pub fn add_then_check(
    app: &AppHandle,
    image: &Arc<RgbaImage>,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
) -> AppResult<i64> {
    let id = store(app, image, "normal", source_app, annotated, scale, None)?;
    let (app, image) = (app.clone(), image.clone());
    later(move || {
        if crate::totp::guard::has_secret(&image) {
            crate::totp::guard::tell_kept_out(&app);
            if let Err(err) = delete(&app, &[id]) {
                tracing::error!(id, "带两步验证二维码的截图没删掉：{err}");
            }
        }
    });
    Ok(id)
}

/// `over`：换掉这一条的图（编号、收藏、备注都不动），没有就新存一条
fn store(
    app: &AppHandle,
    image: &RgbaImage,
    kind: &str,
    source_app: Option<String>,
    annotated: bool,
    scale: f64,
    over: Option<i64>,
) -> AppResult<i64> {
    let _writing = Writing::begin();
    let st = state(app);
    let rel = st.paths.new_rel_file("screenshots", "png")?;
    let bytes = imaging::encode_png_scaled(image, scale)?;
    let size = bytes.len() as u64;
    std::fs::write(st.paths.abs(&rel), &bytes)?;
    let thumb = thumb_rel(&rel);
    let thumb = match imaging::write_card_thumbnail(image, &st.paths.abs(&thumb)) {
        Ok(()) => Some(thumb),
        Err(err) => {
            tracing::warn!("生成截图缩略图失败：{err}");
            None
        }
    };
    let shot = NewShot {
        file_path: rel,
        thumb_path: thumb,
        width: image.width(),
        height: image.height(),
        size_bytes: size,
        kind: kind.to_string(),
        source_app,
        has_annotations: annotated,
    };
    let (id, old) = st.db.with(|c| {
        if let Some(id) = over {
            if let Some(old) = screenshots::replace_image(c, id, &shot)? {
                return Ok((id, old));
            }
        }
        Ok((screenshots::insert(c, &shot)?, Vec::new()))
    })?;
    remove_files(app, old);
    let _ = app.emit(events::LIBRARY_CHANGED, ());
    Ok(id)
}

/// 录好的 GIF 也进截图库：在数据目录里留一份（保存目录里那份用户可能挪走、删掉），缩略图用第一帧。
pub fn add_gif(app: &AppHandle, path: &Path) -> AppResult<i64> {
    let st = state(app);
    let first = gif_first_frame(path)?;
    let rel = st.paths.new_rel_file("screenshots", "gif")?;
    let size = std::fs::copy(path, st.paths.abs(&rel))?;
    let thumb = thumb_rel(&rel);
    let thumb = match imaging::write_card_thumbnail(&first, &st.paths.abs(&thumb)) {
        Ok(()) => Some(thumb),
        Err(err) => {
            tracing::warn!("生成 GIF 缩略图失败：{err}");
            None
        }
    };
    let shot = NewShot {
        file_path: rel,
        thumb_path: thumb,
        width: first.width(),
        height: first.height(),
        size_bytes: size,
        kind: KIND_GIF.to_string(),
        source_app: None,
        has_annotations: false,
    };
    let id = st.db.with(|c| screenshots::insert(c, &shot))?;
    let _ = app.emit(events::LIBRARY_CHANGED, ());
    Ok(id)
}

/// GIF 的第一帧（我们自己录的 GIF 第一帧总是整幅画面）。
fn gif_first_frame(path: &Path) -> AppResult<RgbaImage> {
    let bad = |e: &dyn std::fmt::Display| AppError::msg(format!("GIF 读不出来：{e}"));
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options
        .read_info(std::io::BufReader::new(std::fs::File::open(path)?))
        .map_err(|e| bad(&e))?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    let frame = decoder
        .read_next_frame()
        .map_err(|e| bad(&e))?
        .ok_or_else(|| bad(&"没有画面"))?;
    // 第一帧不是整幅的（别处来的 GIF）：贴到一张透明底上
    let mut canvas = RgbaImage::new(w, h);
    if let Some(part) = RgbaImage::from_raw(
        u32::from(frame.width),
        u32::from(frame.height),
        frame.buffer.to_vec(),
    ) {
        image::imageops::replace(
            &mut canvas,
            &part,
            i64::from(frame.left),
            i64::from(frame.top),
        );
    }
    Ok(canvas)
}

/// 手动删除和后台清理都走这里。事务提交后才删文件，整个批次只通知一次。
pub fn delete(app: &AppHandle, ids: &[i64]) -> AppResult<usize> {
    let (removed, files) = state(app).db.with(|c| screenshots::delete(c, ids))?;
    remove_files(app, files);
    if removed > 0 {
        let _ = app.emit(events::LIBRARY_CHANGED, ());
    }
    Ok(removed)
}

/// 删掉记录已经不用的文件。占用中删不掉的，留给下次启动的孤儿清理
fn remove_files(app: &AppHandle, files: Vec<String>) {
    for file in files {
        if let Err(err) = std::fs::remove_file(state(app).paths.abs(&file)) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("清理截图文件失败：{err}");
            }
        }
    }
}

pub fn load_image(app: &AppHandle, id: i64) -> AppResult<RgbaImage> {
    load_scaled(app, id).map(|(image, _)| image)
}

/// 图自己是按几倍截的。`load_scaled` 给 1 的说不清：可能真是一倍屏截的，也可能是没写过倍率的（老截图、
/// Windows 上存的、手机上来的），当不知道
pub fn own_scale(scale: f64) -> Option<f64> {
    (scale != 1.0).then_some(scale)
}

/// 同 `load_image`，带上截图时屏幕的缩放（存在 PNG 里；老截图没有，按 1 算）
pub fn load_scaled(app: &AppHandle, id: i64) -> AppResult<(RgbaImage, f64)> {
    let st = state(app);
    let shot = st.db.with(|c| screenshots::get(c, id))?;
    let path = st.paths.abs(&shot.file_path);
    // GIF 当图片用（贴图、识字）时取第一帧
    if shot.kind == KIND_GIF {
        return Ok((gif_first_frame(&path)?, 1.0));
    }
    let bytes = std::fs::read(&path)?;
    let scale = imaging::png_density(&bytes).unwrap_or(1.0);
    Ok((imaging::decode(&bytes)?, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假的截图库：记下存过几条、改过几次
    #[derive(Default)]
    struct Fake {
        rows: Vec<i64>,
        writes: Vec<Option<i64>>,
    }

    fn put(shelf: &Shelf, lib: &mut Fake, content: u64) -> i64 {
        let rows = lib.rows.clone();
        shelf
            .settle(
                content,
                |id| rows.contains(&id),
                |over| {
                    lib.writes.push(over);
                    Ok(over.unwrap_or_else(|| {
                        lib.rows.push(lib.rows.len() as i64 + 1);
                        lib.rows.len() as i64
                    }))
                },
            )
            .unwrap()
    }

    #[test]
    fn the_same_picture_is_stored_once_and_a_changed_one_updates_it() {
        let (shelf, mut lib) = (Shelf::default(), Fake::default());
        // ⌘S 再点完成：一条
        assert_eq!(put(&shelf, &mut lib, 7), 1);
        assert_eq!(put(&shelf, &mut lib, 7), 1);
        assert_eq!(lib.writes, [None]);
        // 挪过再输出：更新那一条
        assert_eq!(put(&shelf, &mut lib, 8), 1);
        assert_eq!(put(&shelf, &mut lib, 8), 1);
        assert_eq!(lib.writes, [None, Some(1)]);
        assert_eq!(lib.rows, [1]);
        // 用户在截图库里把它删了，再输出就重新存一条
        lib.rows.clear();
        lib.rows.push(5);
        assert_eq!(put(&shelf, &mut lib, 8), 2);
        assert_eq!(lib.writes, [None, Some(1), None]);
    }

    /// 点了「上传」：带打码的图在往截图库里存，网还没传完（或者没传成）就关窗，不能再替用户存一遍
    #[test]
    fn closing_while_an_upload_is_still_going_does_not_store_again() {
        let shelf = Arc::<Shelf>::default();
        assert!(shelf.wanted(true), "还没输出过");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (done, finished) = std::sync::mpsc::channel();
        shelf.clone().give_later(move |shelf| {
            let _ = wait.recv();
            let _ = done.send(shelf.settle(7, |_| true, |over| Ok(over.unwrap_or(1))));
        });
        assert!(!shelf.wanted(true), "还在存、还在传就关窗");
        go.send(()).unwrap();
        assert_eq!(finished.recv().unwrap().unwrap(), 1);
        assert!(shelf.stored() && !shelf.wanted(true), "上传失败以后关窗");
    }

    /// 按了退出还在等录像：先存一份，这期间又改了，走之前照最后的样子更新那一条；没改就不动
    #[test]
    fn changes_made_while_waiting_to_quit_are_kept_too() {
        let (shelf, mut lib) = (Shelf::default(), Fake::default());
        assert!(shelf.wanted(true));
        put(&shelf, &mut lib, 7);
        assert!(shelf.wanted(true), "替用户存的不算他输出过");
        put(&shelf, &mut lib, 7);
        assert!(shelf.wanted(true));
        put(&shelf, &mut lib, 8);
        assert_eq!((lib.rows, lib.writes), (vec![1], vec![None, Some(1)]));
        // 没开「截图存进截图库」、自己输出过的都不替他存
        assert!(!shelf.wanted(false));
        shelf.give();
        assert!(!shelf.wanted(true));
    }

    #[test]
    fn copying_the_same_picture_again_does_not_save_another_file() {
        let path = std::env::temp_dir().join(format!("dato-shelf-{}.png", std::process::id()));
        let picture = |v: u8| RgbaImage::from_pixel(4, 4, image::Rgba([v, v, v, 255]));
        let shelf = Shelf::default();
        let mut files = 0;
        let mut copy = |v| {
            shelf
                .save_once(&picture(v), || {
                    files += 1;
                    std::fs::write(&path, b"x")?;
                    Ok(path.clone())
                })
                .unwrap();
            files
        };
        assert_eq!((copy(1), copy(1)), (1, 1));
        // 挪过、标过的是另一张
        assert_eq!((copy(2), copy(2)), (2, 2));
        // 用户把文件删了，再复制就再存一个
        std::fs::remove_file(&path).unwrap();
        assert_eq!(copy(2), 3);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_failed_write_is_tried_again_next_time() {
        let shelf = Shelf::default();
        assert!(shelf.settle(7, |_| true, |_| Err(AppError::msg("磁盘满了"))).is_err());
        assert_eq!(shelf.settle(7, |_| true, |over| Ok(over.unwrap_or(3))).unwrap(), 3);
        // 换一版内容没写成：原来那条还认着
        assert!(shelf.settle(8, |_| true, |_| Err(AppError::msg("磁盘满了"))).is_err());
        assert_eq!(shelf.settle(7, |_| true, |_| unreachable!()).unwrap(), 3);
    }

    /// 起线程之前就算"正在存"，存完才放开：退出那边靠它决定等不等
    #[test]
    fn quitting_sees_a_write_that_has_not_started_yet() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (done, finished) = std::sync::mpsc::channel();
        later(move || {
            let _ = wait.recv();
            let _ = done.send(());
        });
        assert!(is_writing());
        go.send(()).unwrap();
        finished.recv().unwrap();
        let started = std::time::Instant::now();
        while is_writing() && started.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!is_writing());
    }
}
