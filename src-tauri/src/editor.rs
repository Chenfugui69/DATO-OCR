//! 图片编辑窗口：拼图、长截图完成后、或从截图库里打开一张图时用（规格 03 §7）。
//!
//! 复用截图遮罩里那套标注工具，但工具条固定在窗口底部，图片可滚动查看。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use image::RgbaImage;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::error::{AppError, AppResult};
use crate::image_store::ImageStore;
use crate::library::{self, Shelf};
use crate::platform::{ClipboardPayload, MonitorInfo, WindowHandle};
use crate::state::state;
use crate::totp::guard::{confirm_send, has_secret, tell_kept_out};
use crate::{capture, events, imaging, lifecycle, ocr, pin, platform, wm};

mod collage;
pub use collage::{Collage, Placement};

pub const WINDOW: &str = "editor";

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorDoc {
    pub id: String,
    pub image_id: String,
    pub width: u32,
    pub height: u32,
    pub screenshot_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collage: Option<Collage>,
    /// 从标注选图拼接时，拼之前的那份：按 Esc 退回去。页面只需要知道它的 id
    #[serde(rename = "previousId", skip_serializing_if = "Option::is_none", serialize_with = "id_of")]
    origin: Option<Box<EditorDoc>>,
    /// 退回去时 id 还是原来的，进入排版前发出的慢请求不能再生效，靠它分清
    #[serde(skip)]
    revision: u64,
    /// 拼图（截图多选的、从截图库选图拼的，合并以后也算）才有：输出时按截图设置复制、保存、入库
    #[serde(skip)]
    capture: Option<CollageSource>,
    /// 页面上现在的摆法（`arranged`），还没报上来是 None。没输出就关窗时照它存
    #[serde(skip)]
    layout: Option<Vec<Placement>>,
    /// 页面说这份图上画了东西（`drawn`）。画的只在页面里：页面重新加载以后自己都不记得画过，得这边记着
    #[serde(skip)]
    drawn: bool,
    /// 没存成、没让走，提醒过用户了：是关窗还是退出，从什么时候起再来一次就算「不要了」
    #[serde(skip)]
    told: Option<(Leaving, Instant)>,
    /// 退出前替用户存，没存成的原因
    #[serde(skip)]
    unkept: Option<String>,
    /// 图自己是按几倍截的，页面找聊天内容时按它算头像多大。说不清（手机截图、别处来的图）是 null。
    /// 和窗口现在在哪块屏上没有关系
    #[serde(rename = "scale")]
    own_scale: Option<f64>,
    /// 复制、保存时写进图里的缩放（不知道就是 1）
    #[serde(skip)]
    density: f64,
    /// 截图前的前台窗口：点「完成」关窗后把焦点还给它
    #[serde(skip)]
    focus_back: Option<WindowHandle>,
}

fn id_of<S: serde::Serializer>(doc: &Option<Box<EditorDoc>>, serializer: S) -> Result<S::Ok, S::Error> {
    doc.as_ref().map(|d| &d.id).serialize(serializer)
}

/// 打开的图是哪来的
#[derive(Clone, Copy, Debug)]
pub struct Source {
    pub screenshot_id: Option<i64>,
    /// 复制、保存时写进图里的缩放（不知道就是 1）
    pub density: f64,
    /// 图自己是按几倍截的，说不清是 None
    pub own_scale: Option<f64>,
    /// 截图前的前台窗口
    pub focus_back: Option<WindowHandle>,
}

impl Source {
    /// 自己截的图，知道是按几倍截的
    pub fn shot(screenshot_id: Option<i64>, scale: f64) -> Self {
        Self {
            screenshot_id,
            density: scale,
            own_scale: Some(scale),
            focus_back: None,
        }
    }
}

/// 截图点「完成」过来的拼图，截图那边知道的事
#[derive(Debug)]
pub struct Captured {
    /// 截图时的前台程序名
    pub app: Option<String>,
    pub annotated: bool,
    pub focus_back: Option<WindowHandle>,
    /// 遮罩自动扫码时已经在选区里扫到过两步验证的二维码
    pub secret: bool,
}

/// 拼图的来历。后台存图时窗口可能已经关了、换了下一张，所以后两样各自共享着，不跟着 `CURRENT` 走
#[derive(Clone, Debug)]
struct CollageSource {
    /// 截图时的前台程序名，不是截来的没有
    app: Option<String>,
    annotated: bool,
    /// 在截图库里是哪一条、输出过没有
    shelf: Arc<Shelf>,
    /// 这几块里有没有两步验证的二维码，还没看完是空的。一进排版就在后台看（`look`），
    /// 等用户排好多半已经知道了；点「完成」时才看的话，5K 的图要多转大半秒的圈
    secret: Arc<OnceLock<bool>>,
}

impl CollageSource {
    fn new(app: Option<String>, annotated: bool) -> Self {
        Self {
            app,
            annotated,
            shelf: Arc::default(),
            secret: Arc::default(),
        }
    }

    /// 在后台看这几块里有没有两步验证的二维码（已经知道有就不用看）
    fn look(&self, parts: Collage) {
        if self.secret.get().is_some() {
            return;
        }
        let secret = self.secret.clone();
        std::thread::spawn(move || {
            // 照刚打开时的位置拼起来看：一个码正好被两块切开时，单看哪一块都认不出来
            let found = parts
                .render(&parts.original())
                .map_or(true, |image| has_secret(&image));
            let _ = secret.set(found);
        });
    }

    /// 要输出的这张图里有没有。原来没有的，挪一挪、画几笔也不会多出来，不用再看；原来就有的可能已经打码盖住了，
    /// 后台还没看完的也说不准，都以要输出的这张为准。带着密钥的图复制出去要加上「别记」的标记，漏了补不回来
    fn has_secret(&self, image: &RgbaImage) -> bool {
        self.secret.get() != Some(&false) && has_secret(image)
    }
}

// ───────────────────────── 问页面要标注 ─────────────────────────

/// 拼图合并以后画的标注只在页面里，替用户存的时候要问页面要：PNG 和它左上角在图上的位置，一笔没画是 None
type Layer = Option<(Vec<u8>, (i32, i32))>;

/// 最多等页面这么久。比退出时等截图库的时间（lib.rs 的 `LIBRARY_BEFORE_QUIT`）短，留出存图的工夫
const ASK_PAGE: Duration = Duration::from_secs(6);

/// 页面交不出来是马上就说的（几毫秒）。这么久还没说就是在导出，或者卡住了
const REFUSES_WITHIN: Duration = Duration::from_millis(150);

/// 问了还没答的：第几次问、答案交给谁
static ASKED: Mutex<Vec<(u64, Sender<AppResult<Layer>>)>> = Mutex::new(Vec::new());

/// 问过页面一次，等它答
struct Asked {
    ask: u64,
    answer: Receiver<AppResult<Layer>>,
    /// 页面以前说过画了东西
    drawn: bool,
}

