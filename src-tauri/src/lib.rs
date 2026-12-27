//! DATO OCR —— 截图 · 识字 · 翻译 · 剪贴板 · AI。（内部代号 chenocr）
//!
//! 启动顺序：
//! 1. `platform::init_process()`：声明 PMv2 DPI 感知（必须在任何窗口之前）
//! 2. `setup`：数据目录 → 日志 → 配置 → 数据库 → 全局状态 → 托盘 → 主窗口
//! 3. `RunEvent::Ready`：注册热键、预建遮罩/面板/toast 窗口、抓屏热身、剪贴板监听
//!    （窗口必须等 Ready 之后再建：`setup()` 里建的窗口拿不到 IPC 初始化脚本）

// 总纲 §6.2 禁止运行时路径上的 unwrap/expect，交给 clippy 拦。测试代码放行。
#![deny(clippy::unwrap_used, clippy::expect_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod ai;
mod apng;
mod brand_icon;
mod brand_ids;
mod capture;
mod cleanup;
mod clipboard;
mod code_hint;
mod commands;
mod crash_log;
mod editor;
mod error;
mod events;
mod gif_record;
mod hotkeys;
mod i18n;
mod i18n_en;
mod i18n_tw;
mod image_store;
mod imaging;
mod library;
mod lifecycle;
mod logging;
mod longshot;
mod maintenance;
mod mcp;
mod net;
mod ocr;
mod otp;
mod outside;
mod paths;
mod pin;
mod pin_live;
mod pin_zoom;
mod popmenu;
mod record_camera;
mod record_edit;
mod record_fx;
mod record_rescue;
mod platform;
mod settings;
mod spring;
mod startup_error;
mod state;
mod storage;
mod sync;
mod totp;
mod translate;
mod tray;
mod update;
mod upload;
mod watchdog;
mod web_watch;
mod webview_env;
mod wm;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
#[cfg(target_os = "macos")]
use tauri_plugin_autostart::MacosLauncher;

use crate::paths::AppPaths;
use crate::platform::SystemEvent;
use crate::settings::Settings;
use crate::state::{state, AppState};
use crate::storage::Db;

static APP: OnceLock<AppHandle> = OnceLock::new();

