//! 输入模拟与焦点还原（规格 05 §3.4、07 §4.5）。

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, POINT};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetAsyncKeyState, GetFocus, IsWindowEnabled, MapVirtualKeyW, SendInput, SetFocus,
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LCONTROL, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_MENU, VK_NUMPAD0, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics,
    GetWindowThreadProcessId, IsChild, IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, SetCursorPos,
    SetForegroundWindow, ShowWindow, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_RESTORE, GUITHREADINFO,
};

use super::util::{handle_of, hwnd};
use crate::error::{AppError, AppResult};
use crate::platform::fields::Typed;
use crate::platform::WindowHandle;

pub fn cursor_position() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    // SAFETY: 输出到栈上的 POINT。
    unsafe { GetCursorPos(&mut p).ok()? };
    Some((p.x, p.y))
}

/// 只记住输入控件的句柄，不读文字。焦点可能在浏览器、聊天窗口内层的子窗口。
pub fn focused_child(window: WindowHandle) -> Option<WindowHandle> {
    let target = hwnd(window.0);
    let mut gui = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: 只查目标线程当前的焦点，窗口已销毁或没有子控件时不记录。
    unsafe {
        let thread = GetWindowThreadProcessId(target, None);
        if thread == 0 || GetGUIThreadInfo(thread, &mut gui).is_err() {
            return None;
        }
        IsChild(target, gui.hwndFocus).as_bool().then(|| WindowHandle(handle_of(gui.hwndFocus)))
    }
}

pub fn focus_window(window: WindowHandle) -> AppResult<()> {
    restore_focus(window, None)
}

/// 优先让应用自己恢复输入焦点。对外层窗口强行 SetFocus 会把键盘从输入框移走，
/// 即使剪贴板一直有图，反复 Ctrl+V 也只会发给外框。
pub fn restore_focus(window: WindowHandle, child: Option<WindowHandle>) -> AppResult<()> {
    let target = hwnd(window.0);
    // SAFETY: 所有调用都容忍目标窗口已经销毁（返回失败而不是 UB）。
    unsafe {
        if !IsWindow(Some(target)).as_bool() {
            return Err(AppError::msg("目标窗口已关闭"));
        }
        // 目标或前台程序"未响应"时，挂输入队列、SetFocus、还原最小化都会同步等它处理消息，
        // 这里跑在 UI 线程上，会把我们一起拖死。只做不阻塞的 SetForegroundWindow，拿不到焦点就算了
        let fg = GetForegroundWindow();
        if fg == target && (child.is_none() || focused_child(window).is_some()) {
            return Ok(());
        }
        if IsHungAppWindow(target).as_bool() || (!fg.is_invalid() && IsHungAppWindow(fg).as_bool()) {
            tracing::debug!("目标或前台窗口未响应，跳过挂输入队列");
            let _ = SetForegroundWindow(target);
            return Ok(());
        }
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }
        // 常见情况：遮罩刚收起，有权限直接还原前台。避免不必要的输入队列挂接。
        if fg != target && SetForegroundWindow(target).as_bool()
            && (child.is_none() || focused_child(window).is_some())
        {
            return Ok(());
        }
        let fg = GetForegroundWindow();
        let current = GetCurrentThreadId();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let target_thread = GetWindowThreadProcessId(target, None);

        let attach_fg = fg_thread != 0 && fg_thread != current;
        let attach_target =
            target_thread != 0 && target_thread != current && target_thread != fg_thread;
        if attach_fg {
            let _ = AttachThreadInput(current, fg_thread, true);
        }
        if attach_target {
            let _ = AttachThreadInput(current, target_thread, true);
        }
        let ok = fg == target || {
            let _ = BringWindowToTop(target);
            SetForegroundWindow(target).as_bool()
        };
        // 激活窗口切换期间 GetForegroundWindow 可以暂时为空。只对本输入队列
        // 已激活的目标恢复控件，不对其他应用调用 SetFocus。
        if GetActiveWindow() == target {
            if let Some(saved) = child {
                let saved = hwnd(saved.0);
                // 用户可能已换了输入框，或页面刷新把旧控件销毁了。
                let current = GetFocus();
                if (current.is_invalid() || current == target)
                    && IsChild(target, saved).as_bool()
                    && IsWindowVisible(saved).as_bool()
                    && IsWindowEnabled(saved).as_bool()
                {
                    let _ = SetFocus(Some(saved));
                }
            }
        }
        if attach_target {
            let _ = AttachThreadInput(current, target_thread, false);
        }
        if attach_fg {
            let _ = AttachThreadInput(current, fg_thread, false);
        }
        if !ok {
            tracing::debug!("SetForegroundWindow 未成功，目标窗口可能拿不到焦点");
        }
    }
    Ok(())
}

