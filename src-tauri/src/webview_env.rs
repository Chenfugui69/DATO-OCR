//! 建窗口（网页）失败时自救，Windows 上所有窗口共用一个 WebView2 环境。
//!
//! 用户遇到过的"假死"：截图遮罩、剪贴板面板这些常驻窗口还好好的，但凡要**新建**的窗口全建不出来
//! （日志里每次都是 `failed to create webview ... 0x80010108 被调用的对象已与其客户端断开连接`）——
//! 主窗口、识字窗口、划词翻译面板、提示条都是用到才建、闲置一阵就释放的，于是托盘菜单点了没反应、
//! 划词小圆点点了不出面板，只有不靠网页的托盘右键菜单还能弹出来，只能退出重开。
//!
//! 两层办法：
//! - Windows：Tauri 默认每建一个窗口就重新向 WebView2 要一个"环境"（背后连着同一个浏览器进程）。
//!   程序常驻久了，新要的环境偶尔连不上，而已有窗口用的那个环境一直好好的。这里把第一个窗口的环境
//!   记下来，之后建窗口都用它（微软也建议一个程序共用一个环境）；用它建失败了就丢掉，下次重新要一个。
//! - 两个平台：建窗口连着失败（[`FAILS_BEFORE_RESTART`] 次），或者 WebView2 的浏览器进程崩了
//!   （所有窗口都跟着没了），就自动重启程序，重启后弹个提示说明一下。正在截图、长截图、录屏时不重启，
//!   免得把用户手上的东西弄丢，等下一次失败再说。[`RESTART_GAP`] 里只自动重启一次，
//!   重启了还是建不出来就不再重启（免得反复重启），留在日志里。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use tauri::{AppHandle, WebviewWindow, WebviewWindowBuilder};

use crate::state::state;

/// 连着几次建窗口失败就重启（中间有一次成功就重新数）
const FAILS_BEFORE_RESTART: u32 = 2;
/// 自动重启过之后，这么久里不再自动重启
const RESTART_GAP: Duration = Duration::from_secs(10 * 60);
/// 记"上次自动重启"的文件（放在日志目录里），重启后据此弹提示
const MARKER: &str = "webview-recovered";

static APP: OnceLock<AppHandle> = OnceLock::new();
static FAILS: AtomicU32 = AtomicU32::new(0);

/// 启动时调一次。上次是因为建不出窗口自动重启的，就告诉用户一声。
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    if let Some(age) = marker_age(app) {
        if age < Duration::from_secs(120) {
            crate::wm::toast(
                app,
                "info",
                "界面刚才出了问题（窗口打不开），DATO OCR 已自动重启",
            );
        }
    }
}

/// 建窗口之前套上：Windows 上用记下来的共用环境。
pub fn attach<'a>(
    builder: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    #[cfg(windows)]
    {
        match shared::get() {
            Some(env) => builder.with_environment(env),
            None => builder,
        }
    }
    #[cfg(not(windows))]
    builder
}

