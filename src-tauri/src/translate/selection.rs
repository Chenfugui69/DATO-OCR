//! 划词翻译（规格 04 §8.2 及其扩展）。三种触发方式：
//!
//! 1. 快捷键 Ctrl+Alt+T：翻译当前选中的文字（始终可用）
//! 2. 选中文字后旁边出现一个小悬浮按钮，点它翻译（设置可关、可改位置）
//! 3. 按住 Alt / Ctrl 选文字，松开鼠标直接弹翻译（设置里选用哪个键，默认关闭）
//!
//! 2、3 靠常驻的全局鼠标钩子（`platform::start_selection_watch`）认出选字手势；两个都关掉
//! 时钩子卸载，不常驻。
//!
//! 读"当前选中的文字"没有通用 API，只能模拟 Ctrl+C 再读剪贴板。这会污染剪贴板，
//! 所以：先整份备份 → 模拟复制 → 读文字 → **原样恢复** → 两次变化都不进历史。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::AppResult;
use crate::platform::{
    self, DirectKey, FloatingKind, PhysicalRect, SelectedText, SelectionEvent, SelectionOptions, SelectionWatchGuard,
    WindowHandle,
};
use crate::settings::SelectionTranslateSettings;
use crate::state::state;
use crate::{clipboard, events, wm};

use super::frame::{self, Frame};

pub const WINDOW: &str = "translate";
pub const BUTTON_WINDOW: &str = "selbtn";
/// 悬浮按钮的逻辑尺寸
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ButtonShow {
    generation: u64,
    /// 按钮底下的画面是暗的（None = 不知道，页面按应用的深浅色画）
    dark: Option<bool>,
    /// 按钮窗口盖住的那块画面（PNG 的 data URL）；None = 抓不到，页面画一个不透底的
    backdrop: Option<String>,
}

/// 一张图的平均亮度，0（黑）到 1（白）。
fn brightness(image: &image::RgbaImage) -> f64 {
    let mut sum = 0.0;
    for px in image.pixels() {
        let [r, g, b, _] = px.0;
        sum += 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
    }
    sum / (255.0 * f64::from(image.width() * image.height()).max(1.0))
}

fn png_data_url(image: &image::RgbaImage) -> Option<String> {
    use base64::Engine;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

/// 按钮的窗口比圆点大一圈（四周各留这么多），给玻璃的投影和悬停放大留地方：投影要完整地落在窗口里，
/// 不然被窗口的边切掉一截，看着是一块方的灰影。页面里的样式按同一个数留边。圆点多大在设置里（button_size）
const BUTTON_INSET: f64 = 12.0;
/// 没去碰它的话，按钮显示这么久后自己收起
const BUTTON_TTL: Duration = Duration::from_millis(3500);

/// 面板上正在翻译的文字。页面刚加载完时主动来取（事件可能在页面就绪前就发出了），网页进程崩了重新加载时也靠它。
/// 面板收起就清掉：窗口会提前建好等着（`warm_popup`），那时页面来问，不能把上一次的又翻一遍
static CURRENT: Mutex<Option<String>> = Mutex::new(None);
/// 面板第几次弹出。跟着事件给页面，页面要收起时带回来：对不上说明这中间又弹了一次，那次收起不算，
/// 不然刚弹出来的面板会被上一次迟到的收起藏掉
static OPEN_SEQ: AtomicU64 = AtomicU64::new(0);
/// 面板开着没有。正在淡出的算收起了
static OPEN: AtomicBool = AtomicBool::new(false);
/// 面板上方预留的高度（逻辑像素，见 `reserve_above`）
static RESERVE: Mutex<f64> = Mutex::new(0.0);

/// 面板现在上方预留了多高（页面加载晚了、错过事件时用）。
pub fn current_reserve() -> f64 {
    *RESERVE.lock()
}
static WATCH: Mutex<Option<SelectionWatchGuard>> = Mutex::new(None);
/// 悬浮按钮那颗圆点当前的位置（屏幕物理坐标，不含窗口四周的留边）；None = 没显示
static BUTTON: Mutex<Option<PhysicalRect>> = Mutex::new(None);
/// 弹按钮时系统告诉我们的选中文字（问得到时才有）。点按钮时模拟 ⌘C 没取到字（有的程序 ⌘C 不响应），就用它
static BUTTON_TEXT: Mutex<Option<String>> = Mutex::new(None);
/// 按钮的窗口这会儿是不是真的摆在屏幕上（藏起来是排到主线程上做的，比 BUTTON 清空晚一点）
static BUTTON_ON_SCREEN: AtomicBool = AtomicBool::new(false);
/// 按钮窗口的句柄：抓它底下的画面时用（0 = 还没建）
static BUTTON_HANDLE: AtomicU64 = AtomicU64::new(0);
/// 每显示一次按钮加一，自动收起的计时器靠它判断按钮是不是已经换了一次
static BUTTON_GEN: AtomicU64 = AtomicU64::new(0);

pub fn current() -> Option<String> {
    CURRENT.lock().clone()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslatePopup {
    pub text: String,
    /// 面板本身摆成了多大（逻辑像素，不含透明边和预留）
    pub width: f64,
    pub height: f64,
    /// 面板上方预留的高度（逻辑像素）
    pub reserve: f64,
    /// 设置页里调外观时的预览：摆在主窗口旁边，不抢焦点，点外面也不收起
    pub preview: bool,
    /// 输入翻译：没有原文，面板上显示输入框让用户自己打字
    pub input: bool,
    /// 面板原来收着，这次是重新弹出：语言、滚动位置从头来。false = 已经开着，又划了一段，只换原文
    pub fresh: bool,
    /// 第几次弹出，见 `OPEN_SEQ`
    pub seq: u64,
}

/// 这次弹出是什么时候要的（点了按钮、按了快捷键）、取字花了多久。只用来写日志，看面板出来得快不快
#[derive(Clone, Copy)]
struct Asked {
    at: Instant,
    grab_ms: u64,
}

impl Asked {
    fn now() -> Self {
        Self { at: Instant::now(), grab_ms: 0 }
    }
}

/// 面板这会儿是不是输入翻译（页面刚加载完主动来问时用）
static INPUT: AtomicBool = AtomicBool::new(false);

pub fn is_input() -> bool {
    INPUT.load(Ordering::SeqCst)
}

/// 面板这会儿是不是设置页的预览
static PREVIEW: AtomicBool = AtomicBool::new(false);
/// 预览上次套用的材质（毛玻璃开关、圆角），没变就不重设
static PREVIEW_MATERIAL: Mutex<Option<(bool, u32)>> = Mutex::new(None);
/// 预览时面板里翻译的例句
const PREVIEW_TEXT: &str = "The quick brown fox jumps over the lazy dog. Adjust the settings and this panel follows, at exactly the size you will see when translating.";

/// 设置页调划词面板的外观时，在主窗口旁边把真的面板亮出来（就是平时弹出来的那个窗口，大小、材质、圆角都是实际的）；
/// 改了设置再调一次就按新的重摆。`show = false` 收起。
pub fn preview_popup(app: &AppHandle, show: bool) {
    if show {
        open_popup(app, PREVIEW_TEXT.into(), None, true, Asked::now());
    } else if PREVIEW.swap(false, Ordering::SeqCst) {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            conceal(&ui);
            let _ = ui.emit_to(wm::MAIN, events::TRANSLATE_PREVIEW_CLOSED, ());
        });
    }
}

/// 收起时整个窗口淡出多久（毫秒）。只有 macOS：Windows 的淡出是页面自己做的，做完了才来叫藏
const LEAVE_MS: u32 = if cfg!(target_os = "macos") { 110 } else { 0 };
/// 弹出时整个窗口淡入多久（毫秒，macOS；Windows 的出场也是页面做的）
const APPEAR_MS: u32 = 140;
/// 淡到差不多看不见了，让页面把内容清掉
const CLEAR_AFTER: Duration = Duration::from_millis(80);
/// 清完再过这么久才真的藏窗口。藏着的窗口页面不画：先藏后清的话，窗口里留着的还是上一次的译文，
/// 下次弹出的头一两帧会先闪出来
const HIDE_AFTER: Duration = Duration::from_millis(50);

