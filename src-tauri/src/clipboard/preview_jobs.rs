//! 复制图片文件时的预览：先按文件入库，图在这条线程里慢慢出。
//!
//! 读原文件可能很慢（休眠的硬盘、几千万像素的照片），macOS 上还可能弹授权框、一直等到用户回答。放在入库线程里做的话，
//! 这期间复制的别的东西都在后面排队，排多了还会丢。这里卡住只是后面几张图的预览晚一点。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use image::RgbaImage;
use parking_lot::{Condvar, Mutex, MutexGuard};
use tauri::{AppHandle, Emitter};

use super::file_preview::{self, Made};
use super::{image_clip, ClipChanged};
use crate::error::AppResult;
use crate::events;
use crate::paths::AppPaths;
use crate::platform::{self, AppInfo, ReadFor};
use crate::state::state;
use crate::storage::{clipboard as repo, clipboard::ClipItem, clipboard::NewClip, Db};

/// 刚复制的一条图片文件
pub struct Job {
    pub id: i64,
    pub path: PathBuf,
    pub source: Option<AppInfo>,
    /// 剪贴板上一起放着的位图
    pub bitmap: Option<RgbaImage>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Job>,
    /// 正在做的那条
    doing: Option<i64>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { waiting: VecDeque::new(), doing: None });
static READY: Condvar = Condvar::new();
/// 排着队的最多这么多条，再多丢最老的：看到那张卡片时还会再补（`ensure_file_preview`）
const MAX_WAITING: usize = 16;
/// 其中带着位图的最多这么多条（一张可能上百 MB），再多就把最老那条的位图扔掉，只剩去读文件
const MAX_BITMAPS: usize = 2;
/// 有的程序先放文件地址、再写完图片：没读出来过这么久再试一次
const RETRY: Duration = Duration::from_millis(500);

pub fn start(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("clipboard-preview".into())
        .spawn(move || loop {
            let job = next();
            let id = job.id;
            match run(&app, job) {
                Ok(true) => {
                    let _ = app.emit(events::CLIPBOARD_CHANGED, ClipChanged { id, is_new: false });
                }
                Ok(false) => {}
                Err(err) => tracing::debug!(id, "图片文件的预览没出来：{err}"),
            }
            QUEUE.lock().doing = None;
        });
}

/// 入库线程「查到同一个路径的那条、排上队」和这里「把那条换成图片」不能交错，两边都先拿这把锁：
/// 要么换之前就看得到后来那次在排队，要么后来那次查不到这条、自己新记一条
pub fn hold() -> MutexGuard<'static, ()> {
    static SWAP: Mutex<()> = Mutex::new(());
    SWAP.lock()
}

pub fn add(job: Job) {
    push(&mut QUEUE.lock().waiting, job);
    READY.notify_one();
}

fn push(waiting: &mut VecDeque<Job>, job: Job) {
    // 同一条又复制了一遍：前面那次还没做就不用做了，图以这次的为准
    waiting.retain(|j| j.id != job.id);
    if job.bitmap.is_some() && waiting.iter().filter(|j| j.bitmap.is_some()).count() >= MAX_BITMAPS {
        if let Some(oldest) = waiting.iter_mut().find(|j| j.bitmap.is_some()) {
            oldest.bitmap = None;
        }
    }
    if waiting.len() >= MAX_WAITING {
        waiting.pop_front();
    }
    waiting.push_back(job);
}

fn next() -> Job {
    let mut queue = QUEUE.lock();
    loop {
        if let Some(job) = queue.waiting.pop_front() {
            queue.doing = Some(job.id);
            return job;
        }
        READY.wait(&mut queue);
    }
}

/// 这条的预览是不是已经在出了。界面看到新卡片会来要，不用同时解两遍，出好了会发 `clipboard-changed`
pub fn pending(id: i64) -> bool {
    let queue = QUEUE.lock();
    queue.doing == Some(id) || queue.waiting.iter().any(|j| j.id == id)
}