pub fn run() {
    // 是自己叫起来备识字模型的子进程：做完就在里面退出，后面的都不走
    #[cfg(target_os = "macos")]
    platform::warm_ocr_if_asked();
    // `--mcp`：给 AI 工具用的命令行桥接，不启动界面（见 mcp::bridge）
    if std::env::args().any(|a| a == "--mcp") {
        mcp::bridge::run();
        return;
    }
    if startup_error::show_if_asked() {
        return;
    }
    platform::init_process();

    // 测试实例（`CHENOCR_TEST_DATA_DIR`，数据放在别处）不参与单实例：可以和用户正在用的那个同时开着，
    // 拍说明用的截图、做自动化测试都不用先让用户退出。它也就收不到 `--action=` 这类转发。
    // 调试版再加 `CHENOCR_TEST_SINGLE=1` 就照样参与（用户的实例已经退出时）：用空数据跑自动化，
    // `--eval=` / `--action=` 也收得到，不碰用户的设置和钥匙串
    let single = std::env::var_os("CHENOCR_TEST_DATA_DIR").is_none()
        || (cfg!(debug_assertions) && std::env::var_os("CHENOCR_TEST_SINGLE").is_some());
    let builder = tauri::Builder::default();
    let builder = if single {
        builder
            // 单实例必须第一个注册：第二次启动只是把已有实例的主窗口叫出来。
            // `--page=settings:translate` 这样的参数可以直接跳到某一页（快捷方式、测试用）；
            // `--translate=文字` 在鼠标旁边弹出划词面板翻译这段文字（脚本、快捷指令、测试用）；
            // `--action=capture` 直接触发一个功能、`--action=cancel` 取消正在进行的截图，
            // 都不叫主窗口（快捷方式、脚本、自动化测试用）
            .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
                // 开机自启 / 静默启动撞上已经在跑的实例：什么都不做（不能把主窗口弹出来）
                if args.iter().any(|a| a == "--autostart" || a == "--hidden") {
                    return;
                }
                if cfg!(debug_assertions) {
                    if let Some(spec) = args.iter().find_map(|a| a.strip_prefix("--eval=")) {
                        debug_eval(app, spec);
                        return;
                    }
                    // `--demo=ocr:图片路径`：拿一张图片文件开一个识字任务（表格 / 公式识别的自动化测试用）
                    #[cfg(debug_assertions)]
                    if let Some(path) = args.iter().find_map(|a| a.strip_prefix("--demo=ocr:")) {
                        match imaging::load(std::path::Path::new(path)) {
                            Ok(image) => {
                                if let Err(err) = ocr::open_job(app, image, None, false) {
                                    tracing::warn!("--demo=ocr 打开失败：{err}");
                                }
                            }
                            Err(err) => tracing::warn!("--demo=ocr 读图失败：{err}"),
                        }
                        return;
                    }
                    // `--demo=editor:图片路径`：拿一张图片文件打开编辑窗口（自动打码、上传按钮的自动化测试用）
                    #[cfg(debug_assertions)]
                    if let Some(path) = args.iter().find_map(|a| a.strip_prefix("--demo=editor:")) {
                        let source = editor::Source { own_scale: None, ..editor::Source::shot(None, 1.0) };
                        if let Err(err) = imaging::load(std::path::Path::new(path)).and_then(|image| editor::open(app, image, source)) {
                            tracing::warn!("--demo=editor 失败：{err}");
                        }
                        return;
                    }
                    // `--demo=toast:openStorageSettings`：弹一条带按钮的提示条（动作名同 `wm::ToastAction` 的 camelCase）
                    #[cfg(debug_assertions)]
                    if let Some(name) = args.iter().find_map(|a| a.strip_prefix("--demo=toast:")) {
                        match serde_json::from_value::<wm::ToastAction>(serde_json::Value::String(name.into())) {
                            Ok(action) => wm::toast_action(app, "error", "测试：带按钮的提示条", action),
                            Err(err) => tracing::warn!("--demo=toast 动作名不对：{err}"),
                        }
                        return;
                    }
                    // `--demo=cleanup`：马上跑一轮定时清理（保留天数、存储上限）
                    #[cfg(debug_assertions)]
                    if args.iter().any(|a| a == "--demo=cleanup") {
                        let app = app.clone();
                        std::thread::spawn(move || cleanup::run_scheduled_now(&app));
                        return;
                    }
                    // `--demo=ocr-batch:路径1|路径2`：不经文件对话框开一批批量识字（原生对话框、拖放都没法自动化）
                    #[cfg(debug_assertions)]
                    if let Some(list) = args.iter().find_map(|a| a.strip_prefix("--demo=ocr-batch:")) {
                        let paths = list.split('|').filter(|p| !p.is_empty()).map(std::path::PathBuf::from).collect();
                        if let Err(err) = ocr::batch::start(app, paths) {
                            tracing::warn!("--demo=ocr-batch 失败：{err}");
                        }
                        return;
                    }
                    // `--demo=ocr-batch-export:txt|md:输出路径`：不经保存对话框，把这一批的结果按导出格式写到文件
                    #[cfg(debug_assertions)]
                    if let Some(spec) = args.iter().find_map(|a| a.strip_prefix("--demo=ocr-batch-export:")) {
                        if let Some((format, path)) = spec.split_once(':') {
                            let result = ocr::batch::export_content(format == "md")
                                .and_then(|text| std::fs::write(path, text).map_err(Into::into));
                            match result {
                                Ok(()) => tracing::info!(path, "--demo=ocr-batch-export 已写出"),
                                Err(err) => tracing::warn!("--demo=ocr-batch-export 失败：{err}"),
                            }
                        }
                        return;
                    }
                    // `--demo=drag:x0,y0,x1,y1,...`（全局点坐标）：真的鼠标事件在第一个点按下、拖过各点、在倒数第二个点松开，
                    // 马上挪到最后一个点（测拖放粘贴）
                    #[cfg(all(debug_assertions, target_os = "macos"))]
                    if let Some(p) = args.iter().find_map(|a| a.strip_prefix("--demo=drag:")) {
                        let v: Vec<f64> = p.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                        let points: Vec<(f64, f64)> = v.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                        std::thread::spawn(move || {
                            if let Err(err) = platform::debug_drag(&points) {
                                tracing::warn!("--demo=drag 失败：{err}");
                            }
                        });
                        return;
                    }
                    // `--demo=wheel:x,y,次数,每次的量,单位,间隔毫秒`：真的滚轮事件（量滚动流不流畅用）
                    #[cfg(all(debug_assertions, target_os = "macos"))]
                    if let Some(p) = args.iter().find_map(|a| a.strip_prefix("--demo=wheel:")) {
                        let v: Vec<f64> = p.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                        if v.len() >= 6 {
                            std::thread::spawn(move || {
                                if let Err(err) = platform::debug_wheel((v[0], v[1]), v[2] as u32, v[3] as i32, v[4] as u32, v[5] as u64) {
                                    tracing::warn!("--demo=wheel 失败：{err}");
                                }
                            });
                        }
                        return;
                    }
                    // `--demo=click:x,y,修饰`（全局点坐标）：带着修饰键点一下（⌘ 点选多张卡片对照用）
                    #[cfg(all(debug_assertions, target_os = "macos"))]
                    if let Some(p) = args.iter().find_map(|a| a.strip_prefix("--demo=click:")) {
                        let v: Vec<f64> = p.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                        if v.len() >= 3 {
                            std::thread::spawn(move || {
                                if let Err(err) = platform::debug_click((v[0], v[1]), v[2] as u64) {
                                    tracing::warn!("--demo=click 失败：{err}");
                                }
                            });
                        }
                        return;
                    }
                    // `--demo=key:键码,修饰`：真的按一下这个键（唤出别的程序对照界面用）
                    #[cfg(all(debug_assertions, target_os = "macos"))]
                    if let Some(p) = args.iter().find_map(|a| a.strip_prefix("--demo=key:")) {
                        let mut it = p.split(',').map(|s| s.trim().parse::<u64>().unwrap_or(0));
                        let (key, flags) = (it.next().unwrap_or(0) as u16, it.next().unwrap_or(0));
                        std::thread::spawn(move || {
                            if let Err(err) = platform::debug_key(key, flags) {
                                tracing::warn!("--demo=key 失败：{err}");
                            }
                        });
                        return;
                    }
                    // `--demo=popup:x,y`（屏幕物理像素）：在指定位置弹出划词面板
                    #[cfg(debug_assertions)]
                    if let Some(p) = args.iter().find_map(|a| a.strip_prefix("--demo=popup:")) {
                        if let Some((x, y)) = p.split_once(',') {
                            if let (Ok(x), Ok(y)) = (x.parse(), y.parse()) {
                                translate::selection::show_popup(
                                    app,
                                    "Apple chip".into(),
                                    Some((x, y)),
                                );
                            }
                        }
                        return;
                    }
                    // `--demo=selection`：一秒半后问前台程序选中了什么，写进日志（调划词判断用）
                    #[cfg(debug_assertions)]
                    if args.iter().any(|a| a == "--demo=selection") {
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(1500));
                            tracing::info!(result = %platform::probe_selection(), "前台程序的选中文字");
                        });
                        return;
                    }
                    // `--demo=selbtn` 或 `--demo=selbtn:x,y`（屏幕物理像素）：不用真的选字，把划词按钮亮出来看样子
                    #[cfg(debug_assertions)]
                    if let Some(spec) = args.iter().find_map(|a| a.strip_prefix("--demo=selbtn")) {
                        let at = spec.strip_prefix(':').and_then(|p| {
                            let (x, y) = p.split_once(',')?;
                            Some((x.parse().ok()?, y.parse().ok()?))
                        });
                        translate::selection::demo_button(app, at);
                        return;
                    }
                }
                if let Some(action) = args.iter().find_map(|a| a.strip_prefix("--action=")) {
                    match hotkeys::HotkeyAction::parse(action) {
                        Some(action) => hotkeys::dispatch(app, action),
                        None if action == "cancel" => capture::cancel_current(app),
                        None => tracing::warn!(action, "不认识的 --action"),
                    }
                    return;
                }
                if let Some(text) = args.iter().find_map(|a| a.strip_prefix("--translate=")) {
                    if !text.trim().is_empty() {
                        translate::selection::show_popup(app, text.to_string(), None);
                    }
                    return;
                }
                let page = args.iter().find_map(|a| a.strip_prefix("--page="));
                wm::show_main(app, page);
            }))
    } else {
        builder
    };
    let builder = builder
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(hotkeys::on_shortcut)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin({
            let autostart = tauri_plugin_autostart::Builder::new().args(["--autostart"]);
            #[cfg(target_os = "macos")]
            let autostart = autostart.macos_launcher(MacosLauncher::LaunchAgent);
            // 绿色版的自启项换个名字：和安装版同名的话，两边会互相改掉对方的
            if paths::portable_dir().is_some() {
                autostart.app_name("DATO OCR Portable").build()
            } else {
                autostart.build()
            }
        })
        .register_asynchronous_uri_scheme_protocol(image_store::SCHEME, image_store::handle)
        .setup(setup)
        .on_window_event(on_window_event);
    // macOS 内存紧张时会结束后台窗口的网页进程（常驻托盘挂久了最容易碰上）。Tauri 默认会重新加载，
    // 但不留痕迹；这里自己接管：记一笔、让按需建的窗口重新等页面报到，再重新加载
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(on_web_content_terminated);
    let builder = builder
        // 每个窗口的页面都按屏幕刷新率刷新（截图库滚动、拖贴图、划词面板，不止截图遮罩）。
        // 放在这里统一做，新加的窗口也不会漏
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                if let Some(window) = webview.get_webview_window(webview.label()) {
                    webview_env::remember(&window);
                    brand_icon::on_window(&window);
                    platform::unlock_frame_rate(&window);
                    platform::track_wheel(&window, wm::wheel_use(window.label()));
                    // 截图遮罩藏着时也要先画好下一次截图的画面，不能停；它藏起来时缩成 1×1 省内存
                    if !window.label().starts_with(capture::overlay::LABEL_PREFIX) {
                        platform::track_webview_idle(&window);
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::capture::capture_start,
            commands::capture::capture_session_info,
            commands::capture::capture_overlay_ready,
            commands::capture::capture_window_children,
            commands::capture::capture_finish,
            commands::capture::capture_cancel,
            commands::capture::capture_translate,
            commands::capture::clipboard_write_text,
            commands::capture::clipboard_read_text,
            commands::capture::longshot_set_regions,
            commands::capture::longshot_finish,
            commands::capture::longshot_abort,
            commands::capture::gif_set_regions,
            commands::capture::gif_set_capturable,
            commands::capture::capture_record_prep,
            commands::capture::record_prep_esc_ack,
            commands::capture::record_prep_start_ack,
            commands::capture::record_prep_closing,
            commands::capture::gif_finish,
            commands::capture::gif_move_to,
            commands::capture::record_glyphs,
            commands::capture::gif_cancel,
            commands::capture::record_edit_info,
            commands::capture::record_edit_save,
            commands::capture::record_edit_discard,
            commands::capture::media_access,
            commands::capture::media_request,
            commands::capture::camera_probe,
            commands::capture::longshot_undo,
            commands::capture::longshot_auto_scroll,
            commands::capture::pin_info,
            commands::capture::pin_ready,
            commands::capture::pin_close,
            commands::capture::pin_zoom_by,
            commands::capture::pin_opacity_by,
            commands::capture::pin_zoom_to,
            commands::capture::pin_resize_start,
            commands::capture::pin_set_opacity,
            commands::capture::pin_set_collapsed,
            commands::capture::pin_set_through,
            commands::system::web_pong,
            commands::capture::pin_close_all,
            commands::capture::pin_copy,
            commands::capture::pin_save,
            commands::capture::pin_ocr,
            commands::capture::pin_text,
            commands::capture::pin_scan_codes,
            commands::capture::pin_detect_structure,
            commands::capture::pin_table,
            commands::capture::pin_structure,
            commands::capture::pin_formula_regions,
            commands::capture::pin_region_style,
            commands::capture::popmenu_open,
            commands::capture::popmenu_items,
            commands::capture::popmenu_place,
            commands::capture::popmenu_pick,
            commands::capture::popmenu_close,
            commands::capture::pin_transform,
            commands::capture::pin_edit,
            commands::capture::pin_restore_last,
            commands::library::ocr_structure,
            commands::library::ocr_export_xlsx,
            commands::capture::clipboard_write_rich,
            commands::clipboard::clipboard_pin_image,
            commands::capture::capture_scan_codes,
            commands::capture::capture_structure,
            commands::capture::capture_elements_at,
            commands::capture::capture_elements_near,
            commands::capture::capture_detect_structure,
            commands::capture::capture_table,
            commands::capture::capture_formula_regions,
            commands::capture::capture_region_style,
            commands::capture::capture_record_glitch,
            commands::capture::capture_overlay_stray,
            commands::capture::capture_pin_color,
            commands::capture::editor_current,
            commands::capture::editor_finish,
            commands::capture::editor_done,
            commands::capture::editor_arranged,
            commands::capture::editor_drawn,
            commands::capture::editor_hand_over,
            commands::capture::editor_open_shot,
            commands::capture::capture_text_blocks,
            commands::capture::editor_text_blocks,
            commands::capture::upload_token_status,
            commands::capture::upload_token_set,
            commands::capture::upload_test,
            commands::clipboard::clipboard_query,
            commands::clipboard::clipboard_get,
            commands::clipboard::clipboard_stats,
            commands::clipboard::clipboard_gif_preview,
            commands::clipboard::clipboard_large_preview,
            commands::clipboard::clipboard_icon_colors,
            commands::clipboard::clipboard_file_icon,
            commands::clipboard::clipboard_smart_suggest,
            commands::clipboard::mail_codes_status,
            commands::clipboard::mail_codes_set_password,
            commands::clipboard::mail_codes_test,
            commands::clipboard::clipboard_preview_open,
            commands::clipboard::clipboard_preview_current,
            commands::clipboard::clipboard_preview_close,
            commands::clipboard::clipboard_paste,
            commands::clipboard::clipboard_paste_many,
            commands::clipboard::clipboard_copy,
            commands::clipboard::clipboard_copy_many,
            commands::clipboard::clipboard_peek_show,
            commands::clipboard::clipboard_peek_hide,
            commands::clipboard::clipboard_ghost_start,
            commands::clipboard::clipboard_ghost_end,
            commands::clipboard::clipboard_native_drag,
            commands::clipboard::clipboard_ghost_prepare,
            commands::clipboard::clipboard_peek_current,
            commands::clipboard::clipboard_drop_paste,
            commands::clipboard::clipboard_delete,
            commands::clipboard::clipboard_set_pinned,
            commands::clipboard::clipboard_set_favorite,
            commands::clipboard::clipboard_set_note,
            commands::clipboard::clipboard_set_group,
            commands::clipboard::clipboard_groups,
            commands::clipboard::clipboard_source_apps,
            commands::clipboard::clipboard_create_group,
            commands::clipboard::clipboard_rename_group,
            commands::clipboard::clipboard_set_group_color,
            commands::clipboard::clipboard_delete_group,
            commands::clipboard::clipboard_clear,
            commands::clipboard::clipboard_panel_hide,
            commands::clipboard::clipboard_open,
            commands::clipboard::clipboard_status,
            commands::clipboard::clipboard_pause,
            commands::clipboard::clipboard_resume,
            commands::clipboard::clipboard_queue_set,
            commands::clipboard::clipboard_queue_clear,
            commands::clipboard::clipboard_snippet_create,
            commands::clipboard::clipboard_snippet_update,
            commands::clipboard::clipboard_snippet_save,
            commands::clipboard::clipboard_snippet_reorder,
            commands::sync::sync_status,
            commands::sync::sync_approve,
            commands::sync::sync_remove_peer,
            commands::sync::sync_join,
            commands::sync::sync_cancel_join,
            commands::sync::sync_leave,
            commands::sync::sync_regenerate_code,
            commands::sync::sync_qr,
            commands::sync::sync_webdav_connect,
            commands::sync::sync_webdav_disconnect,
            commands::sync::sync_webdav_now,
            commands::sync::sync_webdav_devices,
            commands::code_hint::code_hint_current,
            commands::code_hint::code_hint_place,
            commands::code_hint::code_hint_reveal,
            commands::code_hint::code_hint_cover,
            commands::code_hint::code_hint_expand,
            commands::code_hint::code_hint_fill,
            commands::code_hint::code_hint_close,
            commands::totp::totp_list,
            commands::totp::totp_codes,
            commands::totp::totp_copy,
            commands::totp::totp_hotp_next,
            commands::totp::totp_import_open,
            commands::totp::totp_draft,
            commands::totp::totp_draft_forget,
            commands::totp::totp_scan_screen,
            commands::totp::totp_images_pick,
            commands::totp::totp_images_read,
            commands::totp::totp_images_paste,
            commands::totp::totp_add,
            commands::totp::totp_add_manual,
            commands::totp::totp_update,
            commands::totp::totp_reorder,
            commands::totp::totp_delete,
            commands::totp::totp_restore,
            commands::totp::totp_purge,
            commands::totp::totp_export,
            commands::totp::totp_backup_pick,
            commands::totp::totp_backup_import,
            commands::update::update_status,
            commands::update::update_check,
            commands::update::update_download,
            commands::update::update_cancel,
            commands::update::update_restart,
            commands::update::update_skip,
            commands::library::library_query,
            commands::library::library_delete,
            commands::library::library_set_favorite,
            commands::library::library_set_note,
            commands::library::library_copy,
            commands::library::library_copy_many,
            commands::library::library_drop_paste,
            commands::library::ocr_copy_many,
            commands::library::ocr_drop_paste,
            commands::library::library_pin,
            commands::library::library_save_as,
            commands::library::library_reveal,
            commands::library::library_ocr,
            commands::library::library_upload,
            commands::library::ocr_current_job,
            commands::library::ocr_rerun,
            commands::library::ocr_save_text,
            commands::library::ocr_status,
            commands::library::ocr_paddle_install,
            commands::library::ocr_paddle_remove,
            commands::library::ocr_latex_install,
            commands::library::ocr_latex_remove,
            commands::library::ocr_history,
            commands::library::ocr_open_record,
            commands::library::ocr_delete_record,
            commands::library::ocr_from_clip,
            commands::library::ocr_batch_pick,
            commands::library::ocr_batch_start_dropped,
            commands::library::ocr_batch_status,
            commands::library::ocr_batch_cancel,
            commands::library::ocr_batch_dismiss,
            commands::library::ocr_batch_export,
            commands::tools::translate_text,
            commands::tools::translate_providers,
            commands::tools::translate_field_values,
            commands::tools::translate_detect,
            commands::tools::translate_popup_text,
            commands::tools::translate_popup_input,
            commands::tools::selection_button_pressed,
            commands::tools::system_language,
            commands::tools::translate_popup_reserve,
            commands::tools::translate_popup_preview,
            commands::tools::translate_popup_hide,
            commands::tools::translate_press_end,
            commands::tools::translate_hold,
            commands::tools::spotlight_hide,
            commands::tools::ui_perf,
            commands::tools::translate_set_field,
            commands::tools::translate_history_save,
            commands::tools::translate_history_query,
            commands::tools::translate_history_get,
            commands::tools::translate_history_favorite,
            commands::tools::translate_history_delete,
            commands::tools::translate_history_clear,
            commands::tools::glossary_list,
            commands::tools::glossary_save,
            commands::tools::glossary_delete,
            commands::tools::glossary_import,
            commands::ai::ai_models,
            commands::ai::ai_antigravity_status,
            commands::ai::ai_chat,
            commands::ai::ai_cancel,
            commands::ai::ai_keys,
            commands::ai::ai_key_ids,
            commands::ai::ai_set_key,
            commands::ai::ai_open,
            commands::ai::ai_context,
            commands::ai::ai_attach_image,
            commands::ai::ai_release_images,
            commands::ai::ai_history_save,
            commands::ai::ai_history_list,
            commands::ai::ai_history_get,
            commands::ai::ai_history_rename,
            commands::ai::ai_history_delete,
            commands::ai::ai_history_clear,
            commands::system::settings_get,
            commands::system::settings_set,
            commands::system::settings_reset,
            commands::system::settings_export,
            commands::system::settings_import,
            commands::system::storage_usage,
            commands::system::storage_clean,
            commands::system::data_dir_change,
            commands::system::visuals_get,
            commands::system::hotkeys_status,
            commands::system::hotkeys_suspend,
            commands::system::hotkeys_resume,
            commands::system::hotkeys_defaults,
            commands::system::hotkey_validate,
            commands::system::secrets_status,
            commands::system::secret_set,
            commands::system::data_dir,
            commands::system::app_info,
            commands::system::open_data_folder,
            commands::system::open_url,
            commands::system::pick_directory,
            commands::system::show_main,
            commands::system::toast_hide,
            commands::system::toast_show,
            commands::system::toast_action_run,
            commands::system::toast_hit_area,
            commands::system::speak,
            commands::system::speak_stop,
            commands::system::speak_status,
            commands::system::speak_voices,
            commands::system::mcp_status,
            commands::system::mcp_regenerate_token,
            commands::system::window_set_bounds,
            commands::system::window_backdrop,
            commands::system::window_backdrop_fade,
            commands::system::window_glass_snapshot_ready,
            commands::system::window_is_foreground,
            commands::system::window_set_region,
            commands::system::permissions_status,
            commands::system::ui_language,
            commands::system::window_ready,
            commands::system::window_placement,
            commands::system::window_take_focus,
            commands::system::window_start_resize,
            commands::system::permission_request,
            commands::system::quit_app,
            commands::system::report_error,
        ]);

    // 这是 windows_subsystem = "windows" 的 GUI 进程，没有控制台，panic 信息进虚空。
    // 初始化失败时至少往日志里留一笔，再以非零码退出。
    let app = match builder.build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            tracing::error!("应用初始化失败：{err}");
            eprintln!("DATO OCR 初始化失败：{err}");
            std::process::exit(1);
        }
    };

    app.run(|app, event| match event {
        RunEvent::Ready => on_ready(app),
        // 所有窗口都关了也不退出：常驻托盘
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => shutdown(app),
        // macOS：主窗口关到菜单栏之后，点程序坞图标把它叫回来
        event if platform::is_reopen_event(&event) => wm::show_main(app, None),
        _ => {}
    });
}