/// 只切前台，不挂输入队列、不调 `SetFocus`、不还原最小化：这几样都会同步等对方处理消息
/// （见 `platform::hand_over_focus`）
pub fn hand_over_focus(window: WindowHandle) -> AppResult<()> {
    let target = hwnd(window.0);
    // SAFETY: 两个调用都容忍目标窗口已经销毁（返回失败而不是 UB）。
    unsafe {
        if !IsWindow(Some(target)).as_bool() {
            return Err(AppError::msg("目标窗口已关闭"));
        }
        if !SetForegroundWindow(target).as_bool() {
            tracing::debug!("开始录制：没能切到选区下面的窗口，它可能拿不到焦点");
        }
    }
    Ok(())
}

/// 长截图：滚轮发给有焦点的窗口（"滚动非活动窗口"关闭的系统上尤其如此），所以把焦点交过去。
pub fn route_scroll_to(window: WindowHandle) -> AppResult<()> {
    focus_window(window)
}

/// 我们自己用 SendInput 发的鼠标事件都带这个 `dwExtraInfo`（"DATO"），低级钩子据此认出来，
/// 不当成用户的操作。只看 `LLMHF_INJECTED` 不够：触控板、鼠标驱动（罗技之类）发的滚轮也带这个标志
pub const SYNTH_MARK: usize = 0x4441_544F;
/// 一格滚轮
const WHEEL_DELTA: i32 = 120;

/// 发合成滚轮不需要额外权限（目标是管理员权限窗口时会被 UIPI 静默拦下，上层靠"滚不动"发现）
pub fn can_synthesize_scroll(_prompt: bool) -> bool {
    true
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                // 滚轮量是有符号的，按位原样放进 u32
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SYNTH_MARK,
            },
        },
    }
}

/// 把指针挪到屏幕物理坐标 `(x, y)` 的绝对移动（按整个虚拟桌面归一化到 0..=65535）
fn move_to(x: i32, y: i32) -> INPUT {
    // SAFETY: 纯查询。
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let norm = |v: i32, origin: i32, size: i32| {
        ((i64::from(v - origin) * 65535) / i64::from((size - 1).max(1))).clamp(0, 65535) as i32
    };
    mouse_input(
        norm(x, vx, vw),
        norm(y, vy, vh),
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )
}

/// 长截图自动滚动：在屏幕物理坐标 `at` 处滚 `delta`（WHEEL_DELTA 单位，负数 = 往下看）。
///
/// SendInput 的滚轮总是发给指针所在的窗口（"滚动非活动窗口"关掉时发给焦点窗口，长截图开始时
/// 已经把焦点交给目标了），所以：指针在 `region`（选区）里就原地滚；不在的话只能在同一次
/// SendInput 里"挪到 `at` → 滚 → 挪回原处"（同一批输入不会和用户的真实输入交错），指针会
/// 瞬间跳一下再回来。挪回去的绝对坐标归一化有舍入，最后再用 SetCursorPos 精确放回。
pub fn synthesize_scroll(
    at: (i32, i32),
    region: crate::platform::PhysicalRect,
    delta: i32,
) -> AppResult<()> {
    let away = cursor_position().filter(|&(x, y)| !region.contains_point(x, y));
    let mut inputs = Vec::new();
    if away.is_some() {
        inputs.push(move_to(at.0, at.1));
    }
    // 一格一格发：老程序只认整格，给一个大的量有的会截断
    let sign = delta.signum();
    let mut left = delta.abs();
    while left > 0 {
        let part = left.min(WHEEL_DELTA);
        left -= part;
        inputs.push(mouse_input(0, 0, part * sign, MOUSEEVENTF_WHEEL));
    }
    if let Some((x, y)) = away {
        inputs.push(move_to(x, y));
    }
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: 输入数组和结构体大小都如实传入。
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(AppError::msg("模拟滚动被系统拦截（目标可能是管理员权限窗口）"));
    }
    if let Some((x, y)) = away {
        // 等这批输入处理完再校正；用户这期间已经挪远了就不去抢指针
        std::thread::sleep(Duration::from_millis(15));
        if let Some((cx, cy)) = cursor_position() {
            if (cx - x).abs() <= 2 && (cy - y).abs() <= 2 && (cx, cy) != (x, y) {
                // SAFETY: 只是挪鼠标指针
                let _ = unsafe { SetCursorPos(x, y) };
            }
        }
    }
    Ok(())
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 给所有当前按着的修饰键发 keyup。用户按 Alt+V 唤出面板后可能还没松开 Alt，
/// 这时直接发 Ctrl+V 会变成 Ctrl+Alt+V。
const MENU_MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