impl Asked {
    fn new(drawn: bool) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let ask = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        let (to, answer) = channel();
        ASKED.lock().push((ask, to));
        Self { ask, answer, drawn }
    }

    /// 要不到就报错，不能当成没画：那样会把没打码的底图当成他画好的那张存下来。
    /// `going`：只要页面没有马上说交不出来就调一下，关窗时好先把窗口藏了
    fn wait(self, at_most: Duration, going: impl FnOnce()) -> AppResult<Layer> {
        let first = self.answer.recv_timeout(REFUSES_WITHIN).ok().map(|layer| self.trust(layer));
        if !matches!(first, Some(Err(_))) {
            going();
        }
        let layer = first.unwrap_or_else(|| match self.answer.recv_timeout(at_most) {
            Ok(layer) => self.trust(layer),
            Err(_) => Err(AppError::msg("没拿到画的标注")),
        });
        ASKED.lock().retain(|(ask, _)| *ask != self.ask);
        layer
    }

    /// 以前说画过、现在说没画：页面重新加载过，画的（可能就是打码）丢了
    fn trust(&self, layer: AppResult<Layer>) -> AppResult<Layer> {
        match layer {
            Ok(None) if self.drawn => Err(AppError::msg("界面重新加载过，画的标注没了")),
            layer => layer,
        }
    }
}

/// 页面答的（`handOver.ts`）
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handed {
    pub ask: u64,
    /// 标注层 PNG 左上角（图片像素坐标），没画是 null
    pub annotation_at: Option<(i32, i32)>,
    /// 交不出来
    pub failed: Option<Refusal>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// 正在自动打码，码还没盖上
    Redacting,
    /// 导出失败
    Broken,
}

pub fn handed_over(meta: Handed, png: Vec<u8>) {
    let layer = match meta.failed {
        None => Ok(meta.annotation_at.map(|at| (png, at))),
        Some(Refusal::Redacting) => Err(AppError::msg("正在自动打码，打完才能存")),
        Some(Refusal::Broken) => Err(AppError::msg("没拿到画的标注")),
    };
    answer(meta.ask, layer);
}

fn answer(ask: u64, layer: AppResult<Layer>) {
    let mut asked = ASKED.lock();
    if let Some(i) = asked.iter().position(|(n, _)| *n == ask) {
        let _ = asked.swap_remove(i).1.send(layer);
    }
}

/// 要这份图上画的。在换图、藏窗口之前就问：页面那时会把画的清掉
fn ask(app: &AppHandle, doc: &EditorDoc) -> Asked {
    let asked = Asked::new(doc.drawn);
    if doc.collage.is_some() || !lifecycle::is_ready(WINDOW) {
        // 还没合并的没处画；网页进程没了、正在重新加载的，画的也跟着没了。都不用等
        answer(asked.ask, Ok(None));
        return asked;
    }
    let what = serde_json::json!({ "ask": asked.ask, "docId": doc.id });
    if let Err(err) = app.emit_to(WINDOW, events::EDITOR_HAND_OVER, what) {
        tracing::warn!("没法问页面要标注：{err}");
    }
    asked
}

// ───────────────────────── 没存成先不走 ─────────────────────────

/// 要离开这张图
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    Close,
    Quit,
}

/// 提醒过没有
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    No,
    /// 刚提醒，还没来得及看：连按两下的第二下，不算
    JustNow,
    /// 看过了还要走，就是不要这张了
    Again,
}

/// 提醒以后，这么久之内的不算「再来一次」
const READ_FIRST: Duration = Duration::from_secs(1);
/// 提醒过去这么久，用户早忘了，下次重新提醒
const FORGOTTEN_AFTER: Duration = Duration::from_secs(60);

impl EditorDoc {
    fn told(&self, leaving: Leaving, now: Instant) -> Told {
        match self.told {
            Some((how, from)) if how == leaving => match now.checked_duration_since(from) {
                None => Told::JustNow,
                Some(since) if since < FORGOTTEN_AFTER => Told::Again,
                Some(_) => Told::No,
            },
            _ => Told::No,
        }
    }
}

/// 没存成：图留着，窗口叫回来，告诉用户为什么、怎样才走得掉
fn stay(app: &AppHandle, doc_id: &str, leaving: Leaving, why: &str) {
    {
        let mut current = CURRENT.lock();
        let Some(doc) = current.as_mut().filter(|d| d.id == doc_id) else { return };
        let now = Instant::now();
        if doc.told(leaving, now) == Told::JustNow {
            return;
        }
        doc.told = Some((leaving, now + READ_FIRST));
    }
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = ui.get_webview_window(WINDOW) {
            let _ = window.unminimize();
            let _ = window.show();
            // 关窗的可能是藏了几秒才叫回来的，用户也许已经在别的程序里打字，不抢焦点
            if leaving == Leaving::Quit {
                let _ = window.set_focus();
            }
        }
    });
    let message = match leaving {
        Leaving::Close => format!("拼图还没存好，先没有关：{why}。再关一次就不要它了"),
        Leaving::Quit => format!("拼图还没存好，先不退出：{why}。再点一次退出就不要它了"),
    };
    wm::toast(app, "error", message);
}

// ───────────────────────── 现在开着的 ─────────────────────────

static CURRENT: Mutex<Option<EditorDoc>> = Mutex::new(None);

pub fn current() -> Option<EditorDoc> {
    CURRENT.lock().clone()
}

/// 一份文档，和它的底图：图只放在图片仓库里，换掉、关掉时马上要从那里放掉，先一起拿着
type Taken = (EditorDoc, Option<Arc<RgbaImage>>);

/// 换上新的一份（`None` = 关掉），旧的拿出来
fn swap(app: &AppHandle, current: &mut Option<EditorDoc>, next: Option<Taken>) -> Option<Taken> {
    let st = state(app);
    let old = current.take().map(|doc| {
        let image = st.images.get(&doc.image_id);
        (doc, image)
    });
    st.images.remove_prefix("editor-");
    if let Some((doc, image)) = next {
        if let Some(image) = image {
            st.images.put(doc.image_id.clone(), image);
        }
        if let Some(collage) = &doc.collage {
            for piece in &collage.pieces {
                st.images.put(piece.image_id.clone(), piece.image.clone());
            }
        }
        *current = Some(doc);
    }
    old
}

/// 排好的拼图一次都没输出，要关窗、退出、被下一张顶掉：按「截图存进截图库」的设置，该不该替用户存一份。
/// 以前多选后按回车当场就复制、入库了，现在多了排版这一步，手滑关掉就彻底没了
fn unsaved(app: &AppHandle, doc: &EditorDoc) -> bool {
    let to_library = state(app).settings.read().capture.save_to_library;
    doc.capture.as_ref().is_some_and(|source| source.shelf.wanted(to_library))
}

/// 替用户存一份。`going`：页面没说交不出来，开始存了；`then`：存完了（见 `keep_now`）或者没存成。
/// 渲染、编码、这两下都在后台做，退出时会等它（见 lib.rs 的 `quit`）
fn keep(
    app: &AppHandle,
    (doc, image): Taken,
    going: impl FnOnce(&AppHandle) + Send + 'static,
    then: impl FnOnce(&AppHandle, AppResult<bool>) + Send + 'static,
) {
    let asked = ask(app, &doc);
    let app = app.clone();
    library::later(move || {
        let layer = asked.wait(ASK_PAGE, || going(&app));
        let kept = layer.and_then(|layer| keep_now(&app, &doc, image, layer));
        if let Err(err) = &kept {
            tracing::error!("没输出的拼图存不进截图库：{err}");
        }
        then(&app, kept);
    });
}