/// 调试版专用：`--eval=窗口标签:脚本文件`，在指定窗口的页面里执行一段脚本。
///
/// 自动化测试用：macOS 上没有「辅助功能」权限就模拟不了鼠标键盘，只能在页面里合成指针事件；
/// 量拖动帧率也靠它。正式版里没有这个入口。
fn debug_eval(app: &AppHandle, spec: &str) {
    let Some((label, path)) = spec.split_once(':') else {
        tracing::warn!(spec, "--eval 的写法是 窗口标签:脚本文件");
        return;
    };
    let result = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|js| {
            app.get_webview_window(label)
                .ok_or_else(|| format!("没有窗口 {label}"))?
                .eval(js)
                .map_err(|e| e.to_string())
        });
    match result {
        Ok(()) => tracing::info!(label, path, "已执行调试脚本"),
        Err(err) => tracing::warn!(label, path, "执行调试脚本失败：{err}"),
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let _ = APP.set(handle.clone());

    let paths = AppPaths::resolve(&handle)?;
    // 先按系统语言定一次：第一次运行时设置的默认内容（AI 预设提示词）要按它生成
    i18n::set_language("system");
    let mut settings = Settings::load(&paths.settings_file());
    i18n::set_language(&settings.general.language);
    // 没改过的 AI 默认提示词跟着界面语言走（系统语言变了、或者上次是另一种语言）
    settings.ai.follow_language(i18n::english());
    let log_guard = logging::init(&paths.logs(), false);
    tracing::info!(version = %app.package_info().version, data = %paths.root().display(), "DATO OCR 启动");
    // 读配置在日志初始化之前，那时的警告（解析失败退回默认值等）这里补记进日志
    for warning in settings::take_load_warnings() {
        tracing::warn!("{warning}");
    }
    if let Some(old) = &paths.migrated_from {
        tracing::info!(from = %old.display(), "已把旧数据目录搬到新位置");
    }
    match &paths.relocated {
        Some(Ok(from)) => tracing::info!(from = %from.display(), to = %paths.root().display(), "按设置搬了数据位置"),
        Some(Err(err)) => tracing::error!("搬数据位置失败，继续用原来的：{err}"),
        None => {}
    }
    if let Err(err) = paths.reset_temp() {
        tracing::warn!("清空 temp 目录失败：{err}");
    }

    let db = match Db::open_waiting(&paths.db_file()) {
        Ok(db) => db,
        // 一直被别的进程占着、磁盘满了：库没坏，不能挪走重建。这次不启动，腾出地方再开还是原来的
        Err(err) if storage::trouble(&err).is_some() => dont_start(&err, &paths, log_guard),
        Err(err) => {
            // 库坏了不能让应用起不来：挪到一边，建个新的
            tracing::error!("打开数据库失败，改名保留后重建：{err}");
            let stamp = chrono::Local::now().format("%Y%m%d%H%M%S").to_string();
            let db_file = paths.db_file();
            let broken = db_file.with_extension(format!("db.broken.{stamp}"));
            if let Err(e) = std::fs::rename(&db_file, &broken) {
                tracing::error!("改名保留坏数据库失败：{e}");
            }
            // WAL 模式下没合并进主文件的改动在 -wal 里：要和主文件一起挪走才救得回来；
            // 留在原地的话，新建的空库还会把它当成自己的日志去回放
            for suffix in ["-wal", "-shm"] {
                let mut side = db_file.clone().into_os_string();
                side.push(suffix);
                let side = std::path::PathBuf::from(side);
                if side.exists() {
                    let mut to = broken.clone().into_os_string();
                    to.push(suffix);
                    if let Err(e) = std::fs::rename(&side, std::path::PathBuf::from(to)) {
                        tracing::error!(file = %side.display(), "改名保留数据库日志文件失败：{e}");
                    }
                }
            }
            // 空库里没有引用：这次启动别让后台维护把文件当孤儿删光
            maintenance::DB_REBUILT.store(true, Ordering::Relaxed);
            match Db::open(&db_file) {
                Ok(db) => db,
                Err(err) => dont_start(&err, &paths, log_guard),
            }
        }
    };

    // asset 协议（页面里显示剪贴板 / 截图 / 识字的图片、播放录制临时文件）只放开实际数据目录下
    // 这几个子目录。tauri.conf.json 里只能写默认位置；用户改过数据位置、测试实例、
    // 旧目录这次没改名成功时，实际目录都不在那份静态作用域里，要在这里按实际 root 补上
    {
        let scope = app.asset_protocol_scope();
        // ai：AI 对话历史里存下来的图（`commands::ai::HISTORY_DIR`）
        for sub in ["clipboard", "screenshots", "ocr", "app-icons", "temp", "ai"] {
            if let Err(err) = scope.allow_directory(paths.root().join(sub), true) {
                tracing::warn!(sub, "放开 asset 协议目录失败：{err}");
            }
        }
    }

    app.manage(AppState::new(paths, settings, db, log_guard));
    // macOS：密钥表的加解密要先从钥匙串取主密钥，可能弹框等用户点。取密钥时已经不拿数据库锁了
    // （见 storage/secrets.rs），但当时在做的那件事还是得等它。存过密钥的话，启动时先在后台线程取一次，
    // 弹框在这里弹、结果缓存下来（失败也会短时间缓存，不连着弹）
    #[cfg(target_os = "macos")]
    {
        let ui = handle.clone();
        std::thread::spawn(move || {
            let has_secrets = state(&ui).db.with(|c| {
                Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM secrets)", [], |r| r.get::<_, bool>(0))?)
            });
            if has_secrets.unwrap_or(false) {
                // 空密文必然"格式不对"，只为让它先走一遍取主密钥；结果不要
                let _ = platform::unprotect(&[]);
            }
        });
    }
    tray::build(&handle)?;
    #[cfg(target_os = "macos")]
    if let Err(err) = own_quit_item(&handle) {
        tracing::warn!("换不了应用菜单里的「退出」：{err}");
    }
    Ok(())
}