/// 页面要收起面板（点了外面、按了 Esc、点了叉）。`seq` 是它知道的第几次弹出，见 `OPEN_SEQ`；
/// None = 页面还没收到过弹出的事件。
pub fn hide_popup(app: &AppHandle, seq: Option<u64>) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if seq.is_some_and(|s| s != OPEN_SEQ.load(Ordering::SeqCst)) {
            tracing::debug!(?seq, "划词面板又弹出来了，迟到的收起不算");
            return;
        }
        conceal(&ui);
    });
}

/// 收起面板：淡出 → 页面清空 → 藏窗口。页面卡住了也照样会藏。只在 UI 线程调用
fn conceal(app: &AppHandle) {
    OPEN.store(false, Ordering::SeqCst);
    *CURRENT.lock() = None;
    let Some(window) = app.get_webview_window(WINDOW) else {
        return;
    };
    // 马上就不用盯着外面了：淡出这一会儿里再点外面不用再报一次；不淡出的（Windows）也要卸，
    // 不然那条鼠标钩子一直挂到下一次按鼠标
    crate::outside::disarm(app, WINDOW);
    let seq = OPEN_SEQ.load(Ordering::SeqCst);
    if LEAVE_MS == 0 {
        finish_hide(&window);
        let _ = app.emit_to(WINDOW, events::TRANSLATE_HIDDEN, seq);
        return;
    }
    platform::fade_window(&window, 0.0, LEAVE_MS);
    // 这中间又弹出来了，后面两步就都不做
    let still_leaving = move || !OPEN.load(Ordering::SeqCst) && OPEN_SEQ.load(Ordering::SeqCst) == seq;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(CLEAR_AFTER);
        let ui = app.clone();
        // 和弹出时发的事件都在 UI 线程上发，先后不会乱
        let _ = app.run_on_main_thread(move || {
            if still_leaving() {
                let _ = ui.emit_to(WINDOW, events::TRANSLATE_HIDDEN, seq);
            }
        });
        std::thread::sleep(HIDE_AFTER);
        let _ = app.run_on_main_thread(move || {
            if still_leaving() {
                finish_hide(&window);
            }
        });
    });
}

fn finish_hide(window: &tauri::WebviewWindow) {
    // 预览是原生"显示但不激活"亮出来的，藏也要走原生的：Tauri 的 hide() 以为它本来就藏着，什么都不做
    platform::hide_window(window);
    // 反过来，正常弹出的 Tauri 记着"显示中"；只用原生藏的话它不知道，下次 show() 以为已经显示、什么都不做，
    // 面板就弹不出来。两个都调，它记的状态才对得上
    let _ = window.hide();
    // 透明度放回去：藏着的窗口看不见，不放回去的话别的地方直接 show() 会是一个看不见的面板
    platform::fade_window(window, 1.0, 0);
}

/// 预览摆在哪：主窗口右边，放不下就左边，再不行就压在主窗口右侧里面。
fn preview_anchor(app: &AppHandle, w: f64) -> Option<(i32, i32)> {
    let main = app.get_webview_window(wm::MAIN)?;
    let (pos, size) = (main.outer_position().ok()?, main.outer_size().ok()?);
    let (left, right) = (pos.x, pos.x + size.width as i32);
    let monitor = wm::monitor_at(left + size.width as i32 / 2, pos.y + 40)?;
    let s = monitor.scale_factor.max(0.5);
    let (gap, need) = ((16.0 * s) as i32, (w * s) as i32);
    let wa = monitor.work_area;
    let x = if right + gap + need <= wa.right() {
        right + gap
    } else if left - gap - need >= wa.x {
        left - gap - need
    } else {
        right - gap - need
    };
    Some((x, pos.y + (72.0 * s) as i32))
}

/// 快捷键入口：翻译当前选中的文字，气泡出现在鼠标旁边。
pub fn trigger(app: &AppHandle) {
    translate_selection(app, None);
}

/// 取选中文字并弹出翻译气泡。`at` 为气泡左上角附近的点（屏幕物理坐标），None = 鼠标旁边。
fn translate_selection(app: &AppHandle, at: Option<(i32, i32)>) {
    translate_selection_or(app, at, None);
}

/// 弹按钮时系统告诉我们的选中文字能不能直接拿来翻，不再模拟 ⌘C。
/// 模拟复制要等对方程序写剪贴板，几十到几百毫秒，还要备份、恢复用户的剪贴板。
/// 只认短的、单独一段的：有的程序这样问出来的字丢了段落之间的换行，长一点的还是去复制一份准的
fn usable_as_is(text: &str) -> bool {
    const MAX_CHARS: usize = 280;
    let t = text.trim();
    !t.is_empty()
        && t.chars().count() <= MAX_CHARS
        // \u{fffc} 是夹在字里的图片、控件
        && !t.contains(['\n', '\r', '\u{2028}', '\u{2029}', '\u{fffc}'])
}

/// 同上；`known` 是弹按钮时就问到的选中文字：能直接用就用，不能的话模拟 ⌘C 没取到（或者出错）时再用它
fn translate_selection_or(app: &AppHandle, at: Option<(i32, i32)>, known: Option<String>) {
    let asked_at = Instant::now();
    let app = app.clone();
    std::thread::spawn(move || {
        // 窗口还没建的话趁取字的工夫先建上，两件事一起做
        warm_popup(&app);
        let known = known.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        let grabbed = match &known {
            Some(text) if usable_as_is(text) => Ok(Some(text.clone())),
            _ => {
                // 快捷键连按两下：第二下不算，第一下的结果马上就出来
                let Some(_one) = GRABBING.try_lock() else {
                    tracing::debug!("划词：上一次还在取字，这一下不算");
                    return;
                };
                grab_selection(&app)
            }
        };
        let asked = Asked {
            at: asked_at,
            grab_ms: asked_at.elapsed().as_millis() as u64,
        };
        match (grabbed, known) {
            (Ok(Some(text)), _) | (Ok(None) | Err(_), Some(text)) => {
                tracing::debug!(chars = text.chars().count(), ?at, "划词取到文字");
                INPUT.store(false, Ordering::SeqCst);
                open_popup(&app, text, at, false, asked);
            }
            (Ok(None), None) => wm::toast(&app, "info", "没有选中文字"),
            // 没有辅助功能权限（macOS 模拟不了 ⌘C）：按钮直接带到设置页的系统权限
            (Err(err), None) if platform::permissions().accessibility == Some(false) => {
                wm::toast_action(&app, "error", format!("读取选中文字失败：{err}"), wm::ToastAction::OpenPermissions)
            }
            (Err(err), None) => wm::toast(&app, "error", format!("读取选中文字失败：{err}")),
        }
    });
}

/// 模拟复制后等剪贴板变化的时间。等不到就按"没选中"返回
const COPY_WAIT: Duration = Duration::from_millis(500);
/// 等不到之后在后台再盯这么久：有的程序响应慢，复制晚到了会把用户原来的剪贴板顶掉
const LATE_COPY_WATCH: Duration = Duration::from_millis(1500);
/// 剪贴板变了以后，这么久没再变才算写完了
const SETTLE: Duration = Duration::from_millis(40);
/// 最多等几轮
const SETTLE_ROUNDS: usize = 5;
/// 正在模拟复制取字（[`grab_selection`]），同一时间只许有一次。两次交错的话，后一次备份到的是前一次复制出来的字：
/// 最后"恢复"回去的就是它，用户原来的剪贴板没了；读到的也可能是前一次刚恢复的旧内容，翻出来的不是选中的字
static GRABBING: Mutex<()> = Mutex::new(());
/// 旧的后台观察不能把下一次划词读到的内容恢复掉。
static GRAB_ID: AtomicU64 = AtomicU64::new(0);