/// 返回存进去了没有：有两步验证的二维码就不存，已经告诉过用户
fn keep_now(
    app: &AppHandle,
    doc: &EditorDoc,
    image: Option<Arc<RgbaImage>>,
    layer: Layer,
) -> AppResult<bool> {
    let Some(source) = &doc.capture else { return Ok(false) };
    let annotated = source.annotated || layer.is_some();
    let image = as_seen(doc, image, layer)?;
    if has_secret(&image) {
        tell_kept_out(app);
        return Ok(false);
    }
    let id = source.shelf.put(app, &image, source.app.clone(), annotated, doc.density)?;
    tracing::info!(id, "拼图没输出过，存进了截图库");
    Ok(true)
}

/// 替用户存的那张，和他眼前看到的一样。`image`：合并好的底图；`layer`：合并以后画的
fn as_seen(doc: &EditorDoc, image: Option<Arc<RgbaImage>>, layer: Layer) -> AppResult<Arc<RgbaImage>> {
    if let Some(parts) = &doc.collage {
        // 摆法是页面报上来的：万一拼不出来（拖得太开、图太大），退回截图时的样子
        let arranged = doc.layout.as_deref().and_then(|order| parts.render(order).ok());
        return arranged.map_or_else(|| parts.render(&parts.original()), Ok).map(Arc::new);
    }
    let mut image = image.ok_or_else(|| AppError::msg("图片已释放"))?;
    if let Some((png, (x, y))) = layer {
        imaging::composite_png(Arc::make_mut(&mut image), &png, i64::from(x), i64::from(y))?;
    }
    Ok(image)
}

/// 退出之前：开着的拼图还没输出过就存一份。只起后台线程，等不等由 `quit` 定。
/// 图还开着，之后接着改了可以再调：没改的不会多存。没存成的记在 `unkept` 上，走之前问 `hold_quit`
pub fn keep_before_quit(app: &AppHandle) {
    let doc = {
        let mut current = CURRENT.lock();
        let Some(doc) = current.as_mut() else { return };
        doc.unkept = None;
        doc.clone()
    };
    if !unsaved(app, &doc) {
        return;
    }
    let image = state(app).images.get(&doc.image_id);
    let id = doc.id.clone();
    keep(app, (doc, image), |_| {}, move |_, kept| {
        let mut current = CURRENT.lock();
        if let (Err(err), Some(doc)) = (kept, current.as_mut().filter(|d| d.id == id)) {
            doc.unkept = Some(err.to_string());
        }
    });
}

/// 用户点退出之前，是不是已经提醒过他拼图没存成
pub fn told_before_quit() -> Told {
    current().map_or(Told::No, |doc| doc.told(Leaving::Quit, Instant::now()))
}

/// 要走了：开着的拼图没存成就先不走，提醒用户。返回 true = 先别退
pub fn hold_quit(app: &AppHandle) -> bool {
    // 存的时候没存成，之后他可能自己输出了
    let Some(doc) = current().filter(|doc| unsaved(app, doc)) else { return false };
    let Some(why) = &doc.unkept else { return false };
    stay(app, &doc.id, Leaving::Quit, why);
    true
}

/// 开着的这份，或者选图拼接时留着等退回去的那份：进排版之前发出的消息可能进了排版才到
fn find<'a>(current: &'a mut Option<EditorDoc>, doc_id: &str) -> Option<&'a mut EditorDoc> {
    let doc = current.as_mut()?;
    if doc.id == doc_id {
        return Some(doc);
    }
    doc.origin.as_deref_mut().filter(|d| d.id == doc_id)
}

/// 页面上画了第一笔，或者撤销、删到一笔不剩（`handOver.ts` 的 `reportDrawn`）
pub fn drawn(doc_id: &str, drawn: bool) {
    if let Some(doc) = find(&mut CURRENT.lock(), doc_id) {
        doc.drawn = drawn;
    }
}

/// 页面上换了摆法
pub fn arranged(doc_id: &str, placements: Vec<Placement>) {
    if let Some(doc) = CURRENT.lock().as_mut().filter(|d| d.id == doc_id) {
        doc.layout = Some(placements);
    }
}

/// 网页的浏览器进程崩了、要自动重启（见 `webview_env`）：编辑窗口里的标注只在页面里，已经没了；
/// 底图要是还没入库（贴图、拖进来的图打开编辑），按"截图存进截图库"的设置先存一份，重启后还找得到。
/// `page_alive`：是用户点的「仍然重启」，页面还好好的
pub fn rescue(app: &AppHandle, page_alive: bool) {
    let Some(doc) = current() else { return };
    let st = state(app);
    let to_library = st.settings.read().capture.save_to_library;
    let image = st.images.get(&doc.image_id);
    if let Some(source) = &doc.capture {
        if page_alive {
            // 退出时连画的标注一起存（`keep_before_quit`），不在这里先存一张没标注的。那时新版本已经换上了，
            // 不能再停下来问；他刚点头丢掉没保存的，存不成就照走
            if let Some(doc) = CURRENT.lock().as_mut().filter(|d| d.id == doc.id) {
                doc.told = Some((Leaving::Quit, Instant::now()));
            }
            return;
        }
        // 带标注的那张已经在截图库里了，不能拿底图去换掉它
        let merged = doc.collage.is_none();
        if !source.shelf.wanted(to_library) || (merged && source.shelf.stored()) {
            return;
        }
        // 画过的也不能存：画的可能就是打码，没盖着的底图不该留在截图库里
        if doc.drawn {
            tracing::warn!("界面要重启：拼图上画的标注已经没了，不拿底图冒充，没有存");
            // 现在提示不出来，重启以后再说
            if let Err(err) = st.db.kv_set(KV_LOST, "1") {
                tracing::warn!("记不下拼图没留下来：{err}");
            }
            return;
        }
        if let Err(err) = keep_now(app, &doc, image, None) {
            tracing::error!("界面要重启：没输出的拼图存不进截图库：{err}");
        }
        return;
    }
    let Some(image) = image.filter(|_| to_library && doc.screenshot_id.is_none()) else {
        return;
    };
    match library::add(app, &image, "normal", None, false, doc.density) {
        Ok(id) => {
            attach_screenshot(&doc.id, id);
            tracing::info!(id, "界面要重启：编辑中的底图先存进了截图库");
        }
        Err(err) => tracing::warn!("界面要重启：编辑中的底图存不进截图库：{err}"),
    }
}

/// 上次界面坏了、自动重启之前，开着的拼图没留下来（见 `rescue`）
const KV_LOST: &str = "editor_lost";

/// 启动时：上次有拼图没留下来就说一声，不然用户去截图库里找，找不到也不知道为什么
pub fn report_lost(app: &AppHandle) {
    let db = &state(app).db;
    if db.kv_get(KV_LOST).ok().flatten().is_some_and(|v| !v.is_empty()) {
        let _ = db.kv_set(KV_LOST, "");
        wm::toast(app, "error", "刚才界面出问题时，正在标注的拼图没能留下来");
    }
}

/// 图片入库晚于打开窗口时（长截图：先让用户看到图，再慢慢编码入库），补上库记录 id。
pub fn attach_screenshot(doc_id: &str, screenshot_id: i64) {
    if let Some(doc) = find(&mut CURRENT.lock(), doc_id) {
        doc.screenshot_id = Some(screenshot_id);
    }
}