/// 做一条，返回记录变没变
fn run(app: &AppHandle, job: Job) -> AppResult<bool> {
    let st = state(app);
    let seen = st.db.with(|c| repo::get_item(c, job.id))?;
    if seen.kind != "files" || seen.concealed || seen.remote {
        return Ok(false);
    }
    let settings = st.settings.read().clipboard.clone();
    let only_file = job.bitmap.is_none() && file_preview::may_open(&job.path, job.source.as_ref());
    let mut made = Made::Unread;
    for again in [false, true] {
        if again {
            std::thread::sleep(RETRY);
        }
        let readable = only_file && platform::may_read_file(&job.path, ReadFor::Copied);
        // 还在写的先等它写完
        if let Some(not_yet) = readable.then(|| file_preview::wait_written(&job.path)).flatten() {
            made = not_yet;
            continue;
        }
        // 别的 App 容器里的临时图：复制那一刻不能在监听线程里读（可能弹授权框），先按文件记了，现在读出来换成图片记录。
        // 这种文件过一会儿就被清掉，只记路径的话以后粘贴不出来
        if readable && platform::is_temp_image(&job.path) {
            if let Some(mut snap) = platform::read_temp_image(&job.path) {
                platform::file_read_ok(&job.path);
                if let Some(image) = image_clip(app, &mut snap, &settings)? {
                    return swap(app, &seen, &image);
                }
            }
        }
        made = file_preview::make(
            &st.paths,
            &job.path,
            job.source.as_ref(),
            settings.max_image_mb,
            job.bitmap.as_ref(),
            ReadFor::Copied,
        );
        if !matches!(made, Made::Unfit(_) | Made::Unread) {
            break;
        }
    }
    apply(&st.db, &st.paths, &seen, made)
}

/// 把 `seen` 换成读出来的图，返回历史变没变
fn swap(app: &AppHandle, seen: &ClipItem, image: &NewClip) -> AppResult<bool> {
    let st = state(app);
    let done = {
        let _hold = hold();
        let again = QUEUE.lock().waiting.iter().any(|j| j.id == seen.id);
        become_image(&st.db, &st.paths, seen, image, again)?
    };
    // 图片记录会同步，文件记录不会：换成图之后补发。读图的时候又复制了别的就不发了：
    // 对方收到就放进剪贴板，会把后复制的那份顶掉
    if let Some(id) = done {
        if st.db.with(|c| repo::latest_kind(c))?.is_some_and(|(last, _)| last == id) {
            crate::sync::on_local(app, id);
        }
    }
    Ok(done.is_some())
}

/// 出好的预览写进 `seen` 那条，返回记录变没变。先改库、再删文件，而且只删改之前库里记着的那一个：
/// 哪一步断了，最多留下没人用的文件（启动后的维护会清），不会让记录指着已经删掉的图
pub fn apply(db: &Db, paths: &AppPaths, seen: &ClipItem, made: Made) -> AppResult<bool> {
    let remove = |rel: &str| {
        let _ = std::fs::remove_file(paths.abs(rel));
    };
    match made {
        Made::Ready(p) => {
            let set = db.with(|c| {
                repo::set_file_preview(c, seen, Some(&p.rel), p.len, Some(p.width), Some(p.height))
            });
            // 没写进去（中间又复制过、删了这条）：刚出的这份没人用
            if !matches!(set, Ok(true)) {
                remove(&p.rel);
                return set;
            }
            seen.thumb_path.as_deref().into_iter().for_each(remove);
            Ok(true)
        }
        // 同一个路径换成了别的内容，出不了图：原来那张图已经对不上了。大小没变的、当时没记大小的说不准，留着
        Made::Unfit(len) if seen.thumb_path.is_some() && seen.size_bytes.is_some_and(|old| old != len) => {
            let set = db.with(|c| repo::set_file_preview(c, seen, None, None, None, None))?;
            if set {
                seen.thumb_path.as_deref().into_iter().for_each(remove);
            }
            Ok(set)
        }
        // 只是没读到：原来的图留着
        Made::Unfit(_) | Made::Unread | Made::Skip => Ok(false),
    }
}