/// 数据库打不开，这次不启动：告诉用户为什么，然后马上退出。
/// 不把错误交回给 Tauri：它拿到就 panic，macOS 上还会弹「意外退出」的崩溃报告
fn dont_start(err: &error::AppError, paths: &AppPaths, log: Option<tracing_appender::non_blocking::WorkerGuard>) -> ! {
    tracing::error!("数据库打不开，不启动了：{err}");
    startup_error::tell(storage::trouble(err).unwrap_or(storage::Trouble::Disk), paths.root());
    // 日志是另一条线程写的，丢掉它才会写完
    drop(log);
    std::process::exit(1)
}

/// 应用菜单里的「退出」（⌘Q）默认当场结束程序，不经过 [`quit`]：在剪辑窗口里按一下，刚录的那段就没了。
/// 换成我们自己的一项，字和快捷键照旧，点了和托盘菜单里的「退出」走同一条路（菜单事件是全局的，由 `tray::run` 接）
#[cfg(target_os = "macos")]
fn own_quit_item(app: &AppHandle) -> tauri::Result<()> {
    let Some(menu) = app.menu() else { return Ok(()) };
    let items = menu.items()?;
    let Some(first) = items.first().and_then(|i| i.as_submenu()) else { return Ok(()) };
    // Tauri 的默认菜单，第一组的最后一项就是「退出」
    let Some(old) = first.items()?.pop() else { return Ok(()) };
    let Some(text) = old.as_predefined_menuitem().map(|i| i.text()).transpose()? else { return Ok(()) };
    first.remove(&old)?;
    first.append(&tauri::menu::MenuItem::with_id(app, "quit", text, true, Some("CmdOrCtrl+Q"))?)
}