/// 打开编辑窗口，返回文档 id。
pub fn open(app: &AppHandle, image: RgbaImage, source: Source) -> AppResult<String> {
    open_shared(app, Arc::new(image), source)
}

/// 同 `open`，图已经是共享的（长截图的长图还要入库、贴图的图还在贴着）：不用再整张复制一份
pub fn open_shared(
    app: &AppHandle,
    image: Arc<RgbaImage>,
    source: Source,
) -> AppResult<String> {
    let doc = document(image.dimensions(), source);
    show(app, doc, Some(image), None)
}

pub fn open_collage(
    app: &AppHandle,
    collage: Collage,
    monitor: MonitorInfo,
    captured: Captured,
) -> AppResult<()> {
    let mut doc = document(
        collage.size()?,
        Source {
            focus_back: captured.focus_back,
            ..Source::shot(None, monitor.scale_factor)
        },
    );
    let source = CollageSource::new(captured.app, captured.annotated);
    if captured.secret {
        let _ = source.secret.set(true);
    }
    doc.collage = Some(collage.clone());
    doc.capture = Some(source.clone());
    show(app, doc, None, Some(monitor))?;
    source.look(collage);
    Ok(())
}

fn document((width, height): (u32, u32), source: Source) -> EditorDoc {
    let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let image_id = format!("editor-{id}");
    EditorDoc {
        id,
        image_id,
        width,
        height,
        screenshot_id: source.screenshot_id,
        own_scale: source.own_scale,
        density: source.density,
        focus_back: source.focus_back,
        collage: None,
        origin: None,
        revision: 0,
        capture: None,
        layout: None,
        drawn: false,
        told: None,
        unkept: None,
    }
}

/// 窗口比图多出来的高度（逻辑像素），屏幕够高时一打开整张图都看得见，按原大小显示。
/// - 图片：标题栏 44 + 图上边的留白 24 + 图下边让给工具条和二级菜单的 118（EditorView.tsx 的 bottomRoom）
/// - 拼图：标题栏 44 + 提示、缩略图、按钮三行 COLLAGE_ROWS + 图上下各 32（collageLayout.ts 的 fitLayout）
fn extra_height(collage: bool) -> f64 {
    if collage {
        44.0 + COLLAGE_ROWS + 64.0
    } else {
        186.0
    }
}

/// 拼图窗口底下三行一共多高（collage.css 的提示行、缩略图条、按钮条连同外边距）
const COLLAGE_ROWS: f64 = 134.0;