/// 先按文件记的 `seen` 换成图片记录 `image`（图已经写进数据目录）。返回这张图现在是哪一条，没换成是 None。
/// `again`：读图的时候同一个路径又复制了一次，还排着队
fn become_image(db: &Db, paths: &AppPaths, seen: &ClipItem, image: &NewClip, again: bool) -> AppResult<Option<i64>> {
    let done = db.with(|c| match &image.file_path {
        _ if again => keep_apart(c, seen, image),
        Some(_) => {
            let old = seen.thumb_path.clone().into_iter().collect();
            Ok(repo::files_to_image(c, seen, image)?.then_some((seen.id, old)))
        }
        // 没有文件：历史里已经有同样的一张图（见 `image_clip`）
        None => merge_into_same(c, seen, &image.hash),
    });
    let unused: Vec<String> = match &done {
        Ok(Some((_, old))) => old.clone(),
        // 没换成：刚写的图没人用
        _ => [&image.file_path, &image.thumb_path].into_iter().flatten().cloned().collect(),
    };
    for rel in unused {
        let _ = std::fs::remove_file(paths.abs(&rel));
    }
    Ok(done?.map(|(id, _)| id))
}

/// 程序反复用同一个临时文件名，又复制了一张：`seen` 那条留给后面那次去换，这张另记一条，时间、来源照 `seen` 的。
/// 不然那条先换成了这张图，后面那张就没地方记了
fn keep_apart(c: &mut rusqlite::Connection, seen: &ClipItem, image: &NewClip) -> AppResult<Option<(i64, Vec<String>)>> {
    let from = repo::get_detail(c, seen.id)?;
    if from.item.kind != "files" || from.item.concealed || from.item.files != seen.files {
        return Ok(None);
    }
    let id = if image.file_path.is_some() {
        let item = NewClip {
            source_app: from.item.source_app,
            source_app_path: from.source_app_path,
            source_icon: from.item.source_icon,
            device_kind: from.item.device_kind,
            at: Some(seen.last_used_at),
            ..image.clone()
        };
        repo::insert(c, &item)?
    } else {
        let Some(same) = repo::find_duplicate(c, &image.hash)? else { return Ok(None) };
        repo::touch_at(c, same, seen.last_used_at)?;
        same
    };
    Ok(Some((id, Vec::new())))
}