fn grab_selection(app: &AppHandle) -> AppResult<Option<String>> {
    // 终端里 Ctrl+C 是"中断"，模拟复制等于把用户正在跑的命令杀掉。不按键，
    // 只用弹按钮时系统告诉我们的选中文字（UIA，调用方的 `known`）
    #[cfg(windows)]
    if foreground_is_terminal() {
        tracing::debug!("划词：前台是终端，不模拟 Ctrl+C");
        return Ok(None);
    }
    let id = GRAB_ID.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
    let before = platform::clipboard_sequence();
    let backup = platform::clipboard_backup();
    if platform::clipboard_sequence() != before {
        return Ok(None);
    }
    // 守卫保证无论从哪返回（包括下面 send_copy 出错），忽略区间都会收尾
    let ignore = clipboard::IgnoreGuard::begin(app);
    platform::send_copy()?;

    let deadline = Instant::now() + COPY_WAIT;
    while Instant::now() < deadline {
        let changed = platform::clipboard_sequence();
        if changed != before {
            return Ok(read_copy(app, ignore, before, changed, backup));
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    watch_late_copy(app.clone(), ignore, id, before, backup);
    Ok(None)
}

/// 有的程序分几步写剪贴板，每一步序列号都会变：等它停下来，返回最后的序列号。
/// 只看一次的话，正好撞在它写到一半的时候就会当成又有了新的复制，取不到字，原来的剪贴板也不还原。
/// 一直在变的不等，是 None
fn settled(mut changed: u32, sequence: impl Fn() -> u32, pause: impl Fn()) -> Option<u32> {
    for _ in 0..SETTLE_ROUNDS {
        pause();
        let now = sequence();
        if now == changed {
            return Some(now);
        }
        changed = now;
    }
    None
}

/// 打开剪贴板可能要重试。读之前和读完后都核对同一个序列号。
fn stable_text(
    changed: u32,
    sequence: impl Fn() -> u32,
    read: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if sequence() != changed {
        return None;
    }
    let text = read()?;
    (sequence() == changed && !text.trim().is_empty()).then(|| text.trim().to_string())
}

fn read_copy(
    app: &AppHandle,
    ignore: clipboard::IgnoreGuard,
    before: u32,
    changed: u32,
    backup: Option<platform::ClipboardBackup>,
) -> Option<String> {
    let last = settled(changed, platform::clipboard_sequence, || std::thread::sleep(SETTLE));
    // 截图写入后用户通常会立刻粘贴，连打开剪贴板读取文字的短暂占用也省掉。
    let Some(changed) = last.filter(|&n| !platform::is_own_image(n)) else {
        ignore.finish_at(before);
        return None;
    };
    let text = stable_text(changed, platform::clipboard_sequence, platform::clipboard_read_text);
    ignore.finish_at(if text.is_some() { changed } else { before });
    let text = text?;
    if let Some(original) = backup {
        if clipboard::restore_if_unchanged(app, original.clone(), changed) {
            clipboard::expect_echo(&text, Some(original));
        }
    } else {
        clipboard::expect_echo(&text, None);
    }
    Some(text)
}

/// 晚到的模拟复制也只能恢复同一份文字。截图或其他非文字变化原样保留。
fn watch_late_copy(
    app: AppHandle,
    ignore: clipboard::IgnoreGuard,
    id: u64,
    before: u32,
    backup: Option<platform::ClipboardBackup>,
) {
    // 线程起不来时闭包连同守卫一起丢掉，区间照样收尾
    let _ = std::thread::Builder::new()
        .name("selection-late-copy".into())
        .spawn(move || {
            let deadline = Instant::now() + LATE_COPY_WATCH;
            while Instant::now() < deadline && GRAB_ID.load(Ordering::SeqCst) == id {
                let changed = platform::clipboard_sequence();
                if changed != before {
                    let Some(_one) = GRABBING.try_lock() else { break };
                    if GRAB_ID.load(Ordering::SeqCst) == id {
                        let _ = read_copy(&app, ignore, before, changed, backup);
                        return;
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            ignore.finish_at(before);
        });
}

/// 前台是不是终端（按进程名认）。这些程序里 Ctrl+C 会发中断，不能拿来模拟复制
#[cfg(windows)]
fn foreground_is_terminal() -> bool {
    const TERMINALS: &[&str] = &[
        "windowsterminal.exe",
        "openconsole.exe",
        "conhost.exe",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "wsl.exe",
        "bash.exe",
        "mintty.exe",
        "putty.exe",
        "kitty.exe",
        "alacritty.exe",
        "wezterm-gui.exe",
        "wezterm.exe",
        "conemu.exe",
        "conemu64.exe",
        "cmder.exe",
        "mobaxterm.exe",
        "tabby.exe",
        "hyper.exe",
        "termius.exe",
        "xshell.exe",
        "securecrt.exe",
        "fluent-terminal.exe",
        "rio.exe",
        "ghostty.exe",
    ];
    platform::foreground_window()
        .and_then(platform::app_info_of)
        .and_then(|info| info.exe_path)
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .is_some_and(|name| TERMINALS.contains(&name.as_str()))
}

/// 面板本身多大（逻辑像素，不含窗口四周的透明边）。宽按设置；高按原文大概几行、有几个源估（`frame::auto_height`）。
///
/// 设置里填过、用户拖过高度的，那个数是最高多高：选一个词、又有几个源没翻出来时照样矮下来，不然下面空一大截；
/// 选了一大段就给足那么高。
/// 设置页的预览正好按填的数来，拖滑块时才看得出变化
fn popup_size(app: &AppHandle, text: &str, preview: bool) -> (f64, f64) {
    let translate = state(app).settings.read().translate.clone();
    let (multi, popup) = (translate.show_all_providers, translate.popup);
    let width = f64::from(popup.width);
    let set = f64::from(popup.height);
    if preview && popup.height > 0 {
        return (width, set);
    }
    let sources: Vec<bool> = super::list_providers(app)
        .iter()
        .filter(|p| p.enabled && p.configured)
        .map(|p| super::failed_last(&p.id))
        .collect();
    let guess = frame::auto_height(&frame::Look {
        text,
        width,
        font: f64::from(popup.font_size),
        show_source: popup.show_source,
        cards: if multi && sources.len() > 1 { &sources } else { &[] },
        limit: set,
    });
    (width, guess)
}

/// 马上可能要用面板了：窗口还没建的话先建好等着（不显示、不翻译、不发任何文字）。
///
/// 面板藏着超过几分钟就销毁（见 `lifecycle`），下次用要现建、等页面加载，两三百毫秒。从看到按钮到点下去
/// 平均要大半秒，按钮一出来就开始建，点的时候多半已经好了。
fn warm_popup(app: &AppHandle) {
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || crate::lifecycle::warm(&ui, WINDOW, prewarm));
}

/// 气泡、悬浮按钮常驻但隐藏（同剪贴板面板），用的时候只是摆位 + show，瞬间出现。
pub fn prewarm(app: &AppHandle) {
    if app.get_webview_window(WINDOW).is_none() {
        let popup = wm::builder(app, WINDOW)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            // 右下角有拖拽手柄可以改大小，改完的尺寸记进设置
            .resizable(true)
            .min_inner_size(frame::MIN_SIZE.0 + frame::PAD * 2.0, frame::MIN_SIZE.1 + frame::PAD * 2.0)
            // 阴影页面自己画（窗口四周留了透明边）：系统阴影不会跟着面板在窗口里长高、缩回
            .shadow(false)
            .focused(false)
            // 图片能拖进展开的 AI 对话：由页面自己接（系统那套拖放只给文件路径，页面读不了内容）
            .disable_drag_drop_handler()
            .inner_size(460.0, 300.0);
        // 新的页面里还没有对话
        HOLD.store(false, Ordering::SeqCst);
        match platform::build_floating(popup, FloatingKind::Panel) {
            Ok(window) => {
                wm::track_glass(&window);
                apply_popup_material(app);
            }
            Err(err) => tracing::warn!("创建翻译气泡失败：{err}"),
        }
    }
}

/// 面板材质（毛玻璃、圆角），见 `wm::set_glass`。只能在 UI 线程调用。
pub fn apply_popup_material(app: &AppHandle) {
    let Some(window) = app.get_webview_window(WINDOW) else {
        return;
    };
    let popup = state(app).settings.read().translate.popup.clone();
    // 毛玻璃往里缩一圈，让出页面画阴影的透明边（两个平台都是）
    wm::set_glass(&window, popup.blur, f64::from(popup.radius), frame::PAD);
}

fn prewarm_button(app: &AppHandle) {
    if app.get_webview_window(BUTTON_WINDOW).is_some() {
        return;
    }
    let button = wm::builder(app, BUTTON_WINDOW)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .focused(false)
        // 每次显示时按设置里的大小重新摆，这里的尺寸只是个初值
        .inner_size(42.0, 42.0);
    match platform::build_floating(button, FloatingKind::Panel) {
        Ok(window) => {
            // 点它、显示它都不能抢走用户正在选字的那个窗口的焦点
            platform::set_no_activate(&window);
            platform::set_exclude_from_capture(&window, true);
            if let Ok(handle) = platform::native_handle(&window) {
                BUTTON_HANDLE.store(handle, Ordering::SeqCst);
            }
        }
        Err(err) => tracing::warn!("创建划词按钮失败：{err}"),
    }
}

pub fn show_popup(app: &AppHandle, text: String, at: Option<(i32, i32)>) {
    INPUT.store(false, Ordering::SeqCst);
    open_popup(app, text, at, false, Asked::now());
}

/// 输入翻译（热键 / 托盘菜单）：在鼠标旁边弹出空的翻译面板，光标在输入框里
/// 输入翻译：屏幕中间那条输入框（见 `spotlight`）。以前借用划词翻译的气泡，在鼠标那里弹、样子也不对
pub fn show_input(app: &AppHandle) {
    super::spotlight::show(app);
}

fn open_popup(app: &AppHandle, text: String, at: Option<(i32, i32)>, preview: bool, asked: Asked) {
    // 预览已经开着、只是设置又变了：只按新的大小、材质重摆窗口，不再让页面重新翻译一遍
    // （每动一下滑块面板就整个刷新一次，根本没法调）
    let was_preview = PREVIEW.swap(preview, Ordering::SeqCst);
    let refresh_only = preview && was_preview;
    if !refresh_only {
        *CURRENT.lock() = Some(text.clone());
    }
    let (w, h) = popup_size(app, &text, preview);
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // 窗口要是没提前建好（`warm_popup`），这里现建，等页面加载完再显示；闲置一阵后释放，见 lifecycle.rs
        let cold = !crate::lifecycle::is_ready(WINDOW);
        crate::lifecycle::when_ready(&ui, WINDOW, prewarm, move |app, window| {
            if preview {
                // 材质、圆角按最新的设置来（平时是改设置时另外应用的，这里顺手对齐一次）。
                // 只在毛玻璃、圆角真的变了时重设：重设要先拆掉背板和圆角再挂上，拖宽高滑块时每一下都重来，面板一直闪
                let popup = state(app).settings.read().translate.popup.clone();
                let material = (popup.blur, popup.radius);
                let mut last = PREVIEW_MATERIAL.lock();
                if !refresh_only || *last != Some(material) {
                    *last = Some(material);
                    apply_popup_material(app);
                }
            }
            let at = if preview { preview_anchor(app, w) } else { at };
            let (anchor, monitor) = match at {
                Some((x, y)) => (wm::Anchor::Point(x, y), wm::monitor_at(x, y)),
                None => (wm::Anchor::Cursor, wm::monitor_under_cursor()),
            };
            // 预览和正常弹出互相切换也算重新弹出
            let was_open = OPEN.load(Ordering::SeqCst) && window.is_visible().unwrap_or(false);
            let fresh = !was_open || preview != was_preview;
            // 开着、而且就在原地换一段（按快捷键、鼠标没动）：不用再出场一次
            let mut stays = false;
            let mut reserve = 0.0;
            if let Some(monitor) = monitor {
                // 摆的是面板本身：离鼠标多远、贴着哪条屏幕边都按它算，窗口再往四周撑出透明边
                let panel = wm::rect_on_monitor(&monitor, w, h, anchor);
                stays = !fresh && sits_at(&window, panel, monitor.scale_factor);
                if !stays && !refresh_only {
                    // 先变成全透明再摆位、显示，摆好了一起淡进来（macOS）：收起的时候淡到一半又弹出来、
                    // 从屏幕那头挪到这头，都不会先看到旧位置上的画面
                    platform::fade_window(&window, 0.0, 0);
                }
                // 预览不给"问 AI"往上预留：拖滑块时只重摆窗口、不告诉页面，预留跟着高度变了的话页面不知道，
                // 面板就画错地方；Windows 上裁掉预留那一截还要另走一步，中间几帧面板忽高忽低。
                // 真要展开对话，页面会自己把窗口放大
                if !preview {
                    reserve = reserve_above(app, &monitor, panel, h);
                }
                let frame = Frame::around(panel, monitor.scale_factor, reserve);
                place(&window, frame, monitor.scale_factor, preview && cfg!(windows));
            }
            *RESERVE.lock() = reserve;
            if refresh_only && was_open {
                return;
            }
            OPEN.store(true, Ordering::SeqCst);
            let seq = OPEN_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = app.emit_to(
                WINDOW,
                events::TRANSLATE_REQUEST,
                TranslatePopup {
                    text,
                    width: w,
                    height: h,
                    reserve,
                    preview,
                    input: !preview && INPUT.load(Ordering::SeqCst),
                    fresh,
                    seq,
                },
            );
            let appear = |window: &tauri::WebviewWindow| {
                if !stays {
                    platform::fade_window(window, 1.0, APPEAR_MS);
                }
            };
            if preview {
                // 用户正在主窗口里拖滑块，不能把焦点抢走
                let _ = platform::show_without_activate(&window);
                appear(&window);
                return;
            }
            // Tauri 的 show() 只在它记的状态从"藏"变"显示"时才真的显示。窗口被原生调用藏过的话，
            // 它可能还记着"显示中"，先对齐一下
            if !window.is_visible().unwrap_or(false) {
                let _ = window.hide();
            }
            let _ = window.show();
            let _ = platform::take_focus(&window);
            appear(&window);
            // 慢在哪一步、有没有拿到键盘焦点，看这一条就知道（原文不记）
            tracing::info!(
                cold,
                fresh,
                grab_ms = asked.grab_ms,
                elapsed_ms = asked.at.elapsed().as_millis() as u64,
                key = platform::window_is_foreground(&window),
                "划词面板可见"
            );
            crate::outside::arm(
                app,
                WINDOW,
                &[crate::popmenu::WINDOW, wm::TOAST],
                pressed_outside,
            );
        });
    });
}

/// 把窗口摆好，连同收鼠标的那一块、毛玻璃的那一块。`one_step`：位置和大小一次到位（设置页预览用），
/// 不然走 `place_window`（它自己分几步，管跨屏缩放不同的情况）。`scale` 是要去的那块屏的
fn place(window: &tauri::WebviewWindow, frame: Frame, scale: f64, one_step: bool) {
    let w = frame.window;
    let cropped = frame.region(cfg!(target_os = "macos")).is_some();
    if !cropped {
        // 不裁了：先放开再摆，新露出来的那截不会缺一帧
        platform::set_rect_region(window, None);
    }
    let _ = if one_step {
        platform::set_bounds(window, w.x, w.y, w.width, w.height)
    } else {
        platform::place_window(window, w.x, w.y, w.width, w.height)
    };
    let frame = if cfg!(target_os = "macos") {
        frame.local_at(scale, window.scale_factor().unwrap_or(scale))
    } else {
        frame
    };
    if cropped {
        platform::set_rect_region(window, frame.region(cfg!(target_os = "macos")));
    }
    // 顶上没有预留 = 铺满，四周的透明边材质自己会扣，跟着窗口一起变大变小
    let reserved = frame.panel.1 > frame.panel.0;
    platform::set_backdrop_rect(window, reserved.then(|| frame.backdrop()), 0);
    if one_step {
        // 背板 / 圆角立刻按新大小裁，别等 Resized 事件
        wm::refit_glass(window);
    }
}

/// 面板是不是就在 `panel` 这个位置
fn sits_at(window: &tauri::WebviewWindow, panel: PhysicalRect, scale: f64) -> bool {
    let Ok(pos) = window.outer_position() else {
        return false;
    };
    let (x, y) = Frame::panel_origin((pos.x, pos.y), scale, *RESERVE.lock());
    (x - panel.x).abs() <= 2 && (y - panel.y).abs() <= 2
}

/// 点了面板外面（`outside` 报的，已经确定没按在面板的窗口上）：收不收由页面定（钉住、正在选文件时不收）。
/// 下面的 `outside_click` 靠划词监听，悬浮按钮和修饰键都关掉时监听不在；这条不管那些设置，一直有。
fn pressed_outside(app: &AppHandle) {
    // 正在截图：点的是遮罩，不是冲着面板来的
    if !PREVIEW.load(Ordering::SeqCst) && !state(app).capture.is_busy() {
        let _ = app.emit_to(WINDOW, events::TRANSLATE_OUTSIDE, None::<[f64; 2]>);
    }
}

/// 面板里有对话（聊过，或者打了字、加了图没发）：藏起来之后网页多留一会儿，见 `lifecycle`
static HOLD: AtomicBool = AtomicBool::new(false);

pub fn hold(on: bool) {
    HOLD.store(on, Ordering::SeqCst);
}

pub fn holds_chat() -> bool {
    HOLD.load(Ordering::SeqCst)
}

/// 面板要不要为刚才那一下收起，页面拿不准时来问（见 [`press_end`]）
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressEnd {
    /// 正在截图：这会儿丢焦点、按鼠标都不是冲着面板来的
    pub capturing: bool,
    /// 等到了松手，而且松在面板的窗口上（拖了文件进来）。本来就没按着键（⌘Tab 切走的）是 false
    pub on_window: bool,
    /// 松在窗口的哪里（CSS 像素）。只有 Windows 给：窗口四周的透明边、顶上的预留也算在窗口上，要页面自己看
    pub at: Option<[f64; 2]>,
}

/// 从访达 / 资源管理器拖文件进面板，按下的那一刻看着就是「点了外面」。对话开着时先不收，等松手再定：
/// 松在面板上就留着。`wait` 为 false 时只看是不是正在截图，马上返回。会睡，别在主线程上调
pub fn press_end(app: &AppHandle, wait: bool) -> PressEnd {
    const LONGEST: Duration = Duration::from_secs(30);
    if state(app).capture.is_busy() {
        return PressEnd { capturing: true, ..Default::default() };
    }
    let from = Instant::now();
    let mut held = false;
    while wait && platform::mouse_buttons() & 1 != 0 && from.elapsed() < LONGEST {
        held = true;
        std::thread::sleep(Duration::from_millis(16));
    }
    if !held {
        return PressEnd::default();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = tx.send(ui.get_webview_window(WINDOW).map(|w| under_cursor(&w)));
    });
    rx.recv_timeout(Duration::from_secs(2)).ok().flatten().unwrap_or_default()
}

/// 鼠标现在是不是在面板的窗口上
fn under_cursor(window: &tauri::WebviewWindow) -> PressEnd {
    #[cfg(windows)]
    {
        let at = spot_on_window(window);
        PressEnd { on_window: at.is_some(), at, ..Default::default() }
    }
    // macOS 上窗口只留了面板那一块（`Frame::region`），在窗口上就是在面板上
    #[cfg(not(windows))]
    PressEnd { on_window: platform::cursor_in_window(window), ..Default::default() }
}

/// 鼠标底下最上面的就是这个窗口的话，给出那个点（从窗口左上角量，CSS 像素）
#[cfg(windows)]
fn spot_on_window(window: &tauri::WebviewWindow) -> Option<[f64; 2]> {
    let c = platform::cursor_position()?;
    let own = platform::native_handle(window).ok()?;
    if platform::window_at(c.0, c.1)?.0 != own {
        return None;
    }
    let pos = window.inner_position().ok()?;
    let s = window.scale_factor().ok()?.max(0.5);
    Some([f64::from(c.0 - pos.x) / s, f64::from(c.1 - pos.y) / s])
}

/// 抽屉式"问 AI"是从输入框的位置往上长的。要是展开时才把窗口往上挪，窗口挪动和网页重画对不上同一帧，
/// 面板会跳一下。所以面板弹出时（窗口还没显示）就把窗口往上多留出对话要长的那么高：留出来的部分
/// 不显示、点击穿透，毛玻璃背板也只铺在面板上。展开时面板在窗口里往上长，窗口不动。
/// 上面空间不够（面板贴着屏幕顶）就少留或不留，页面会改成往下长。返回留了多高（逻辑像素）。
fn reserve_above(app: &AppHandle, monitor: &platform::MonitorInfo, panel: PhysicalRect, h: f64) -> f64 {
    let popup = state(app).settings.read().translate.popup.clone();
    if popup.ai_layout != "drawer" {
        return 0.0;
    }
    let room = f64::from(panel.y - monitor.work_area.y) / monitor.scale_factor.max(0.5);
    frame::reserve(h, f64::from(popup.drawer_height), room)
}

// ───────────────────────── 选字手势：悬浮按钮 / 按住修饰键 ─────────────────────────

/// 按当前设置装上或卸下划词钩子。启动时和设置变更时调用。
pub fn reconfigure(app: &AppHandle) {
    let sel = state(app).settings.read().translate.selection.clone();
    // 先告诉监听要问些什么，再装
    platform::set_selection_options(SelectionOptions {
        direct: match sel.modifier.as_str() {
            "alt" => Some(DirectKey::Alt),
            "ctrl" => Some(DirectKey::Ctrl),
            _ => None,
        },
        need_language: sel.show_button && !skip_list(&sel, system_language).is_empty(),
        want_bounds: sel.show_button && sel.button_follow == "text",
    });
    let wanted = sel.show_button || sel.modifier != "none";
    let mut watch = WATCH.lock();
    if wanted && watch.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        match platform::start_selection_watch(tx) {
            Ok(guard) => {
                *watch = Some(guard);
                let worker = app.clone();
                let _ = std::thread::Builder::new()
                    .name("selection".into())
                    .spawn(move || {
                        // 钩子卸载时发送端被丢弃，这里自然结束
                        for event in rx {
                            on_event(&worker, event);
                        }
                    });
                tracing::info!("划词监听已开启");
            }
            Err(err) => tracing::warn!("划词监听启动失败：{err}"),
        }
    } else if !wanted && watch.is_some() {
        *watch = None;
        tracing::info!("划词监听已关闭");
    }
    drop(watch);
    let ui = app.clone();
    if sel.show_button {
        // 小圆点常驻：选中文字后它得马上出来，等现建窗口、加载页面要两三百毫秒
        let _ = app.run_on_main_thread(move || prewarm_button(&ui));
    } else {
        hide_button(app);
        // 关掉了就不用留着它占内存
        let _ = app.run_on_main_thread(move || {
            if let Some(window) = ui.get_webview_window(BUTTON_WINDOW) {
                let _ = window.destroy();
            }
        });
    }
}