fn on_ready(app: &AppHandle) {
    // 刚因为界面坏了自动重启过：先等旧的网页浏览器进程退干净，再建任何窗口（见 webview_env）
    webview_env::settle_after_restart(app);
    let statuses = hotkeys::register_all(app);
    if statuses.iter().any(|s| !s.ok) {
        // 刚退出的旧实例可能还没释放热键（开发时重启、自动更新后重启都会遇到），过一会儿再试一次
        let retry = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let ui = retry.clone();
            let _ = retry.run_on_main_thread(move || {
                hotkeys::register_all(&ui);
            });
        });
    }
    // 预建按下快捷键 / 选中文字就要立刻出来的：截图遮罩、剪贴板面板（划词小圆点在
    // `reconfigure` 里按设置建）。别的窗口用到才建、闲置一阵就释放，见 lifecycle.rs
    capture::overlay::prewarm(app);
    clipboard::panel::prewarm(app);
    lifecycle::start(app);
    translate::selection::reconfigure(app);
    clipboard::start(app);
    sync::start(app);
    otp::start(app);
    totp::start(app);
    code_hint::reconfigure(app);
    let ui = app.clone();
    std::thread::spawn(move || mcp::reconfigure(&ui));
    update::start(app);
    brand_icon::start(app);
    platform::watch_system_events(on_system_event);
    let general = state(app).settings().general;
    platform::set_wheel_feel(general.smooth_scroll, general.scroll_speed);
    platform::install_wheel();
    platform::pins::on_input(pin_live::input);
    watchdog::start(app, state(app).paths.logs());
    web_watch::start(app);
    webview_env::init(app);
    editor::report_lost(app);
    #[cfg(debug_assertions)]
    watchdog::run_demo(app);
    let accurate = state(app).settings.read().capture.accurate_grab;
    std::thread::spawn(move || platform::warm_up_capture(accurate));
    #[cfg(target_os = "macos")]
    platform::warm_ocr(ocr_warm_stamp(app), app.package_info().version.to_string());
    maintenance::spawn(app);
    cleanup::spawn_schedule(app);
    wm::report_relocation(app);
    record_rescue::start(app);
    let ui = app.clone();
    std::thread::spawn(move || after_rename(&ui));

    platform::apply_theme(app, &state(app).settings.read().appearance.theme);
    // 开机自启时安静地待在托盘里（主窗口不建，用到才建）；手动启动时显示主窗口
    let silent = std::env::args().any(|a| a == "--autostart" || a == "--hidden");
    if silent {
        platform::after_silent_start();
    } else {
        wm::show_main(app, None);
    }
}