/// 历史里已经有这张图：让那条冒到复制它的那个时候（读图可能等了很久，这期间复制的别的还排在它前面），
/// 刚记的文件记录不留。用户已经动过它（置顶、收藏、备注、分组）就留着。返回那条的编号和跟着删掉的文件
fn merge_into_same(c: &mut rusqlite::Connection, seen: &ClipItem, hash: &str) -> AppResult<Option<(i64, Vec<String>)>> {
    let Some(same) = repo::find_duplicate(c, hash)?.filter(|id| *id != seen.id) else { return Ok(None) };
    let now = repo::get_item(c, seen.id)?;
    let touched = now.pinned || now.favorite || now.note.is_some() || now.group_id.is_some();
    if touched || now.kind != "files" || now.files != seen.files {
        return Ok(None);
    }
    repo::touch_at(c, same, now.last_used_at)?;
    Ok(Some((same, repo::delete(c, &[seen.id])?)))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::imaging;

    fn job(id: i64, bitmap: bool) -> Job {
        let bitmap = bitmap.then(|| RgbaImage::new(1, 1));
        Job { id, path: "/tmp/a.png".into(), source: None, bitmap }
    }

    #[test]
    fn queue_keeps_the_latest_and_few_bitmaps() {
        let mut q = VecDeque::new();
        for (id, bitmap) in [(1, true), (2, false), (3, true), (4, true), (2, true)] {
            push(&mut q, job(id, bitmap));
        }
        // 3、4 之后又来了带位图的 2：最老的 3 让出位图，但还排着
        let state: Vec<_> = q.iter().map(|j| (j.id, j.bitmap.is_some())).collect();
        assert_eq!(state, [(1, false), (3, false), (4, true), (2, true)]);
        for id in 10..40 {
            push(&mut q, job(id, false));
        }
        assert_eq!(q.len(), MAX_WAITING);
        assert_eq!(q.back().unwrap().id, 39);
    }

    struct Desk {
        dir: PathBuf,
        paths: AppPaths,
        db: Db,
    }

    impl Desk {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("dato-jobs-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join("data")).unwrap();
            Self { paths: AppPaths::for_test(dir.join("data")), db: Db::open_in_memory().unwrap(), dir }
        }

        fn insert(&self, file: &Path) -> i64 {
            let file = file.to_string_lossy().into_owned();
            let item = NewClip { kind: "files".into(), hash: file.clone(), files: vec![file], ..Default::default() };
            self.db.with(|c| repo::insert(c, &item)).unwrap()
        }

        fn item(&self, id: i64) -> ClipItem {
            self.db.with(|c| repo::get_item(c, id)).unwrap()
        }

        /// 数据目录里剪贴板的文件
        fn files(&self) -> usize {
            fn count(dir: &Path) -> usize {
                std::fs::read_dir(dir).map_or(0, |d| {
                    d.flatten().map(|e| if e.path().is_dir() { count(&e.path()) } else { 1 }).sum()
                })
            }
            count(&self.dir.join("data"))
        }

        fn make(&self, file: &Path) -> Made {
            file_preview::make(&self.paths, file, None, 1, None, ReadFor::Copied)
        }

        fn exists(&self, rel: &Option<String>) -> bool {
            rel.as_deref().is_some_and(|r| self.paths.abs(r).exists())
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn picture(w: u32, h: u32) -> Vec<u8> {
        imaging::encode_png(&RgbaImage::from_pixel(w, h, image::Rgba([w as u8, h as u8, 7, 255]))).unwrap()
    }

    /// 同一个路径再复制一次：换成别的图就换预览；内容不是图了、大小也变了就清掉；只是读不到就留着
    #[test]
    fn copying_the_same_path_again() {
        let desk = Desk::new();
        let file = desk.dir.join("chat.png");
        let id = desk.insert(&file);
        std::fs::write(&file, picture(90, 60)).unwrap();
        assert!(apply(&desk.db, &desk.paths, &desk.item(id), desk.make(&file)).unwrap());
        let first = desk.item(id);
        assert_eq!((first.width, first.height), (Some(90), Some(60)));
        assert!(desk.exists(&first.thumb_path));

        std::fs::write(&file, picture(50, 70)).unwrap();
        assert!(apply(&desk.db, &desk.paths, &first, desk.make(&file)).unwrap());
        let second = desk.item(id);
        assert_eq!((second.width, second.height), (Some(50), Some(70)));
        assert!(desk.exists(&second.thumb_path) && !desk.exists(&first.thumb_path));

        // 文件没了：图留着
        std::fs::remove_file(&file).unwrap();
        assert!(!apply(&desk.db, &desk.paths, &second, desk.make(&file)).unwrap());
        assert!(desk.exists(&desk.item(id).thumb_path));
        // 大小一样、解不开（比如正在写）：说不准是不是换了，也留着
        std::fs::write(&file, vec![0; second.size_bytes.unwrap() as usize]).unwrap();
        assert!(!apply(&desk.db, &desk.paths, &second, desk.make(&file)).unwrap());
        assert!(desk.exists(&desk.item(id).thumb_path));

        // 换成了别的东西：旧图、旧尺寸都清掉
        std::fs::write(&file, b"not a picture").unwrap();
        assert!(apply(&desk.db, &desk.paths, &second, desk.make(&file)).unwrap());
        let last = desk.item(id);
        assert_eq!((last.thumb_path, last.size_bytes, last.width, last.height), (None, None, None, None));
        assert_eq!(last.files, first.files);
        assert_eq!(desk.files(), 0);
    }

    /// 出图的时候这条又变过、被删了：刚出的那份删掉，库里现在记着的图不能动
    #[test]
    fn a_late_preview_deletes_only_its_own_file() {
        let desk = Desk::new();
        let file = desk.dir.join("a.png");
        std::fs::write(&file, picture(90, 60)).unwrap();
        let id = desk.insert(&file);
        let seen = desk.item(id);
        assert!(apply(&desk.db, &desk.paths, &seen, desk.make(&file)).unwrap());
        let now = desk.item(id).thumb_path;
        assert!(!apply(&desk.db, &desk.paths, &seen, desk.make(&file)).unwrap());
        assert_eq!(desk.item(id).thumb_path, now);
        assert!(desk.exists(&now));
        assert_eq!(desk.files(), 1);

        let seen = desk.item(id);
        let made = desk.make(&file);
        for rel in desk.db.with(|c| repo::delete(c, &[id])).unwrap() {
            std::fs::remove_file(desk.paths.abs(&rel)).unwrap();
        }
        assert!(!apply(&desk.db, &desk.paths, &seen, made).unwrap());
        assert_eq!(desk.files(), 0);
    }

    fn stored_image(desk: &Desk, hash: &str) -> NewClip {
        let put = |ext: &str| {
            let rel = desk.paths.new_rel_file("clipboard", ext).unwrap();
            std::fs::write(desk.paths.abs(&rel), "x").unwrap();
            Some(rel)
        };
        NewClip { kind: "image".into(), hash: hash.into(), file_path: put("jpg"), thumb_path: put("thumb.jpg"), ..Default::default() }
    }

    #[test]
    fn a_temp_picture_becomes_an_image_item() {
        let desk = Desk::new();
        let id = desk.insert(Path::new("/tmp/a.jpg"));
        let image = stored_image(&desk, "pixels");
        let seen = desk.item(id);
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &image, false).unwrap(), Some(id));
        assert_eq!(desk.item(id).kind, "image");
        assert!(desk.exists(&desk.item(id).file_path));
        assert_eq!(desk.files(), 2);

        // 晚到的一次：已经换过了，刚写的那份删掉，记录和它的图不动
        let late = stored_image(&desk, "late");
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &late, false).unwrap(), None);
        assert_eq!(desk.files(), 2);
        assert!(desk.exists(&desk.item(id).file_path) && desk.exists(&desk.item(id).thumb_path));

        // 又复制了同一张：不留两条，原来那条冒上来
        let same = NewClip { kind: "image".into(), hash: "pixels".into(), ..Default::default() };
        let again = desk.insert(Path::new("/tmp/b.jpg"));
        assert_eq!(become_image(&desk.db, &desk.paths, &desk.item(again), &same, false).unwrap(), Some(id));
        assert!(desk.db.with(|c| repo::get_item(c, again)).is_err());
        // 用户已经置顶了那条文件记录：留着
        let kept = desk.insert(Path::new("/tmp/c.jpg"));
        let seen = desk.item(kept);
        desk.db.with(|c| repo::set_flag(c, kept, "pinned", true)).unwrap();
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &same, false).unwrap(), None);
        assert_eq!(desk.item(kept).kind, "files");
        assert_eq!(desk.files(), 2);
    }

    /// 历史里的编号和类型，最近用过的在前
    fn order(desk: &Desk) -> Vec<(i64, String)> {
        let all = repo::ClipQuery { limit: 50, ..Default::default() };
        desk.db.with(|c| repo::query(c, &all)).unwrap().items.into_iter().map(|i| (i.id, i.kind)).collect()
    }

    fn copy_text(desk: &Desk, text: &str) -> i64 {
        std::thread::sleep(Duration::from_millis(3));
        let item = NewClip { kind: "text".into(), hash: text.into(), content_text: Some(text.into()), ..Default::default() };
        desk.db.with(|c| repo::insert(c, &item)).unwrap()
    }

    /// 图读得慢，读完时用户已经又复制了别的：合并到旧图上，旧图也只冒到复制它的那个时候
    #[test]
    fn a_slow_picture_stays_behind_what_was_copied_later() {
        let desk = Desk::new();
        let old = desk.db.with(|c| repo::insert(c, &stored_image(&desk, "pixels"))).unwrap();
        copy_text(&desk, "中间的");
        std::thread::sleep(Duration::from_millis(3));
        let file = desk.insert(Path::new("/tmp/a.jpg"));
        let seen = desk.item(file);
        let text = copy_text(&desk, "后复制的");
        std::thread::sleep(Duration::from_millis(3));
        let same = NewClip { kind: "image".into(), hash: "pixels".into(), ..Default::default() };
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &same, false).unwrap(), Some(old));
        assert_eq!(order(&desk)[..2], [(text, "text".into()), (old, "image".into())]);
        assert!(desk.db.with(|c| repo::get_item(c, file)).is_err());
        // 照这个顺序，补发同步时最新的是文字：图不发，不会顶掉对方剪贴板里的文字
        assert_eq!(desk.db.with(|c| repo::latest_kind(c)).unwrap(), Some((text, "text".into())));
    }

    /// 同一个临时文件名连着复制两张不同的图，第二张赶在第一张读图、编码的时候：两张都要有，第二张在前面
    #[test]
    fn two_pictures_through_the_same_temp_file_are_both_kept() {
        let desk = Desk::new();
        let path = "/tmp/a.jpg".to_string();
        let first = NewClip {
            kind: "files".into(), hash: path.clone(), files: vec![path.clone()],
            source_app: Some("微信".into()), device_kind: Some("mac".into()), ..Default::default()
        };
        let id = desk.db.with(|c| repo::insert(c, &first)).unwrap();
        let seen = desk.item(id);
        std::thread::sleep(Duration::from_millis(3));
        // 第二次复制：查重命中同一条，冒上来、排上队
        assert_eq!(desk.db.with(|c| repo::find_duplicate(c, &path)).unwrap(), Some(id));
        desk.db.with(|c| repo::touch(c, id)).unwrap();
        // 第一次读完了
        let apart = become_image(&desk.db, &desk.paths, &seen, &stored_image(&desk, "one"), true).unwrap().unwrap();
        assert_ne!(apart, id);
        let one = desk.item(apart);
        assert_eq!((one.kind.as_str(), one.last_used_at, one.created_at), ("image", seen.last_used_at, seen.last_used_at));
        assert_eq!((one.source_app.as_deref(), one.device_kind.as_deref()), (Some("微信"), Some("mac")));
        assert_eq!(desk.item(id).kind, "files");
        // 轮到第二次
        let seen = desk.item(id);
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &stored_image(&desk, "two"), false).unwrap(), Some(id));
        assert_eq!(order(&desk), [(id, "image".into()), (apart, "image".into())]);
        assert_eq!(desk.files(), 4);

        // 第一次读的时候文件已经是第二张了：两次读出来一样，只留一条，冒到第二次复制的时候
        let id = desk.insert(Path::new(&path));
        let seen = desk.item(id);
        let same = NewClip { kind: "image".into(), hash: "one".into(), ..Default::default() };
        std::thread::sleep(Duration::from_millis(3));
        desk.db.with(|c| repo::touch(c, id)).unwrap();
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &same, true).unwrap(), Some(apart));
        assert_eq!(desk.item(apart).last_used_at, seen.last_used_at);
        let seen = desk.item(id);
        assert_eq!(become_image(&desk.db, &desk.paths, &seen, &same, false).unwrap(), Some(apart));
        assert_eq!(desk.item(apart).last_used_at, seen.last_used_at);
        assert_eq!((order(&desk).len(), desk.files()), (2, 4));
    }
}