fn on_event(app: &AppHandle, event: SelectionEvent) {
    // 选中的字不写进日志
    match &event {
        SelectionEvent::Selected(s) => {
            tracing::debug!(anchor = ?s.anchor, end = ?s.end, text_rect = ?s.text_rect, "划词事件：选了字");
        }
        // 每次按鼠标都有一条，不记
        SelectionEvent::PointerDown => {}
        other => tracing::debug!(event = ?other, "划词事件"),
    }
    match event {
        SelectionEvent::Selected(selected) => on_selected(app, selected),
        SelectionEvent::ButtonClicked => button_clicked(app),
        SelectionEvent::Dismiss => {
            hide_button(app);
            reconcile_button(app);
        }
        SelectionEvent::PointerDown => {
            outside_click(app);
            reconcile_button(app);
        }
    }
}

/// 系统的语言（zh、en、ja……，取系统首选语言的语言部分；繁体中文的系统是 zh-TW，和检测结果对得上）
pub fn system_language() -> String {
    sys_locale::get_locale().map_or_else(|| "en".into(), |locale| language_of(&locale))
}

fn language_of(locale: &str) -> String {
    let l = locale.to_ascii_lowercase().replace('_', "-");
    let base = l.split('-').next().unwrap_or("en");
    // 粤语写出来也是中文
    if base != "zh" && base != "yue" {
        return base.to_string();
    }
    let traditional =
        l.contains("hant") || (!l.contains("hans") && ["-tw", "-hk", "-mo"].iter().any(|s| l.ends_with(s)));
    if traditional { "zh-TW" } else { "zh" }.to_string()
}