/// 窗口的页面开始加载（`lib.rs` 的 `on_page_load`）：还没记下共用环境就记下这个窗口的。
pub fn remember(window: &WebviewWindow) {
    #[cfg(windows)]
    shared::remember(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// 建完一个窗口报一下结果（`builder.build()` 的结果）。
pub fn built<T, E: std::fmt::Display>(result: &Result<T, E>) {
    match result {
        Ok(_) => FAILS.store(0, Ordering::SeqCst),
        Err(err) => {
            let message = err.to_string();
            // 只管网页建不出来的情况，别的（参数不对之类）不算
            if !message.contains("create webview") {
                return;
            }
            #[cfg(windows)]
            shared::forget();
            let fails = FAILS.fetch_add(1, Ordering::SeqCst) + 1;
            tracing::error!(fails, "建窗口失败（网页建不出来）：{message}");
            if fails >= FAILS_BEFORE_RESTART {
                recover("窗口一直建不出来");
            }
        }
    }
}

/// 同 [`built`]，把结果原样交回（接在 `.build()` 后面用）。
pub fn check<T, E: std::fmt::Display>(result: Result<T, E>) -> Result<T, E> {
    built(&result);
    result
}

/// 自动重启程序（条件见模块说明）。
fn recover(why: &str) {
    let Some(app) = APP.get() else { return };
    let st = state(app);
    if st.capture.is_busy()
        || st.longshot.is_active()
        || crate::gif_record::is_active()
        || crate::capture::record_prep::is_active()
    {
        tracing::warn!(why, "该自动重启了，但正在截图 / 录屏，先不重启");
        return;
    }
    if marker_age(app).is_some_and(|age| age < RESTART_GAP) {
        tracing::error!(
            why,
            "刚自动重启过还是不行，不再自动重启；请手动重启 DATO OCR"
        );
        return;
    }
    if let Err(err) = std::fs::write(marker(app), b"") {
        // 记不下来就不重启：下次启动认不出"刚重启过"，万一还是不行会反复重启
        tracing::error!(why, "该自动重启了，但写不了标记文件，不重启：{err}");
        return;
    }
    tracing::error!(why, "界面建不出来，自动重启 DATO OCR");
    FAILS.store(0, Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        // 让这次的日志先写出去
        std::thread::sleep(Duration::from_millis(300));
        app.restart();
    });
}

fn marker(app: &AppHandle) -> PathBuf {
    state(app).paths.logs().join(MARKER)
}

/// 上次自动重启到现在多久（没重启过就 None）
fn marker_age(app: &AppHandle) -> Option<Duration> {
    let modified = std::fs::metadata(marker(app)).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

#[cfg(windows)]
mod shared {
    use parking_lot::Mutex;
    use tauri::WebviewWindow;
    use webview2_com::BrowserProcessExitedEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment, ICoreWebView2Environment5,
        COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND, COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED,
    };
    use windows::core::Interface;

    struct Env(ICoreWebView2Environment);
    // SAFETY: 只在这里存着、取出来克隆一份（加引用计数）交给 Tauri 建窗口（Tauri 自己也是这么跨线程
    // 传环境的，见 `WebviewAttributes` 的 `unsafe impl Send`），真正调它的方法都在事件循环线程上。
    unsafe impl Send for Env {}

    static ENV: Mutex<Option<Env>> = Mutex::new(None);

    pub fn get() -> Option<ICoreWebView2Environment> {
        ENV.lock().as_ref().map(|e| e.0.clone())
    }

    pub fn forget() {
        if ENV.lock().take().is_some() {
            tracing::warn!("共用的网页环境建不出窗口了，丢掉，下次重新要一个");
        }
    }

    pub fn remember(window: &WebviewWindow) {
        if ENV.lock().is_some() {
            return;
        }
        let _ = window.with_webview(|webview| {
            let env = webview.environment();
            {
                let mut slot = ENV.lock();
                if slot.is_some() {
                    return;
                }
                *slot = Some(Env(env.clone()));
            }
            watch_browser(&env);
        });
    }

    /// 浏览器进程崩了（所有窗口的页面都跟着没了，光重新加载救不回来）：丢掉环境，自动重启。
    /// 正常退出（窗口全关了）只丢掉环境。在事件循环线程上调。
    fn watch_browser(env: &ICoreWebView2Environment) {
        let Ok(env5) = env.cast::<ICoreWebView2Environment5>() else {
            return;
        };
        let watched = env.clone();
        let handler = BrowserProcessExitedEventHandler::create(Box::new(move |_, args| {
            let mut kind = COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND::default();
            if let Some(args) = args {
                // SAFETY: WebView2 回调里，args 有效
                let _ = unsafe { args.BrowserProcessExitKind(&mut kind) };
            }
            {
                // 只认记下来的那个环境（之后换过新的就不管旧的了）
                let mut slot = ENV.lock();
                if slot.as_ref().is_some_and(|e| e.0 == watched) {
                    *slot = None;
                }
            }
            if kind == COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_FAILED {
                tracing::error!("网页的浏览器进程崩了");
                super::recover("网页的浏览器进程崩了");
            } else {
                tracing::info!("网页的浏览器进程退出了");
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: 事件循环线程上，env5 有效；处理器一直挂着（和环境同生命周期）
        if let Err(err) = unsafe { env5.add_BrowserProcessExited(&handler, &mut token) } {
            tracing::debug!("挂浏览器进程退出的通知失败：{err}");
        }
    }
}