fn show(
    app: &AppHandle,
    doc: EditorDoc,
    image: Option<Arc<RgbaImage>>,
    captured_on: Option<MonitorInfo>,
) -> AppResult<String> {
    let old = swap(app, &mut CURRENT.lock(), Some((doc.clone(), image)));
    if let Some(old) = old.filter(|(doc, _)| unsaved(app, doc)) {
        // 眼前已经是新的一张了，说清楚是哪张。没存成也放不回去了
        keep(app, old, |_| {}, |app, kept| match kept {
            Ok(true) => wm::toast(app, "info", "上一张拼图已存进截图库"),
            Ok(false) => {}
            Err(err) => wm::toast(app, "error", format!("上一张拼图没有存下来：{err}")),
        });
    }
    let (w, h) = (doc.width, doc.height);
    let doc_id = doc.id.clone();

    let ui_app = app.clone();
    app.run_on_main_thread(move || {
        if CURRENT.lock().as_ref().is_none_or(|d| d.id != doc.id) {
            return;
        }
        let window = match ui_app.get_webview_window(WINDOW) {
            Some(w) => w,
            None => match crate::webview_env::check(
                wm::framed_builder(&ui_app, WINDOW)
                    .title(crate::i18n::localize("编辑图片 - DATO OCR"))
                    .resizable(true)
                    .transparent(true)
                    .shadow(true)
                    .min_inner_size(640.0, 420.0)
                    .inner_size(960.0, 720.0)
                    .build(),
            ) {
                Ok(w) => {
                    wm::apply_window_effects(&ui_app, &w);
                    w
                }
                Err(err) => {
                    tracing::error!("创建编辑窗口失败：{err}");
                    return;
                }
            },
        };
        // 拼图优先用刚才框选时那块屏，避免按 Enter 后鼠标已经挪到别处。
        if let Some(monitor) = captured_on.or_else(wm::monitor_under_cursor) {
            let s = monitor.scale_factor.max(0.5);
            let max_w = f64::from(monitor.work_area.width) / s * 0.8;
            let max_h = f64::from(monitor.work_area.height) / s * 0.88;
            let ww = (f64::from(w) / s + 64.0).clamp(640.0, max_w.max(640.0));
            let wh = (f64::from(h) / s + extra_height(doc.collage.is_some())).clamp(420.0, max_h.max(420.0));
            let _ = wm::place_on_monitor(&window, &monitor, ww, wh, wm::Anchor::Center);
        }
        let _ = ui_app.emit_to(WINDOW, events::EDITOR_OPEN, &doc);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    })?;
    Ok(doc_id)
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EditorAction {
    Copy,
    Save,
    Pin,
    Ocr,
    Translate,
    Ai,
    /// 当前图片与所选图库原图一起进入排版。取消则回到尚未合并的标注文档。
    Collage,
    CancelCollage,
    /// 在同一个编辑窗口里把拼图作为标注的底图。
    Annotate,
    /// 传到图床，链接写进剪贴板
    Upload,
}

impl EditorAction {
    /// 拼图输出时，等于截图界面里的哪个动作（选图、返回、合并后接着标注都不算输出）
    fn captured(self) -> Option<capture::FinishAction> {
        use capture::FinishAction;
        Some(match self {
            Self::Copy => FinishAction::Copy,
            Self::Save => FinishAction::Save,
            Self::Pin => FinishAction::Pin,
            Self::Ocr => FinishAction::Ocr,
            Self::Translate => FinishAction::Translate,
            Self::Ai => FinishAction::Ai,
            Self::Upload => FinishAction::Upload,
            Self::Collage | Self::CancelCollage | Self::Annotate => return None,
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorFinish {
    pub doc_id: String,
    pub action: EditorAction,
    /// 标注层 PNG 左上角（图片像素坐标）
    pub annotation_at: Option<(i32, i32)>,
    #[serde(default)]
    pub placements: Option<Vec<Placement>>,
    #[serde(default)]
    pub shot_ids: Vec<i64>,
}

enum Transition {
    /// 进入排版。`own_scale`：几张图都是按这个倍率截的，不一样、说不清是 None
    Arrange {
        parts: Collage,
        source: CollageSource,
        own_scale: Option<f64>,
    },
    /// 排好的合成一张，接着标注
    Merge(RgbaImage),
    /// 回到进排版之前的那份
    Cancel,
}

impl EditorDoc {
    /// 同一个窗口里接着换上的一份：写进图里的缩放、截图前的窗口照旧
    fn followed_by(&self, size: (u32, u32), own_scale: Option<f64>) -> Self {
        document(
            size,
            Source {
                screenshot_id: None,
                density: self.density,
                own_scale,
                focus_back: self.focus_back,
            },
        )
    }
}

/// 解码、合成全部在锁外完成。最后一步才检查文档、登记新图并通知原窗口。
/// 通知失败只撤回本次新图，旧文档及其标注底图始终可用。
fn transition(
    current: &mut Option<EditorDoc>,
    images: &ImageStore,
    source: &EditorDoc,
    ids: &[i64],
    change: Transition,
    publish: impl FnOnce(&EditorDoc) -> AppResult<()>,
) -> AppResult<()> {
    let closed = || AppError::msg("图片已关闭");
    let doc = current.as_ref()
        .filter(|d| d.id == source.id && d.revision == source.revision)
        .ok_or_else(closed)?;
    let next = match change {
        Transition::Arrange { parts, source, own_scale } => {
            if doc.collage.is_some() || doc.origin.is_some() {
                return Err(closed());
            }
            // 长截图可能刚完成入库，拿锁后再排除一次当前图。
            collage::check_ids(ids, doc.screenshot_id)?;
            let mut next = doc.followed_by(parts.size()?, own_scale);
            for piece in &parts.pieces {
                images.put(piece.image_id.clone(), piece.image.clone());
            }
            next.collage = Some(parts);
            // 和原来那份各算各的：这张输出了、存过了，退回去的那张还是没输出过
            next.capture = Some(source);
            next.origin = Some(Box::new(doc.clone()));
            next
        }
        Transition::Merge(image) => {
            if doc.collage.is_none() {
                return Err(closed());
            }
            let mut next = doc.followed_by(image.dimensions(), doc.own_scale);
            next.capture = doc.capture.clone();
            images.put(next.image_id.clone(), Arc::new(image));
            next
        }
        Transition::Cancel => {
            let mut next = doc.origin.as_deref().cloned().ok_or_else(closed)?;
            if images.get(&next.image_id).is_none() {
                return Err(AppError::msg("图片已释放"));
            }
            next.revision += 1;
            // 进排版之前提醒过的不算数了，再要走就重新提醒
            next.told = None;
            next
        }
    };
    let returning = doc.origin.as_ref().is_some_and(|origin| origin.id == next.id);
    if let Err(err) = publish(&next) {
        if !returning {
            remove_images(images, &next);
        }
        return Err(err);
    }
    if next.origin.is_none() {
        remove_images(images, doc);
        if let Some(origin) = doc.origin.as_ref().filter(|_| !returning) {
            remove_images(images, origin);
        }
    }
    *current = Some(next);
    Ok(())
}

fn remove_images(images: &ImageStore, doc: &EditorDoc) {
    if let Some(parts) = &doc.collage {
        for p in &parts.pieces {
            images.remove(&p.image_id);
        }
    } else {
        images.remove(&doc.image_id);
    }
}

pub fn finish(app: &AppHandle, meta: EditorFinish, annotation_png: Vec<u8>) -> AppResult<()> {
    let doc = current()
        .filter(|d| d.id == meta.doc_id)
        .ok_or_else(|| AppError::msg("图片已关闭"))?;
    let st = state(app);
    let switch = |change| {
        transition(&mut CURRENT.lock(), &st.images, &doc, &meta.shot_ids, change, |next| {
            app.emit_to(WINDOW, events::EDITOR_OPEN, next)?;
            Ok(())
        })
    };
    if meta.action == EditorAction::CancelCollage {
        return switch(Transition::Cancel);
    }
    let mut image = if let Some(parts) = &doc.collage {
        if meta.action == EditorAction::Collage {
            return Err(AppError::msg("图片已关闭"));
        }
        let order = meta
            .placements
            .as_deref()
            .ok_or_else(|| AppError::msg("选区为空"))?;
        parts.render(order)?
    } else {
        let base = st
            .images
            .get(&doc.image_id)
            .ok_or_else(|| AppError::msg("图片已释放"))?;
        if meta.action == EditorAction::Collage {
            let look = st.settings.read().capture.collage.clone();
            let (parts, own_scale) = Collage::from_editor(
                &st.db, st.paths.root(), &doc, base, &meta, &annotation_png, look,
            )?;
            // 画好的标注已经落在第一块上了。新拼出来的这张哪儿都没有，和截图多选的一样看待：没输出就关窗、退出时替用户存一份
            let before = doc.capture.as_ref();
            let source = CollageSource::new(
                before.and_then(|c| c.app.clone()),
                before.is_some_and(|c| c.annotated) || meta.annotation_at.is_some(),
            );
            switch(Transition::Arrange { parts: parts.clone(), source: source.clone(), own_scale })?;
            source.look(parts);
            return Ok(());
        }
        (*base).clone()
    };
    if let Some((x, y)) = meta.annotation_at.filter(|_| !annotation_png.is_empty()) {
        imaging::composite_png(&mut image, &annotation_png, i64::from(x), i64::from(y))?;
    }
    if meta.action == EditorAction::Copy && image.height() > 8000 {
        // 超大图很多程序粘贴不了，提示一下但照样复制
        wm::toast(app, "info", "图片很长，部分程序可能无法粘贴，建议保存");
    }
    // 拼图（合并后又标注过的也算）：每个按钮都和截图界面里直接点它一样，「复制并保存」、
    // 二维码保护、截图库开关都照旧。真的输出了才进截图库，带空隙的初稿不进
    if let (Some(source), Some(action)) = (doc.capture.clone(), meta.action.captured()) {
        let annotated = source.annotated || meta.annotation_at.is_some();
        let ui = app.clone();
        let output = move || -> AppResult<()> {
            let secret = source.has_secret(&image);
            let given = capture::perform(
                &ui,
                action,
                Arc::new(image),
                doc.density,
                doc.own_scale,
                source.app.clone(),
                annotated,
                Some(secret),
                Some(source.shelf.clone()),
            )?;
            if given {
                source.shelf.give();
            }
            Ok(())
        };
        if meta.action != EditorAction::Upload {
            return output();
        }
        spawn_upload(app, output);
        return Ok(());
    }
    let settings = capture::settings_for(&st.settings.read().capture, &image);
    match meta.action {
        EditorAction::Collage | EditorAction::CancelCollage => return Err(AppError::msg("图片已关闭")),
        EditorAction::Annotate => return switch(Transition::Merge(image)),
        EditorAction::Copy => {
            let png = imaging::clipboard_png(&image, doc.density)?;
            platform::clipboard_write(&ClipboardPayload::Image {
                image,
                png,
                scale: doc.density,
            })?;
            wm::toast(app, "success", "已复制到剪贴板");
        }
        EditorAction::Save => {
            if let Some(path) = capture::ask_save_path(app, &settings)? {
                capture::write_image_file(&image, &path, &settings, doc.density)?;
                wm::toast(app, "success", "已保存");
            }
        }
        EditorAction::Pin => {
            pin::create_centered(app, Arc::new(image), doc.own_scale)?;
        }
        // 图里有两步验证的二维码，问过用户、不发了
        EditorAction::Ai | EditorAction::Upload if has_secret(&image) && !confirm_send(app) => {}
        EditorAction::Ai => {
            let attached = crate::ai::store_image(app, Arc::new(image));
            crate::ai::open_window(
                app,
                crate::ai::AiContext {
                    images: vec![attached],
                    source: "capture".into(),
                    ..Default::default()
                },
            );
        }
        EditorAction::Upload => {
            let ui = app.clone();
            spawn_upload(app, move || crate::upload::upload_image_blocking(&ui, &image).map(drop));
        }
        EditorAction::Ocr | EditorAction::Translate => {
            ocr::open_job(
                app,
                image,
                doc.screenshot_id,
                meta.action == EditorAction::Translate,
            )?;
        }
    }
    Ok(())
}

/// 上传要等网络：放到自己的线程里等（`finish` 在 spawn_blocking 的线程上，别在那儿 block_on），
/// 窗口不用干等着；成功、失败都由提示条告诉用户
fn spawn_upload(app: &AppHandle, upload: impl FnOnce() -> AppResult<()> + Send + 'static) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(err) = upload() {
            tracing::warn!("上传失败：{err}");
            wm::toast(&app, "error", err.to_string());
        }
    });
}

/// 关窗（红灯、⌘W）。只能在主线程上调。
///
/// 替用户存的，存好了才清掉文档：页面交不出画的标注就先不关，不然这张拼图哪儿都没有了。
/// 窗口不等它存完，页面开始交就藏
pub fn close(app: &AppHandle) {
    let Some(doc) = current() else { return hide(app) };
    if !unsaved(app, &doc) {
        shut(app, &doc.id);
        return;
    }
    let told = doc.told(Leaving::Close, Instant::now());
    if told == Told::JustNow {
        return;
    }
    refuse_late_work(&mut CURRENT.lock(), &doc.id);
    let image = state(app).images.get(&doc.image_id);
    let (id, going) = (doc.id.clone(), doc.id.clone());
    keep(
        app,
        (doc, image),
        move |app| {
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || {
                if current().is_some_and(|d| d.id == going) {
                    hide(&ui);
                }
            });
        },
        move |app, kept| {
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || closed(&ui, &id, kept, told == Told::Again));
        },
    );
}