/// 选中的是哪些语言时不弹圆点；空的 = 没开这个过滤。系统语言是中文时简繁都算：都看得懂，不用翻
fn skip_list(sel: &SelectionTranslateSettings, system: impl FnOnce() -> String) -> Vec<String> {
    let mut out = sel.skip_languages.clone();
    if sel.skip_system_language {
        match system().as_str() {
            "zh" | "zh-TW" => out.extend(["zh".into(), "zh-TW".into()]),
            // 认不出来的语言（法语、德语……）放进去也没用，还要白白去问选中了什么字
            other if super::detect::LANGUAGES.contains(&other) => out.push(other.into()),
            _ => {}
        }
    }
    out
}

/// 点了圆点：收起圆点，在它下面弹翻译面板
fn button_clicked(app: &AppHandle) {
    let rect = *BUTTON.lock();
    hide_button(app);
    // 气泡出现在按钮下方
    let at = rect.map(|r| (r.x, r.bottom()));
    let known = BUTTON_TEXT.lock().take();
    translate_selection_or(app, at, known);
}

/// 对一下账：圆点已经收起了（`BUTTON` 是空的），窗口却还亮着 —— 就再藏一次。
///
/// 正常不会这样，但用户遇到过：圆点一直留在桌面上，点它没反应（监听那边已经当它收起了，不认这次点击），
/// 点别处也收不掉。每次鼠标按下都对一下，残留的圆点在下一次点击时就消失。
fn reconcile_button(app: &AppHandle) {
    if BUTTON.lock().is_some() {
        return;
    }
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if BUTTON.lock().is_some() {
            return;
        }
        let Some(window) = ui.get_webview_window(BUTTON_WINDOW) else {
            return;
        };
        // 不看"窗口显示着没有"：那个状态有时和屏幕上看到的对不上（用户遇到过它说藏了、圆点却还在）。
        // 藏一个已经藏起来的窗口什么也不会发生，直接再藏一次最稳
        if BUTTON_ON_SCREEN.swap(false, Ordering::SeqCst) || window.is_visible().unwrap_or(false) {
            tracing::info!("划词按钮已经收起，窗口却还在，再藏一次");
        }
        wm::conceal_floating(&window);
        platform::hide_window(&window);
        let _ = window.hide();
    });
}