/// 记着识字模型给哪一版备过的小文件。放缓存目录：系统编译好的模型也在那儿，用户清缓存时一起没了，下次启动就会重新备。
/// 测试实例放自己的数据目录，不改用户那份
#[cfg(target_os = "macos")]
fn ocr_warm_stamp(app: &AppHandle) -> std::path::PathBuf {
    let cache = app.path().app_cache_dir().ok().filter(|_| std::env::var_os("CHENOCR_TEST_DATA_DIR").is_none());
    cache.unwrap_or_else(|| state(app).paths.root().to_path_buf()).join("ocr-warm")
}

/// 品牌从 DATO COR 改名为 DATO OCR 之后要补的事（每次启动都检查，做过了就什么都不动）：
/// - 用默认保存位置的：图片\DATO COR 改名成 图片\DATO OCR
/// - 开机自启项按产品名登记，旧名字那一项删掉；设置里开着自启的，用新名字重新登记
fn after_rename(app: &AppHandle) {
    use tauri_plugin_autostart::ManagerExt;
    // 测试实例（数据放在别处）不碰用户真正的图片文件夹和开机自启项
    if std::env::var_os("CHENOCR_TEST_DATA_DIR").is_some() {
        return;
    }
    let settings = state(app).settings();
    capture::migrate_save_directory(&settings.capture);
    if platform::remove_autostart_entry("DATO COR") && settings.general.auto_start {
        if let Err(err) = app.autolaunch().enable() {
            tracing::warn!("改名后重新登记开机自启失败：{err}");
        }
    }
}