/// 要关窗了：还在后台拼的、合并的，做完也别再换上来。窗口已经藏了，换上来的那份谁也看不见，还占着内存
fn refuse_late_work(current: &mut Option<EditorDoc>, doc_id: &str) {
    if let Some(doc) = current.as_mut().filter(|d| d.id == doc_id) {
        doc.revision += 1;
    }
}

/// 关窗时替用户存完了。`again`：上次没存成、提醒过，这次还不成就真的不要了
fn closed(app: &AppHandle, doc_id: &str, kept: AppResult<bool>, again: bool) {
    let stored = match kept {
        Ok(stored) => stored,
        Err(_) if again => false,
        Err(err) => return stay(app, doc_id, Leaving::Close, &err.to_string()),
    };
    // 存的这会儿又打开了一张：原来那张归 `show` 那边
    if !shut(app, doc_id) {
        return;
    }
    // 窗口刚才就藏了，页面那时来问还有文档，没有放掉
    let _ = app.emit_to(WINDOW, events::EDITOR_OPEN, None::<EditorDoc>);
    if stored {
        wm::toast(app, "info", "拼图已存进截图库");
    }
}

/// 关掉这一份。先清掉文档再藏窗口：页面发现自己不可见时来问还有没有文档，
/// 问到没有才放掉内容（`release.ts`）。窗口里已经是别的了就不动，返回 false
fn shut(app: &AppHandle, doc_id: &str) -> bool {
    {
        let mut current = CURRENT.lock();
        if current.as_ref().is_none_or(|d| d.id != doc_id) {
            return false;
        }
        swap(app, &mut current, None);
    }
    hide(app);
    true
}

fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(WINDOW) {
        let _ = w.hide();
    }
}