/// 圆点页面自己收到了点击：正常情况下圆点上的点击在监听那边就被拦下了，到不了页面；到了说明两边
/// 对不上（监听不知道圆点在这）。圆点该在就照常弹翻译，不该在就把它收起来
pub fn button_pressed_in_page(app: &AppHandle) {
    if BUTTON.lock().is_some() {
        tracing::warn!("划词按钮的点击没被监听认出来，按点了按钮处理");
        button_clicked(app);
    } else {
        reconcile_button(app);
    }
}

/// 鼠标按下了：翻译面板开着、而且不是按在面板上，就告诉面板"点了外面"，由它决定收不收（钉住、正在选文件时不收）。
/// 面板平时靠失焦收起，但它有时拿不到键盘焦点（那就永远等不到失焦），这条路不依赖焦点。
fn outside_click(app: &AppHandle) {
    if PREVIEW.load(Ordering::SeqCst) || state(app).capture.is_busy() {
        return;
    }
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = ui.get_webview_window(WINDOW) else {
            return;
        };
        if !window.is_visible().unwrap_or(false) {
            return;
        }
        // Windows：鼠标下面就是面板窗口时，把按下的点（相对窗口、CSS 像素）交给页面，由它看是不是按在
        // 面板上 —— 窗口四周有给阴影留的透明边、顶上还可能有给展开留的空白，按在那些地方也算外面。
        // 下面是别的窗口就是 null（肯定在外面）。
        // 按在输入法的候选框上不算：是在往对话里打字，不是走开了（`outside` 那条路自己已经扣掉了，这里也得扣）
        #[cfg(windows)]
        if !platform::cursor_on_helper() {
            let _ = ui.emit_to(WINDOW, events::TRANSLATE_OUTSIDE, spot_on_window(&window));
        }
        #[cfg(not(windows))]
        if !platform::cursor_in_window(&window) && !platform::cursor_on_helper() {
            let _ = ui.emit_to(WINDOW, events::TRANSLATE_OUTSIDE, None::<[f64; 2]>);
        }
    });
}

fn on_selected(app: &AppHandle, selected: SelectedText) {
    let st = state(app);
    let (sel, offline) = {
        let s = st.settings.read();
        (s.translate.selection.clone(), s.general.offline_mode)
    };
    if offline || st.capture.is_busy() || st.longshot.is_active() {
        tracing::debug!(offline, "划词：离线模式或正在截图，不弹按钮");
        return;
    }
    // 在 DATO OCR 自己的窗口里选字（识字结果、翻译气泡）不弹
    if platform::foreground_window().is_some_and(platform::is_own_window) {
        tracing::debug!("划词：前台是 DATO OCR 自己的窗口，不弹按钮");
        return;
    }
    tracing::debug!(show_button = sel.show_button, modifier = %sel.modifier, "划词：弹按钮 / 直接翻译");
    let held = match sel.modifier.as_str() {
        "alt" => selected.alt,
        "ctrl" => selected.ctrl,
        _ => false,
    };
    if held {
        hide_button(app);
        translate_selection(app, Some(selected.end));
    } else if sel.show_button {
        // 网址、路径、代码这些用不着翻译的不弹（按住修饰键、快捷键是明说要翻，不管这个）
        if selected.text.as_deref().is_some_and(|t| !super::worth::worth_translating(t)) {
            tracing::debug!("划词：选中的是网址 / 路径 / 代码之类，不弹按钮");
            hide_button(app);
            return;
        }
        let skip = skip_list(&sel, system_language);
        if skip.is_empty() || selected.text.is_some() {
            offer_button(app, &selected, None, &skip, &sel);
            return;
        }
        // 开了语言过滤、那个程序又不肯说选中了什么：看一眼屏幕上是哪种语言。要几十到两百多毫秒，
        // 放到别的线程上，这边还得接着收"又点了别处"
        let app = app.clone();
        let _ = std::thread::Builder::new().name("selection-language".into()).spawn(move || {
            let read = super::glimpse::read(pressed_at(&selected), selected.end, selected.clicks, shown_button());
            offer_button(&app, &selected, read.as_deref(), &skip, &sel);
        });
    }
}

/// 按下的那个点：包围盒上和松开点相对的那个角
fn pressed_at(selected: &SelectedText) -> (i32, i32) {
    let (anchor, end) = (selected.anchor, selected.end);
    (
        if end.0 == anchor.x { anchor.right() } else { anchor.x },
        if end.1 == anchor.y { anchor.bottom() } else { anchor.y },
    )
}

/// 正摆在屏幕上的那颗按钮的窗口
fn shown_button() -> Option<WindowHandle> {
    Some(BUTTON_HANDLE.load(Ordering::SeqCst))
        .filter(|&h| h != 0 && BUTTON_ON_SCREEN.load(Ordering::SeqCst))
        .map(WindowHandle)
}

/// 选中的语言设置成不弹就不弹，不然就弹。`read`：看屏幕认出来的字，只在系统没给字时有，只拿来认语言。
///
/// 两样都没有就照弹：剩下的多半是识字引擎不认的韩文、俄文，正好是要翻的；反过来在某个程序里永远不弹，
/// 会让人以为坏了
fn offer_button(
    app: &AppHandle,
    selected: &SelectedText,
    read: Option<&str>,
    skip: &[String],
    sel: &SelectionTranslateSettings,
) {
    // 划词事件和看屏幕那条线程都会走到这里，一次一个：不然上一次选字的结果可能盖掉这一次的
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock();
    // 等的这一会儿里又按了鼠标，这次选字就过去了
    let gone = || platform::selection_presses() != selected.press;
    if gone() {
        return;
    }
    if !skip.is_empty() {
        let (text, by) = match (selected.text.as_deref(), read) {
            (Some(t), _) => (t, "system"),
            (None, Some(t)) => (t, "screen"),
            (None, None) => ("", "none"),
        };
        let langs = super::detect::possible(text);
        let hide = langs.iter().any(|l| skip.iter().any(|s| s == l));
        // 圆点该弹没弹、不该弹弹了，看这一条就知道是哪一步。只记语言，不记原文
        tracing::info!(by, langs = langs.join("/"), hide, "划词：按语言过滤");
        if hide {
            hide_button(app);
            return;
        }
    }
    // 看屏幕认的字难免有错，不能当原文
    *BUTTON_TEXT.lock() = selected.text.clone();
    show_button(app, pressed_at(selected), selected.end, selected.text_rect, sel);
    // 正要显示的时候又按了：监听那会儿还不知道有按钮，不会叫它收起
    if gone() {
        hide_button(app);
    }
}