/// 系统事件回调（在系统事件线程上，必须立刻返回）。
fn on_system_event(event: SystemEvent) {
    static WARMING: AtomicBool = AtomicBool::new(false);
    let Some(app) = APP.get() else { return };
    match event {
        SystemEvent::DisplayChanged | SystemEvent::Resumed => {
            #[cfg(windows)]
            {
                let ui = app.clone();
                let _ = app.run_on_main_thread(move || tray::icon_changed(&ui));
            }
            // 插拔屏 / 改分辨率 / 睡眠唤醒后 GPU 侧的抓屏热身状态可能已经没了，
            // 首次 F1 会悄悄慢回 137ms。重新热一次；多个连续事件只热一次。
            if WARMING
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                let accurate = state(app).settings.read().capture.accurate_grab;
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(800));
                    platform::warm_up_capture(accurate);
                    WARMING.store(false, Ordering::SeqCst);
                });
            }
            if event == SystemEvent::Resumed {
                tracing::info!("系统从睡眠中唤醒");
                // 睡了一觉，邮箱那条连接多半已经断了：关掉让它马上重连，别等到超时
                otp::mail::kick();
                // 局域网同步找主机的间隔可能已经退避到很长：醒来马上再找一次
                sync::resume(app);
                // 睡前、刚醒来网还没通时翻译失败过的源，不用等暂停到期
                translate::forget_failures();
            }
            if event == SystemEvent::DisplayChanged {
                schedule_overlay_prewarm(app);
            }
        }
        SystemEvent::ThemeChanged => {
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || {
                wm::refresh_visuals(&ui);
                if platform::brand_icon::refresh_taskbar(&ui, brand_icon::chosen(&ui)) {
                    tray::icon_changed(&ui);
                }
            });
        }
        SystemEvent::SessionEnding => webview_env::session_ending(),
    }
}

/// 某个窗口的网页进程没了（系统回收内存、网页进程崩溃）。在主线程上、WebKit 的回调里被调用。
#[cfg(target_os = "macos")]
fn on_web_content_terminated(webview: &tauri::Webview) {
    let label = webview.label().to_string();
    // 连着崩的隔一阵再来，越崩等得越久：一加载就崩的页面不停地重来，费电又发热
    let (times, wait) = web_watch::crashed(&label);
    tracing::warn!(%label, times, wait_ms = wait.as_millis() as u64, "窗口的网页进程没了，重新加载页面");
    // 页面重新加载完会再报到；这之前发给它的事件它收不到，按需建的窗口要重新等
    lifecycle::forget(&label);
    // 别在 WebKit 的回调里同步重载（Tauri 默认的处理也是先试着借窗口表、借不到就放弃），稍后走事件循环
    let webview = webview.clone();
    std::thread::spawn(move || {
        // 正在录、录制准备中的那块屏：页面重新加载后不认识旧会话，先把录制停下保存、录制框收掉；
        // 截图时连着崩的，也别让死了的遮罩盖着屏幕等
        capture::overlay_process_gone(webview.app_handle(), &label, wait);
        std::thread::sleep(wait);
        if !web_watch::reload_due(&label) {
            return;
        }
        if let Err(err) = webview.reload() {
            tracing::error!(%label, "重新加载页面失败：{err}");
        }
    });
}

/// 屏幕参数一变就重建遮罩太勤了：菜单栏 / 程序坞出现消失、切全屏空间时，系统一秒连发几十次。
/// 停下 400ms 后才重建一次，而且只在显示器的数量、位置、大小、缩放真的变了时才做。
fn schedule_overlay_prewarm(app: &AppHandle) {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static LAST: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);
    let id = SEQ.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        if SEQ.load(Ordering::SeqCst) != id {
            return;
        }
        let layout = platform::list_monitors()
            .map(|ms| {
                ms.iter()
                    .map(|m| format!("{}:{:?}:{}", m.id, m.bounds, m.scale_factor))
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .unwrap_or_default();
        {
            let mut last = LAST.lock();
            if last.as_deref() == Some(layout.as_str()) {
                return;
            }
            *last = Some(layout);
        }
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || capture::overlay::prewarm(&ui));
    });
}

fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    let label = window.label();
    // 往主窗口拖文件：识字记录页拿去批量识字，两步验证页拿去认二维码。各发各的事件，哪一页开着哪一页接
    if let WindowEvent::DragDrop(drag) = event {
        if label == wm::MAIN {
            ocr::batch::on_main_drag(window.app_handle(), drag);
            totp::images::on_main_drag(window.app_handle(), drag);
        }
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        match label {
            wm::MAIN => {
                let app = window.app_handle();
                if state(app).settings.read().general.close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    quit(app);
                }
            }
            // 识字窗口、AI 窗口复用，关闭 = 隐藏（AI 窗口里的对话还留着）
            ocr::WINDOW | ai::WINDOW => {
                api.prevent_close();
                let _ = window.hide();
            }
            editor::WINDOW => {
                api.prevent_close();
                editor::close(window.app_handle());
            }
            _ => {}
        }
    }
    if let WindowEvent::Focused(true) = event {
        capture::keep_keyboard(window.app_handle(), label);
    }
    if let WindowEvent::ScaleFactorChanged { .. } = event {
        #[cfg(windows)]
        if let Some(view) = window.app_handle().get_webview_window(label) {
            brand_icon::on_window(&view);
        }
        if label.starts_with(pin::LABEL_PREFIX) {
            pin_live::screen_changed(window.app_handle(), label);
        }
    }
    if let WindowEvent::Destroyed = event {
        lifecycle::forget(label);
        if label.starts_with(pin::LABEL_PREFIX) {
            pin::close(window.app_handle(), label);
        }
    }
}