/// 点「完成」：图已经复制好了，关窗，再把焦点还给截图前的程序，好直接粘贴。只能在主线程上调。
///
/// 只有 macOS 要还：Windows 藏掉前台窗口，系统自己会激活下一个；macOS 上前台还是我们，⌘V 就发给了自己。
/// 复制要一会儿，用户可能已经切到别的程序了，那就不动
pub fn done(app: &AppHandle, doc_id: &str) {
    // 复制的这会儿又截了一张，窗口里已经是下一份了
    let Some(doc) = current().filter(|d| d.id == doc_id) else {
        return;
    };
    // 藏起来之前看：藏了之后前台是谁就说不准了
    let in_use = cfg!(target_os = "macos")
        && platform::own_app_active()
        && app
            .get_webview_window(WINDOW)
            .is_some_and(|w| platform::window_is_foreground(&w));
    close(app);
    if let Some(window) = doc.focus_back.filter(|_| in_use) {
        if let Err(err) = platform::focus_window(window) {
            tracing::debug!("焦点没还给截图前的程序：{err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PhysicalRect;
    use crate::settings::CollageSettings;

    fn source() -> CollageSource {
        CollageSource::new(None, false)
    }

    /// 两块一个像素的拼图
    fn parts() -> Collage {
        let rects = [(PhysicalRect::new(0, 0, 1, 1), None), (PhysicalRect::new(1, 0, 1, 1), None)];
        Collage::prepare(&RgbaImage::new(2, 1), &rects, None, [0; 4], 0).unwrap()
    }

    fn arrange() -> Transition {
        Transition::Arrange { parts: parts(), source: source(), own_scale: Some(2.0) }
    }

    /// 返回以后还是原来那份；合并出来的接着用原来的倍率、排版时的那条截图库记录
    #[test]
    fn cancel_preserves_editor_and_late_work_cannot_replace_it() -> AppResult<()> {
        let window = WindowHandle(9);
        let source = document((1, 1), Source { focus_back: Some(window), ..Source::shot(Some(55), 2.0) });
        let mut current = Some(source.clone());
        let images = ImageStore::default();
        let original = Arc::new(RgbaImage::new(1, 1));
        images.put(&source.image_id, original.clone());
        transition(&mut current, &images, &source, &[7], arrange(), |next| {
            let event = serde_json::to_value(next)?;
            assert_ne!(next.id, source.id);
            assert_eq!(event["previousId"], source.id);
            assert_eq!(event["scale"], 2.0);
            assert!(!event.to_string().contains(&source.image_id));
            assert!(next.screenshot_id.is_none());
            Ok(())
        })?;
        let layout = current.clone().unwrap();
        let cancel: EditorFinish = serde_json::from_value(serde_json::json!({
            "docId": layout.id, "action": "cancelCollage", "annotationAt": null
        }))?;
        assert_eq!(cancel.action, EditorAction::CancelCollage);
        transition(&mut current, &images, &layout, &[], Transition::Cancel, |_| Ok(()))?;
        let restored = current.clone().unwrap();
        assert_eq!(restored.id, source.id);
        assert_eq!(restored.screenshot_id, source.screenshot_id);
        assert_eq!((restored.density, restored.own_scale), (2.0, Some(2.0)));
        assert!(Arc::ptr_eq(&images.get(&source.image_id).unwrap(), &original));
        for part in &layout.collage.as_ref().unwrap().pieces {
            assert!(images.get(&part.image_id).is_none());
        }
        for stale in [&source, &layout] {
            assert!(transition(&mut current, &images, stale, &[7], arrange(), |_| panic!()).is_err());
        }
        // 拼了倍率说不清的图：写进图里的照旧，页面拿到的是 null
        let mixed = Transition::Arrange { parts: parts(), source: self::source(), own_scale: None };
        transition(&mut current, &images, &restored, &[7], mixed, |_| Ok(()))?;
        let layout = current.clone().unwrap();
        let merge = Transition::Merge(RgbaImage::new(2, 1));
        transition(&mut current, &images, &layout, &[], merge, |_| Ok(()))?;
        let merged = current.unwrap();
        assert!(merged.origin.is_none() && merged.screenshot_id.is_none());
        assert_eq!((merged.density, merged.own_scale), (2.0, None));
        assert_eq!(merged.focus_back, Some(window));
        let shelves = [&layout, &merged].map(|d| d.capture.as_ref().unwrap().shelf.clone());
        assert!(Arc::ptr_eq(&shelves[0], &shelves[1]));
        assert!(images.get(&source.image_id).is_none());
        assert!(images.get(&merged.image_id).is_some());
        Ok(())
    }

    #[test]
    fn failed_publish_and_late_library_attachment_leave_the_original_intact() {
        let source = document((1, 1), Source::shot(None, 1.0));
        let mut current = Some(source.clone());
        let images = ImageStore::default();
        images.put(&source.image_id, Arc::new(RgbaImage::new(1, 1)));
        let mut staged = Vec::new();
        let result = transition(&mut current, &images, &source, &[7], arrange(), |next| {
            for piece in &next.collage.as_ref().unwrap().pieces {
                assert!(images.get(&piece.image_id).is_some());
                staged.push(piece.image_id.clone());
            }
            Err(AppError::msg("发送失败"))
        });
        assert!(result.is_err());
        assert!(staged.iter().all(|id| images.get(id).is_none()));
        current.as_mut().unwrap().screenshot_id = Some(7);
        assert!(transition(&mut current, &images, &source, &[7], arrange(), |_| panic!()).is_err());
        assert_eq!(current.unwrap().id, source.id);
        assert!(images.get(&source.image_id).is_some());
    }

    /// 图上打了码 → 选图拼接 → 没输出就关窗：存下来的那张盖着码。合并以后又画的也一起存
    #[test]
    fn a_redacted_picture_stays_redacted_through_picking() -> AppResult<()> {
        let lib = collage::fixture::Library::new()?;
        let shot = lib.add("a", 40, 1.0)?;
        let white = image::Rgba([255; 4]);
        let black = image::Rgba([0, 0, 0, 255]);
        let base = Arc::new(RgbaImage::from_pixel(4, 1, white));
        let source = document((4, 1), Source::shot(None, 1.0));
        let images = ImageStore::default();
        images.put(&source.image_id, base.clone());
        let mut current = Some(source.clone());

        let meta: EditorFinish = serde_json::from_value(serde_json::json!({
            "docId": source.id, "action": "collage", "shotIds": [shot], "annotationAt": [1, 0]
        }))?;
        let ink = imaging::encode_png(&RgbaImage::from_pixel(2, 1, black))?;
        let (parts, own_scale) =
            Collage::from_editor(&lib.db, &lib.root, &source, base.clone(), &meta, &ink, CollageSettings::default())?;
        let change = Transition::Arrange { parts, source: self::source(), own_scale };
        transition(&mut current, &images, &source, &meta.shot_ids, change, |_| Ok(()))?;
        let layout = current.clone().unwrap();
        // 没输出过，开着「截图存进截图库」就要替用户存；没画过东西，不用问页面
        assert!(layout.capture.as_ref().unwrap().shelf.wanted(true) && !layout.drawn);
        let kept = as_seen(&layout, None, None)?;
        let row: Vec<u8> = kept.pixels().map(|p| p[0]).collect();
        assert_eq!(row, [255, 0, 0, 255, 40, 40]);
        assert_eq!(base.get_pixel(1, 0), &white, "退回去还要用");

        // 换了摆法照新的存；报上来的拼不出来就退回刚打开时的样子，码都还盖着
        let mut moved = layout.clone();
        let order = serde_json::json!([{ "index": 1, "x": 0, "y": 0 }, { "index": 0, "x": 2, "y": 0 }]);
        moved.layout = serde_json::from_value(order)?;
        let row: Vec<u8> = as_seen(&moved, None, None)?.pixels().map(|p| p[0]).collect();
        assert_eq!(row, [40, 40, 255, 0, 0, 255]);
        moved.layout = Some(Vec::new());
        assert_eq!(as_seen(&moved, None, None)?, kept);

        let merge = Transition::Merge((*kept).clone());
        transition(&mut current, &images, &layout, &[], merge, |_| Ok(()))?;
        let merged = current.unwrap();
        assert!(merged.capture.as_ref().unwrap().shelf.wanted(true));
        let more = (imaging::encode_png(&RgbaImage::from_pixel(1, 1, black))?, (5, 0));
        let row: Vec<u8> =
            as_seen(&merged, images.get(&merged.image_id), Some(more))?.pixels().map(|p| p[0]).collect();
        assert_eq!(row, [255, 0, 0, 255, 40, 0]);
        Ok(())
    }

    /// 画了码的拼图又去选图拼接，按 Esc 退回来：画过什么、输出过没有都还记得，和新拼的那张各算各的
    #[test]
    fn going_back_remembers_what_was_drawn_and_what_was_given() {
        let mut first = document((8, 6), Source::shot(None, 1.0));
        first.capture = Some(source());
        first.told = Some((Leaving::Close, Instant::now()));
        let images = ImageStore::default();
        images.put(&first.image_id, Arc::new(RgbaImage::new(8, 6)));
        let mut current = Some(first.clone());
        transition(&mut current, &images, &first, &[7], arrange(), |_| Ok(())).unwrap();
        // 进排版之前画的，进了排版才报上来；长截图也可能这时才存好
        find(&mut current, &first.id).unwrap().drawn = true;
        find(&mut current, &first.id).unwrap().screenshot_id = Some(3);
        assert!(find(&mut current, "别的图").is_none());
        let layout = current.clone().unwrap();
        assert!(!layout.drawn && layout.screenshot_id.is_none());
        layout.capture.as_ref().unwrap().shelf.give();

        transition(&mut current, &images, &layout, &[], Transition::Cancel, |_| Ok(())).unwrap();
        let back = current.unwrap();
        assert!(back.drawn, "页面要是交不出画的，不能拿没打码的底图去存");
        assert_eq!(back.screenshot_id, Some(3));
        assert!(back.capture.as_ref().unwrap().shelf.wanted(true), "输出过的是新拼的那张");
        assert_eq!(back.told(Leaving::Close, Instant::now()), Told::No);
    }

    /// 选的图还在解码就关窗：拼好了也不换上来
    #[test]
    fn work_still_going_when_the_window_closes_is_dropped() {
        let mut doc = document((1, 1), Source::shot(None, 1.0));
        doc.capture = Some(source());
        let images = ImageStore::default();
        let mut current = Some(doc.clone());
        refuse_late_work(&mut current, "别的图");
        assert_eq!(current.as_ref().unwrap().revision, 0);
        refuse_late_work(&mut current, &doc.id);
        assert!(transition(&mut current, &images, &doc, &[7], arrange(), |_| panic!()).is_err());
        // 没关成：再点一次照常
        let doc = current.clone().unwrap();
        assert!(transition(&mut current, &images, &doc, &[7], arrange(), |_| Ok(())).is_ok());
    }

    /// 合并以后又打了码，没输出就关窗：存下来的是盖着码的那张，不是底图。页面交不出标注就不存
    #[test]
    fn a_merged_collage_is_kept_with_what_was_drawn_on_it() {
        let base = Arc::new(RgbaImage::from_pixel(8, 6, image::Rgba([255, 0, 0, 255])));
        let mut doc = document((8, 6), Source::shot(None, 1.0));
        doc.capture = Some(source());

        let black = RgbaImage::from_pixel(3, 2, image::Rgba([0, 0, 0, 255]));
        let layer = Some((imaging::encode_png(&black).unwrap(), (4, 1)));
        let kept = as_seen(&doc, Some(base.clone()), layer).unwrap();
        for (x, y, pixel) in kept.enumerate_pixels() {
            let covered = (4..7).contains(&x) && (1..3).contains(&y);
            assert_eq!(pixel.0, if covered { [0, 0, 0, 255] } else { [255, 0, 0, 255] }, "{x},{y}");
        }
        assert_eq!(base.get_pixel(4, 1).0, [255, 0, 0, 255], "底图别处还在用");

        assert!(Arc::ptr_eq(&as_seen(&doc, Some(base.clone()), None).unwrap(), &base));
        assert!(as_seen(&doc, Some(base), Some((b"broken".to_vec(), (0, 0)))).is_err());
        assert!(as_seen(&doc, None, None).is_err());
    }

    #[test]
    fn the_page_is_asked_for_the_drawings_and_silence_is_not_nothing() {
        let long = Duration::from_secs(5);
        let (first, second) = (Asked::new(false), Asked::new(false));
        // 答的先后和问的不一样也对得上
        handed_over(handed(second.ask, None, None), Vec::new());
        handed_over(handed(first.ask, Some((3, 4)), None), vec![1, 2]);
        assert_eq!(wait(first, long), (Ok(Some((vec![1, 2], (3, 4)))), true));
        assert_eq!(wait(second, long), (Ok(None), true));
        // 交不出来：马上知道，不用等到点，窗口也不先藏
        for (why, says) in [("redacting", "正在自动打码，打完才能存"), ("broken", "没拿到画的标注")] {
            let (asked, started) = (Asked::new(false), Instant::now());
            handed_over(handed(asked.ask, None, Some(why)), Vec::new());
            assert_eq!(wait(asked, long), (Err(says.to_string()), false));
            assert!(started.elapsed() < long);
        }
        // 一直没答：窗口先藏了。迟到的答案不要了
        let late = Asked::new(false);
        let ask = late.ask;
        assert_eq!(wait(late, Duration::from_millis(5)), (Err("没拿到画的标注".to_string()), true));
        handed_over(handed(ask, None, None), Vec::new());
        assert!(!ASKED.lock().iter().any(|(n, _)| *n == ask));
    }

    /// 页面发来的那几个字段
    fn handed(ask: u64, annotation_at: Option<(i32, i32)>, failed: Option<&str>) -> Handed {
        let sent = serde_json::json!({ "ask": ask, "annotationAt": annotation_at, "failed": failed });
        serde_json::from_value(sent).unwrap()
    }

    /// 等到了什么，和有没有先藏窗口
    fn wait(asked: Asked, at_most: Duration) -> (Result<Layer, String>, bool) {
        let mut hidden = false;
        let layer = asked.wait(at_most, || hidden = true).map_err(|err| err.to_string());
        (layer, hidden)
    }

    /// 画过打码，页面重新加载以后说没画：是丢了，不能拿没打码的底图去存。又画了的照新画的存，撤销光了的才是真没画
    #[test]
    fn a_reloaded_page_that_forgot_the_drawings_is_not_believed() {
        let long = Duration::from_secs(5);
        let lost = Asked::new(true);
        handed_over(handed(lost.ask, None, None), Vec::new());
        assert_eq!(wait(lost, long), (Err("界面重新加载过，画的标注没了".to_string()), false));
        let again = Asked::new(true);
        handed_over(handed(again.ask, Some((0, 0)), None), vec![7]);
        assert_eq!(wait(again, long), (Ok(Some((vec![7], (0, 0)))), true));

        let doc = document((8, 6), Source::shot(None, 1.0));
        let id = doc.id.clone();
        *CURRENT.lock() = Some(doc);
        drawn("别的图", true);
        assert!(!current().unwrap().drawn);
        drawn(&id, true);
        assert!(current().unwrap().drawn);
        drawn(&id, false);
        assert!(!current().unwrap().drawn);
        *CURRENT.lock() = None;
    }

    /// 没存成先不走。连按的第二下不算，看过提醒再来才是不要了；关窗的提醒不能当成退出的，隔久了重新提醒
    #[test]
    fn leaving_an_unsaved_collage_takes_a_second_try_after_the_warning() {
        let now = Instant::now();
        let mut doc = document((8, 6), Source::shot(None, 1.0));
        assert_eq!(doc.told(Leaving::Quit, now), Told::No);
        doc.told = Some((Leaving::Quit, now + READ_FIRST));
        assert_eq!(doc.told(Leaving::Quit, now + Duration::from_millis(300)), Told::JustNow);
        assert_eq!(doc.told(Leaving::Quit, now + Duration::from_secs(5)), Told::Again);
        assert_eq!(doc.told(Leaving::Close, now + Duration::from_secs(5)), Told::No);
        assert_eq!(doc.told(Leaving::Quit, now + FORGOTTEN_AFTER * 2), Told::No);
        // 换新版本时已经点过头：马上就算
        doc.told = Some((Leaving::Quit, now));
        assert_eq!(doc.told(Leaving::Quit, now), Told::Again);
    }

    /// 打开时看过没有二维码，输出时就不用再看；有的话以要输出的图为准（可能已经打码盖住了）
    #[test]
    fn the_first_look_for_a_qr_code_is_reused() {
        let blank = RgbaImage::from_pixel(40, 40, image::Rgba([255; 4]));
        let s = source();
        s.secret.set(false).unwrap();
        assert!(!s.has_secret(&blank));
        let s = source();
        s.secret.set(true).unwrap();
        assert!(!s.has_secret(&blank), "已经盖住了");
        // 后台还没看完：看要输出的这张，但不能记成"原来就没有" —— 这张可能盖过，去掉打码再输出还得看
        let s = source();
        assert!(!s.has_secret(&blank));
        assert!(s.secret.get().is_none());
    }

    /// 页面拿到的是图自己的倍率，说不清的是 null；别的内部字段不发出去
    #[test]
    fn the_page_gets_the_scale_of_the_picture_itself() {
        let known = serde_json::to_value(document((8, 6), Source::shot(Some(3), 2.0))).unwrap();
        assert_eq!(known["scale"], 2.0);
        assert_eq!(known["screenshotId"], 3);
        let unknown = Source { own_scale: None, ..Source::shot(None, 1.0) };
        let unknown = serde_json::to_value(document((8, 6), unknown)).unwrap();
        assert!(unknown["scale"].is_null());
        for doc in [&known, &unknown] {
            let keys: Vec<_> = doc.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(keys.len(), 6, "{keys:?}");
        }
    }

    #[test]
    fn every_button_goes_the_same_way_as_on_the_capture_screen() {
        for action in ["copy", "save", "pin", "ocr", "translate", "ai", "upload"] {
            let editor: EditorAction = serde_json::from_value(action.into()).unwrap();
            let capture: capture::FinishAction = serde_json::from_value(action.into()).unwrap();
            assert_eq!(editor.captured(), Some(capture));
        }
        for action in [EditorAction::Annotate, EditorAction::Collage, EditorAction::CancelCollage] {
            assert_eq!(action.captured(), None);
        }
    }
}