/// 两个点按阅读顺序排（先上后下，同一行先左后右）：(选区开头, 选区结尾)。`line` 以内的上下差算同一行
pub(super) fn reading_order(a: (i32, i32), b: (i32, i32), line: i32) -> ((i32, i32), (i32, i32)) {
    let a_first = if (a.1 - b.1).abs() > line { a.1 < b.1 } else { a.0 <= b.0 };
    if a_first {
        (a, b)
    } else {
        (b, a)
    }
}

/// 点 `p` 离矩形 `r` 不超过 `max`（在里面算 0）
fn near(r: PhysicalRect, p: (i32, i32), max: i32) -> bool {
    let dx = (r.x - p.0).max(p.0 - r.right()).max(0);
    let dy = (r.y - p.1).max(p.1 - r.bottom()).max(0);
    dx <= max && dy <= max
}

/// 按钮跟着松开鼠标的那个点走（眼睛和鼠标都在那儿），并且放在选区**外面**：
///
/// - 选了好几行：往下选的放在松开点的右下，往上选的放在左上 —— 都是顺着选的方向再往外一点，不压住选中的字；
/// - 只选了一行（或双击 / 三击）：上下按设置里的位置，往回选（从右往左）时左右反过来。
///
/// 以前是按"按下点和松开点的包围盒"的角来放，往回选、跨行选的时候按钮会跑到离鼠标很远的那个角上。
fn show_button(
    app: &AppHandle,
    start: (i32, i32),
    end: (i32, i32),
    text_rect: Option<crate::platform::TextBounds>,
    sel: &crate::settings::SelectionTranslateSettings,
) {
    let Some(monitor) = wm::monitor_at(end.0, end.1) else {
        return;
    };
    let s = monitor.scale_factor.max(0.5);
    let px = |logical: f64| (logical * s).round() as i32;
    // 小圆点按点本身的大小摆（窗口小一圈），这样才能紧贴着字
    let pip = sel.button_style == "dot";
    let size_pt = if pip { sel.plain_dot.size } else { sel.button_size };
    let (dot, inset) = (px(f64::from(size_pt)), px(BUTTON_INSET));
    let (mut right, mut below) = match sel.button_position.as_str() {
        "topRight" => (true, false),
        "bottomLeft" => (false, true),
        "topLeft" => (false, false),
        _ => (true, true),
    };
    // "跟着文段"：贴在选中那段字的角上（设置里的哪个角就是哪个角，从哪头开始选都一样）。
    // 问不到文字范围、或者问到的范围离按下、松开鼠标的两个点都很远（有的程序报的不准）时照旧跟着鼠标。
    // 只看松开点不行：拖过了头、在字外面的空白处松手很常见，那时选区离松开点可能很远，但按下点一定在字上
    let text_rect = text_rect
        .filter(|_| sel.button_follow == "text")
        .filter(|b| near(b.whole, end, px(160.0)) || near(b.whole, start, px(160.0)));
    let (x, y) = if let Some(b) = text_rect {
        // 靠右的位置贴在选区最后一个字后面，靠左的贴在第一个字前面；上下按设置，贴着那个字所在的行。
        // 倒着选（从下往上、从右往左）时松开鼠标的地方在选区开头：位置整个反过来（右下变左上），
        // 按钮出现在眼睛和鼠标所在的那一头
        let backward = reading_order(start, end, px(12.0)).0 == end && start != end;
        if backward {
            right = !right;
            below = !below;
        }
        let gap = px(3.0);
        let edge = if right { b.last } else { b.first };
        if let Some(r) = edge {
            if pip {
                // 小圆点紧贴着那个字：横向挨着字的边，纵向压在那一行的底边 / 顶边上
                let x = if right { r.right() + px(1.0) } else { r.x - px(1.0) - dot };
                let y = if below { r.bottom() - dot / 2 } else { r.y - dot / 2 };
                (x, y)
            } else {
                let x = if right { r.right() + gap } else { r.x - gap - dot };
                let y = if below { r.bottom() + gap } else { r.y - gap - dot };
                (x, y)
            }
        } else {
            // 问不到单个字（Chrome、Edge、Electron 程序就不答）：选区的头尾就是按下、松开鼠标的那两个点
            // （按阅读顺序排，从下往上选时结尾是按下的那个点）。整段外框它们报得也不准（常常连后面没选的
            // 段落一起算进去），只拿来别让按钮跑出文字的左右边
            let (head, tail) = reading_order(start, end, px(12.0));
            let p = if right { tail } else { head };
            let x = if right {
                p.0.min(b.whole.right()) + px(4.0)
            } else {
                p.0.max(b.whole.x) - px(4.0) - dot
            };
            // 鼠标一般在文字行的中间，往下 / 往上让开半行多一点（拖到字外面的空白处才松手时先拉回选区里）
            let py = p.1.clamp(b.whole.y, b.whole.bottom().max(b.whole.y));
            let y = if below { py + px(14.0) } else { py - px(14.0) - dot };
            (x, y)
        }
    } else {
        // 上下差出大半行就算换行了
        let rows = end.1 - start.1;
        if rows.abs() > px(12.0) {
            below = rows > 0;
            right = rows > 0;
        } else if end.0 < start.0 {
            right = !right;
        }
        // 鼠标一般在文字行的中间，往下 / 往上让开半行多一点，免得盖住字（小圆点小，让开得少一些）
        let (dx, dy) = if pip { (px(3.0), px(8.0)) } else { (px(4.0), px(14.0)) };
        let x = if right { end.0 + dx } else { end.0 - dx - dot };
        let y = if below { end.1 + dy } else { end.1 - dy - dot };
        (x, y)
    };
    let wa = monitor.work_area;
    let x = x.clamp(wa.x, (wa.right() - dot).max(wa.x));
    let y = y.clamp(wa.y, (wa.bottom() - dot).max(wa.y));
    let size = (dot + inset * 2) as u32;
    let rect = PhysicalRect::new(x - inset, y - inset, size, size);
    // 能点的范围：小圆点太小不好点中，四周各放宽一点（还在窗口留边以内）
    let grow = if pip { px(5.0) } else { 0 };
    let dot_rect = PhysicalRect::new(x - grow, y - grow, (dot + grow * 2) as u32, (dot + grow * 2) as u32);
    let generation = BUTTON_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    // 按钮还没显示，这时候把它要盖住的那块画面抓下来：玻璃按它的明暗用浅色或深色，
    // 页面再把这块画面放进珠子里（放大一点、模糊一点），看着像透过玻璃看到的
    // 上一颗按钮还摆着（比如双击之后紧接着三击）：只抓它底下的，别把旧的那颗连同投影抓进新的珠子里
    let below = shown_button();
    // 纯色、小圆点不透出底下的画面，也就不用抓（抓屏是弹按钮最费时的一步）
    let patch = if matches!(sel.button_style.as_str(), "solid" | "dot") {
        None
    } else {
        platform::screen_patch(rect, below)
    };
    let dark = patch.as_ref().map(|p| brightness(p) < 0.5);
    let backdrop = patch.as_ref().and_then(png_data_url);
    // 能点的、算"鼠标停在上面"的只有圆点，四周的留边不算
    *BUTTON.lock() = Some(dot_rect);
    platform::set_selection_button_rect(Some(dot_rect));

    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // 按钮不预建，第一次选字时才建（之后常驻一阵，闲置后释放，见 lifecycle.rs）
        crate::lifecycle::when_ready(&ui, BUTTON_WINDOW, prewarm_button, move |ui, window| {
            // 第一次要等窗口建好，这期间又选了别的、或者按钮已经被收起了：这一颗作废
            if BUTTON_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let _ = platform::place_window(&window, rect.x, rect.y, rect.width, rect.height);
            let _ = ui.emit_to(
                BUTTON_WINDOW,
                events::SELECTION_BUTTON_SHOW,
                ButtonShow {
                    generation,
                    dark,
                    backdrop,
                },
            );
            let _ = platform::show_without_activate(&window);
            BUTTON_ON_SCREEN.store(true, Ordering::SeqCst);
            wm::reveal_floating(ui, &window);
            tracing::info!(generation, "划词按钮显示");
        });
    });

    // 没人理它就自己收起；鼠标停在按钮上时不收
    let timer = app.clone();
    std::thread::spawn(move || {
        let shown = Instant::now();
        // 按钮出来了，多半接着就点：把面板的窗口先建上。隔一小会儿，别和按钮的出场动画抢 UI 线程
        std::thread::sleep(Duration::from_millis(150));
        if BUTTON_GEN.load(Ordering::SeqCst) == generation {
            warm_popup(&timer);
        }
        let mut hovered_at: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            if BUTTON_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let hover =
                platform::cursor_position().is_some_and(|(cx, cy)| dot_rect.contains_point(cx, cy));
            if hover {
                hovered_at = Some(Instant::now());
                continue;
            }
            let idle_since = hovered_at.unwrap_or(shown);
            let ttl = if hovered_at.is_some() {
                Duration::from_millis(1200)
            } else {
                BUTTON_TTL
            };
            if idle_since.elapsed() >= ttl {
                hide_button(&timer);
                return;
            }
        }
    });
}