/// 退出时录像最多等这么久存好：长的视频要重新导出一遍，几分钟也是有的。不想等的再点一次退出就马上走
const SAVE_BEFORE_QUIT: Duration = Duration::from_secs(10 * 60);

/// 正等着录像存好、存好就退出
static QUITTING: AtomicBool = AtomicBool::new(false);

pub(crate) fn quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

/// 录像都存好了没有。还在录的先停下，剪辑窗口里没处理的按原样存（和直接关掉剪辑窗口一样）
fn recordings_saved(app: &AppHandle) -> bool {
    gif_record::finish();
    record_edit::keep_pending(app);
    // "正在保存"头尾各看一次：一段录像会从它挪到"等着剪辑"，也会从"等着剪辑"挪回来，只看一次可能正好两头都没看见
    !(gif_record::is_active()
        || webview_env::is_encoding()
        || record_edit::has_pending()
        || webview_env::is_encoding())
}

/// 截图库最多等这么久：存一张大图一两秒。磁盘不动了也不能一直退不出去
const LIBRARY_BEFORE_QUIT: Duration = Duration::from_secs(10);

/// 等截图库过了这么久还没走，跟用户说一声在等什么
const SAY_WAITING: Duration = Duration::from_secs(1);

/// 用户要退出，现在该怎么办
#[derive(Debug, PartialEq, Eq)]
enum QuitStep {
    Leave,
    /// 有东西没存好，等它
    Wait,
    /// 已经在等了，这一下不用理
    Ignore,
}

/// `recording`：录像没存好；`library`：截图库还在写；`waiting`：之前已经点过退出、正在等
fn quit_step(recording: bool, library: bool, waiting: bool) -> QuitStep {
    match (recording, library, waiting) {
        (true, _, false) | (false, true, false) => QuitStep::Wait,
        // 等录像时提示过「不想等就再点一次」。截图库只要一两秒，没提示过，连按两下 ⌘Q 不能算不想等
        (false, true, true) => QuitStep::Ignore,
        (true, _, true) | (false, false, _) => QuitStep::Leave,
    }
}

/// 退出。哪个线程都能调。
///
/// 录像要先存好：直接走的话，还在录、还在写的那一段就没了；已经录完的要等下次启动才搬到保存位置
/// （见 `record_rescue`），剪过的也只剩原样。排好还没输出的拼图、刚截完还在往截图库里写的也要等。
/// 等的时候界面照常能用（不在主线程上等）。拼图没存成就先不退，提醒过还点才走
pub(crate) fn quit(app: &AppHandle) {
    let told = editor::told_before_quit();
    // 刚提醒完，用户还没看到：这是连按两下的第二下
    if told == editor::Told::JustNow {
        return;
    }
    let anyway = told == editor::Told::Again;
    // 已经在等的话不用再存：等的那边走之前会照最后的样子存
    if !quitting() {
        editor::keep_before_quit(app);
    }
    let recording = !recordings_saved(app);
    let step = quit_step(recording, library::is_writing(), quitting());
    if step == QuitStep::Ignore {
        return;
    }
    if step == QuitStep::Wait && !QUITTING.swap(true, Ordering::SeqCst) {
        let ui = app.clone();
        let waiting = std::thread::Builder::new()
            .name("quit-save".into())
            .spawn(move || {
                let started = Instant::now();
                let mut saved = recordings_saved(&ui);
                while !saved && started.elapsed() < SAVE_BEFORE_QUIT {
                    std::thread::sleep(Duration::from_millis(100));
                    saved = recordings_saved(&ui);
                }
                // 等录像的这几分钟里可能又排了一张拼图，或者接着改了刚才那张
                if recording {
                    editor::keep_before_quit(&ui);
                }
                let library_from = Instant::now();
                let mut said = recording;
                while library::is_writing() && library_from.elapsed() < LIBRARY_BEFORE_QUIT {
                    if !said && library_from.elapsed() > SAY_WAITING {
                        said = true;
                        wm::toast(&ui, "info", "正在存进截图库，存好就退出");
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if !anyway && editor::hold_quit(&ui) {
                    QUITTING.store(false, Ordering::SeqCst);
                    return;
                }
                tracing::info!(
                    saved,
                    library = !library::is_writing(),
                    waited_ms = started.elapsed().as_millis() as u64,
                    "录像、截图库存好了才退出"
                );
                leave(&ui);
            });
        if waiting.is_ok() {
            if recording {
                wm::toast(app, "info", "正在保存录制，存好就退出。不想等就再点一次退出");
            }
            return;
        }
    }
    if !anyway && editor::hold_quit(app) {
        return;
    }
    leave(app);
}

fn leave(app: &AppHandle) {
    shutdown(app);
    app.exit(0);
}

fn shutdown(app: &AppHandle) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(st) = app.try_state::<AppState>() {
        // 退出时必须杀掉识字子进程，防止残留
        st.ocr.shutdown();
        // 删掉 mcp.json：命令行桥接就知道 DATO OCR 没在运行，不会去连一个没人听的端口
        let _ = std::fs::remove_file(st.paths.mcp_file());
    }
    code_hint::shutdown();
    tracing::info!("DATO OCR 退出");
}

#[cfg(test)]
mod tests {
    use super::{quit_step, QuitStep};

    #[test]
    fn quitting_waits_for_what_is_still_being_saved() {
        assert_eq!(quit_step(false, false, false), QuitStep::Leave);
        assert_eq!(quit_step(true, false, false), QuitStep::Wait);
        assert_eq!(quit_step(false, true, false), QuitStep::Wait);
        // 等录像时再点一次就是不想等；截图库只要一两秒，连按 ⌘Q 不能把它打断
        assert_eq!(quit_step(true, true, true), QuitStep::Leave);
        assert_eq!(quit_step(false, true, true), QuitStep::Ignore);
        assert_eq!(quit_step(false, false, true), QuitStep::Leave);
    }
}