fn release_modifiers() {
    let modifiers = [
        VK_MENU,
        VK_LMENU,
        VK_RMENU,
        VK_CONTROL,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_SHIFT,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LWIN,
        VK_RWIN,
    ];
    let held: Vec<VIRTUAL_KEY> = modifiers
        .iter()
        // SAFETY: 纯查询。最高位为 1 表示按下。
        .filter(|vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) } as u16 & 0x8000 != 0)
        .copied()
        .collect();
    let mut pressed: Vec<INPUT> = Vec::new();
    if held
        .iter()
        .any(|vk| matches!(*vk, VK_MENU | VK_LMENU | VK_RMENU))
    {
        // 单独按下又松开 Alt 会激活传统程序的菜单栏。先按一下一个没人用的键（0xE8，
        // 同 AutoHotkey 的 MenuMaskKey）把这次 Alt 变成"组合键"，再松开 Alt
        pressed.push(key(MENU_MASK_KEY, false));
        pressed.push(key(MENU_MASK_KEY, true));
    }
    pressed.extend(held.iter().map(|vk| key(*vk, true)));
    if !pressed.is_empty() {
        // SAFETY: 输入数组和结构体大小都如实传入。
        unsafe { SendInput(&pressed, std::mem::size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn send_ctrl(letter: VIRTUAL_KEY) -> AppResult<()> {
    release_modifiers();
    let inputs = [
        key(VK_CONTROL, false),
        key(letter, false),
        key(letter, true),
        key(VK_CONTROL, true),
    ];
    // SAFETY: 同上。
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(AppError::msg(
            "模拟按键被系统拦截（目标可能是管理员权限窗口）",
        ));
    }
    Ok(())
}

pub fn send_paste() -> AppResult<()> {
    send_ctrl(VK_V)
}

/// 见 `platform::fields::type_code`。发小键盘的数字键：主键盘上那排在有的布局里要按着 Shift，
/// 中文输入法开着候选框时还会拿去选字；小键盘的虚拟键码不受布局和 NumLock 影响。
pub fn type_code(code: &str, still_there: &mut dyn FnMut() -> bool) -> AppResult<Typed> {
    // 按下到松开、松开到下一个。太快的话六格那种来不及把焦点挪到下一格
    const HOLD: Duration = Duration::from_millis(4);
    const GAP: Duration = Duration::from_millis(11);
    if !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::msg("这个验证码的样子不对，没有填"));
    }
    // 对方是管理员身份、我们不是：SendInput 照样说成功，字却一个都到不了，要自己先看出来
    if front_is_elevated() {
        return Err(AppError::msg("这个程序是以管理员身份运行的，系统不让往里打字"));
    }
    release_modifiers();
    for (at, digit) in code.bytes().enumerate() {
        if !still_there() {
            return Ok(Typed::Stopped(at));
        }
        let vk = VIRTUAL_KEY(VK_NUMPAD0.0 + u16::from(digit - b'0'));
        press(vk, false)?;
        std::thread::sleep(HOLD);
        press(vk, true)?;
        std::thread::sleep(GAP);
    }
    Ok(Typed::All)
}

fn press(vk: VIRTUAL_KEY, up: bool) -> AppResult<()> {
    let mut input = key(vk, up);
    // 带上扫描码：网页里有的脚本看的是「哪个键」。再标上是我们自己发的
    // SAFETY: 查表；改的是刚建的键盘事件自己那一项。
    unsafe {
        input.Anonymous.ki.wScan = MapVirtualKeyW(u32::from(vk.0), MAPVK_VK_TO_VSC) as u16;
        input.Anonymous.ki.dwExtraInfo = SYNTH_MARK;
    }
    // SAFETY: 输入数组和结构体大小都如实传入。
    if unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) } != 1 {
        return Err(AppError::msg("模拟按键被系统拦截（目标可能是管理员权限窗口）"));
    }
    Ok(())
}

/// 前台程序比我们权限高（它是管理员身份，我们不是）
fn front_is_elevated() -> bool {
    let mut pid = 0u32;
    // SAFETY: 只读查询。
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    // SAFETY: GetCurrentProcess 是伪句柄，不用关。
    let ours = unsafe { is_elevated(GetCurrentProcess()) }.unwrap_or(false);
    if ours || pid == 0 {
        return false;
    }
    // SAFETY: 打开的进程句柄用完就关。
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        // 连令牌都不让看，也是因为它权限更高
        let elevated = is_elevated(process).unwrap_or(true);
        let _ = CloseHandle(process);
        elevated
    }
}

unsafe fn is_elevated(process: HANDLE) -> Option<bool> {
    // SAFETY: 令牌用完就关；输出缓冲和长度一致。
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let got = GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        got.ok().map(|()| elevation.TokenIsElevated != 0)
    }
}

/// 在鼠标现在的位置点一下左键（拖卡片粘贴：松手的地方先点一下，那个窗口拿到焦点、光标落到那儿）
pub fn click_here() -> AppResult<()> {
    let mouse = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)];
    // SAFETY: 输入数组和结构体大小都如实传入。
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(AppError::msg("模拟点击被系统拦截（目标可能是管理员权限窗口）"));
    }
    Ok(())
}

/// 在屏幕物理坐标 `(x, y)` 点一下左键（指针先挪过去）
pub fn click_at(x: i32, y: i32) -> AppResult<()> {
    // SAFETY: 只是挪鼠标指针
    unsafe { SetCursorPos(x, y) }.map_err(|e| AppError::msg(format!("挪鼠标失败：{e}")))?;
    click_here()
}

pub fn send_copy() -> AppResult<()> {
    send_ctrl(VK_C)
}