/// 调试用（`--demo=selbtn`）：不用真的选字，直接在鼠标旁边把按钮亮出来看样子。
#[cfg(debug_assertions)]
pub fn demo_button(app: &AppHandle, at: Option<(i32, i32)>) {
    let (x, y) = at.or_else(platform::cursor_position).unwrap_or((400, 400));
    let sel = state(app).settings.read().translate.selection.clone();
    show_button(app, (x, y), (x, y), None, &sel);
}

fn hide_button(app: &AppHandle) {
    if BUTTON.lock().take().is_none() {
        return;
    }
    let generation = BUTTON_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    tracing::info!(generation, "划词按钮收起");
    platform::set_selection_button_rect(None);
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = ui.get_webview_window(BUTTON_WINDOW) {
            // 按钮是用原生调用"显示但不激活"弹出来的，Tauri 记的可见状态可能没跟上，
            // 隐藏也走原生调用，保证真的藏起来
            wm::conceal_floating(&window);
            platform::hide_window(&window);
            let _ = window.hide();
            // 这期间又弹出了新的一颗就别动（藏和显示都排在主线程上，顺序和这里看到的一致）
            if BUTTON.lock().is_none() {
                BUTTON_ON_SCREEN.store(false, Ordering::SeqCst);
            }
        }
    });
    // 稍后再对一次账：万一有还没执行的显示排在了这次隐藏后面
    let later = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        reconcile_button(&later);
    });
}

#[cfg(test)]
mod tests {
    use super::{language_of, pressed_at, reading_order, settled, skip_list, stable_text, usable_as_is};
    use crate::platform::{PhysicalRect, SelectedText};
    use crate::settings::SelectionTranslateSettings;

    #[test]
    fn only_stable_nonempty_selection_text_is_restorable() {
        assert_eq!(stable_text(11, || 11, || Some(" 译文 ".into())).as_deref(), Some("译文"));
        // 普通或晚到的截图只带图片，不应拿划词前的旧备份覆盖它。
        assert_eq!(stable_text(11, || 11, || None), None);
        assert_eq!(stable_text(11, || 11, || Some(" \t ".into())), None);
    }

    /// 分几步写的（每写一种格式序列号就加一）：以停下来的那次为准。停不下来的不要
    #[test]
    fn a_copy_written_in_steps_is_read_once_it_settles() {
        let steps = std::cell::Cell::new(11);
        let until = |last: u32| move |n: u32| (n + 1).min(last);
        let run = |next: &dyn Fn(u32) -> u32| settled(11, || steps.get(), || steps.set(next(steps.get())));
        assert_eq!(run(&until(11)), Some(11));
        assert_eq!(run(&until(13)), Some(13));
        assert_eq!(run(&until(99)), None);
    }

    #[test]
    fn newer_copy_during_settle_or_read_cancels_selection_restore() {
        assert_eq!(stable_text(11, || 12, || unreachable!()), None);
        let sequence = std::cell::Cell::new(11);
        let text = stable_text(
            11,
            || sequence.get(),
            || {
                sequence.set(12);
                Some("old".into())
            },
        );
        assert_eq!(text, None);
    }

    #[test]
    fn chinese_system_skips_both_scripts() {
        let mut sel = SelectionTranslateSettings::default();
        // 没开：连系统语言都不去问
        assert!(skip_list(&sel, || unreachable!()).is_empty());
        sel.skip_system_language = true;
        for system in ["zh", "zh-TW"] {
            assert_eq!(skip_list(&sel, || system.into()), ["zh", "zh-TW"]);
        }
        assert_eq!(skip_list(&sel, || "ja".into()), ["ja"]);
        // 本地认不出来的语言不算开了过滤
        assert!(skip_list(&sel, || "fr".into()).is_empty());
        // 下面单独勾的照着勾的来，不扩
        sel.skip_system_language = false;
        sel.skip_languages = vec!["zh".into()];
        assert_eq!(skip_list(&sel, || unreachable!()), ["zh"]);
    }

    #[test]
    fn language_part_of_a_locale() {
        for (locale, lang) in [
            ("zh-Hans-US", "zh"),
            ("zh_CN", "zh"),
            ("zh-Hans-HK", "zh"),
            ("zh-Hant-TW", "zh-TW"),
            ("zh-HK", "zh-TW"),
            ("yue-Hant-HK", "zh-TW"),
            ("yue-Hans-CN", "zh"),
            ("en-US", "en"),
            ("ja", "ja"),
        ] {
            assert_eq!(language_of(locale), lang, "{locale}");
        }
    }

    #[test]
    fn press_point_is_opposite_the_release() {
        let at = |start: (i32, i32), end: (i32, i32)| {
            let (x, y) = (start.0.min(end.0), start.1.min(end.1));
            let (w, h) = ((start.0 - end.0).unsigned_abs(), (start.1 - end.1).unsigned_abs());
            pressed_at(&SelectedText {
                anchor: PhysicalRect::new(x, y, w, h),
                end,
                alt: false,
                ctrl: false,
                clicks: 1,
                press: 0,
                text: None,
                text_rect: None,
            })
        };
        for (start, end) in [((10, 20), (90, 60)), ((90, 60), (10, 20)), ((90, 20), (10, 60)), ((50, 50), (50, 50))] {
            assert_eq!(at(start, end), start);
        }
    }

    /// 问到的选中文字：短的单独一段直接用，别的还是去复制一份
    #[test]
    fn only_short_single_paragraphs_skip_the_copy() {
        assert!(usable_as_is(" The quick brown fox "));
        assert!(usable_as_is("一句中文。"));
        assert!(!usable_as_is(""));
        assert!(!usable_as_is(" \n "));
        assert!(!usable_as_is("第一段\n第二段"));
        assert!(!usable_as_is("图片\u{fffc}夹在中间"));
        assert!(!usable_as_is(&"长".repeat(281)));
        // 两头的换行是选过了头，不算两段
        assert!(usable_as_is("一整行\n"));
    }

    #[test]
    fn head_and_tail_follow_reading_order() {
        // 往下选：按下点在前
        assert_eq!(reading_order((100, 10), (50, 200), 12), ((100, 10), (50, 200)));
        // 从下往上选：松开点在前，结尾是按下的那个点
        assert_eq!(reading_order((50, 200), (100, 10), 12), ((100, 10), (50, 200)));
        // 同一行从右往左
        assert_eq!(reading_order((300, 100), (80, 104), 12), ((80, 104), (300, 100)));
    }
}
