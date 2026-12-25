//! 截图时框选界面元素（像 Snow Shot）：鼠标停在网页的表格、单元格、按钮、标题上时，预选框就是那个元素。
//!
//! 走辅助功能接口：在鼠标下面那个窗口所属的应用里做命中测试（AXUIElementCopyElementAtPosition），
//! 再顺着父元素一路往上到窗口，每一层的位置和大小就是一个候选框（由小到大）。每个元素的角色、位置、
//! 大小一次跨进程取完（AXUIElementCopyMultipleAttributeValues），一条链十几次往返、几毫秒。
//!
//! 光有这条链的话，鼠标从一个单元格挪到旁边那格时，新的结果回来之前只认得出外面的整张表，预选框会先
//! 跳到整张表再缩回单元格，一闪一闪的。所以另外有 `elements_near`：把这条链上往上几层的子元素（同一行的
//! 其他格、其他行和它们的格）也取回来，遮罩那边先存着，鼠标在附近挪动时直接在本地找，不用等。
//!
//! 浏览器（Chromium 系、Electron）默认不建网页的辅助功能树，第一次问到某个应用时打开它
//! （AXManualAccessibility，Chromium 系再加 AXEnhancedUserInterface，和读屏软件的做法一样；划词、验证码提示
//! 也要用，见 `TreeUser`），
//! 树建好之前只能问到窗口那一层。没有「辅助功能」权限时什么都不返回，照旧只按整个窗口框选。

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2_core_foundation::{CGPoint, CGSize};
use objc2_foundation::{NSArray, NSString};
use parking_lot::Mutex;

use super::ffi::{self, CFTypeRef};
use super::geometry::{self, Screen};
use super::util::{handle_pid, own_pid};
use crate::error::AppResult;
use crate::platform::{PhysicalRect, UiElement, WindowHandle};

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementCopyElementAtPosition(
        application: CFTypeRef,
        x: f32,
        y: f32,
        element: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFTypeRef,
        options: u32,
        values: *mut CFTypeRef,
    ) -> i32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn AXValueGetTypeID() -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
}

/// 一个 CFArray 里第 `i` 个（不持有）。不是数组、越界、里面是空的都给 None —— 辅助功能给的
/// 子元素数组里偶尔夹着空项，走 NSArray 的接口会拿到一个空的"对象"，释放时整个程序崩掉
unsafe fn array_items(array: CFTypeRef) -> Vec<CFTypeRef> {
    if array.is_null() || ffi::CFGetTypeID(array) != CFArrayGetTypeID() {
        return Vec::new();
    }
    (0..CFArrayGetCount(array).max(0))
        .map(|i| CFArrayGetValueAtIndex(array, i))
        .filter(|v| !v.is_null())
        .collect()
}

const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;
/// 往上最多走几层（网页里嵌套很深，到窗口之前十几二十层很常见）
const MAX_DEPTH: usize = 40;
/// 比这还小（物理像素）的元素不要：一个字、一根线框不住东西
const MIN_SIDE: u32 = 8;
/// 附近元素：从最里层往上取几层父元素的子元素；每个父元素最多看多少个孩子；总数和时间上限
const NEAR_LEVELS: usize = 4;
const NEAR_CHILDREN: usize = 300;
const NEAR_GRANDCHILDREN: usize = 60;
const NEAR_MAX: usize = 1500;
const NEAR_BUDGET: Duration = Duration::from_millis(160);

/// Chromium 系浏览器：要另外打开 AXEnhancedUserInterface 才建网页的辅助功能树
const CHROMIUM: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.dev",
    "com.google.Chrome.canary",
    "com.microsoft.edgemac",
    "com.microsoft.edgemac.Beta",
    "com.microsoft.edgemac.Dev",
    "com.brave.Browser",
    // Arc 和同一家的 Dia
    "company.thebrowser.Browser",
    "company.thebrowser.dia",
    // ChatGPT Atlas
    "com.openai.atlas",
    "com.vivaldi.Vivaldi",
    "com.operasoftware.Opera",
    "org.chromium.Chromium",
];

/// 谁在用别的程序的辅助功能树。开着这棵树会拖慢对方（窗口动画、网页渲染都要顾着它），所以谁用谁登记，
/// 都不用了才关回去；只按"有没有人开过"记的话，划词一停就把验证码提示还在用的也关了
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeUser {
    /// 划词：划词监听停掉时放手
    Selection = 1,
    /// 截图框选元素、拖卡片认输入框：一阵子没用就放手（见 `CAPTURE_KEEP`）
    Capture = 2,
    /// 输入框旁边的验证码提示：一阵子没碰到像样的页面就放手（见 `crate::code_hint`）
    Codes = 4,
}

/// 一个程序的树
#[derive(Debug, Default)]
struct Tree {
    /// 在用的人，`TreeUser` 按位合在一起
    users: u8,
    /// 哪些开关是我们从"关"拨到"开"的。本来就开着的（用户开着读屏软件）不算，也不去关
    ours: Switches,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Switches {
    /// AXEnhancedUserInterface（Chromium 系）
    enhanced: bool,
    /// AXManualAccessibility（Electron 程序）
    manual: bool,
}

/// 记账的部分单独放着，好测
#[derive(Default)]
struct Trees(HashMap<i32, Tree>);

impl Trees {
    /// 登记。返回 true = 这个程序还没人开过，要去打开
    fn hold(&mut self, pid: i32, who: TreeUser) -> bool {
        let first = !self.0.contains_key(&pid);
        self.0.entry(pid).or_default().users |= who as u8;
        first
    }

    /// 打开了，记下拨过哪些开关。返回 false = 打开的这一会儿里登记的人都走了，要马上关回去
    fn opened(&mut self, pid: i32, ours: Switches) -> bool {
        match self.0.get_mut(&pid) {
            Some(tree) => {
                // 一个在关、一个又在开时两边都会来记，谁先谁后都不能把"是我们拨开的"丢掉
                tree.ours.enhanced |= ours.enhanced;
                tree.ours.manual |= ours.manual;
                true
            }
            None => false,
        }
    }

    /// `who` 不用了。返回没有人再用、有开关要拨回去的那些
    fn release(&mut self, who: TreeUser) -> Vec<(i32, Switches)> {
        let mut close = Vec::new();
        self.0.retain(|pid, tree| {
            tree.users &= !(who as u8);
            if tree.users != 0 {
                return true;
            }
            if tree.ours != Switches::default() {
                close.push((*pid, tree.ours));
            }
            false
        });
        close
    }
}

static TREES: Mutex<Option<Trees>> = Mutex::new(None);

/// 自己持有的一个辅助功能对象，drop 时释放
struct Ax(CFTypeRef);

impl Drop for Ax {
    fn drop(&mut self) {
        // SAFETY: 构造时拿到的是 +1 的引用
        unsafe { ffi::CFRelease(self.0) };
    }
}

fn attr(name: &str) -> Retained<NSString> {
    NSString::from_str(name)
}

fn cf<T>(obj: &T) -> CFTypeRef {
    std::ptr::from_ref(obj).cast()
}

/// 浏览器之类第一次被问到时，让它把网页的辅助功能树建起来，并登记是谁在用。
/// 返回 true = 这一次才打开（树要过一会儿才建好，现在还问不出什么）
pub(super) fn enable_tree(pid: i32, app: CFTypeRef, who: TreeUser) -> bool {
    if !TREES.lock().get_or_insert_with(Trees::default).hold(pid, who) {
        return false;
    }
    let chromium = super::window_enum::running_app(pid)
        .and_then(|a| a.bundleIdentifier())
        .is_some_and(|id| CHROMIUM.contains(&id.to_string().as_str()));
    let mut ours = Switches::default();
    // SAFETY: app 是有效的辅助功能元素；属性名和布尔值都是常量。对方不支持就返回错误，忽略
    unsafe {
        // 只有验证码提示要问"原来开没开"：它开得勤、放得快，Electron 程序也要关回去。
        // 划词、截图不多问这一句（对方卡着的话又是四分之一秒），照旧开着不管
        let manual_off = who == TreeUser::Codes
            && copy_attr(app, "AXManualAccessibility").is_some_and(|v| std::ptr::eq(v.0, ffi::kCFBooleanFalse));
        let manual = attr("AXManualAccessibility");
        let err = AXUIElementSetAttributeValue(app, cf(&*manual), ffi::kCFBooleanTrue);
        ours.manual = manual_off && err == 0;
        if chromium {
            let enhanced = attr("AXEnhancedUserInterface");
            // CFBoolean 只有两个单例，比指针就行；问不到当作没开
            let was_on = copy_attr(app, "AXEnhancedUserInterface")
                .is_some_and(|v| std::ptr::eq(v.0, ffi::kCFBooleanTrue));
            let err = AXUIElementSetAttributeValue(app, cf(&*enhanced), ffi::kCFBooleanTrue);
            ours.enhanced = !was_on && err == 0;
        }
    }
    if !TREES.lock().get_or_insert_with(Trees::default).opened(pid, ours) {
        switch(pid, ours, false);
    }
    tracing::debug!(pid, chromium, ?who, "打开了应用的辅助功能树");
    true
}

/// 要先打开那棵树才问得到网页内容的浏览器（`app_id` 是小写的 bundle id）
pub(super) fn is_chromium(app_id: &str) -> bool {
    CHROMIUM.iter().any(|id| id.eq_ignore_ascii_case(app_id))
}

/// 这个程序的树我们打开着没有
pub(super) fn tree_open(pid: i32) -> bool {
    TREES.lock().as_ref().is_some_and(|t| t.0.contains_key(&pid))
}

/// `who` 不用了：没有别人在用的程序，把我们拨开的开关拨回去。对方已经退出的话设置会失败，忽略
pub(super) fn release_trees(who: TreeUser) {
    let close = match TREES.lock().as_mut() {
        Some(trees) => trees.release(who),
        None => return,
    };
    for (pid, ours) in close {
        switch(pid, ours, false);
        // 关的这一下里又有人来用了：它刚打开就被这里关掉了，替它开回来
        let back = TREES.lock().as_mut().is_some_and(|t| t.opened(pid, ours));
        if back {
            switch(pid, ours, true);
        }
        tracing::debug!(pid, ?who, back, "关回了应用的辅助功能树");
    }
}

/// 拨 `which` 里的那几个开关
fn switch(pid: i32, which: Switches, on: bool) {
    // SAFETY: 新建的应用元素由 Ax 释放；属性名和布尔值都是常量，对方不支持、已退出就返回错误
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return;
        }
        let app = Ax(app);
        // 对方卡住时别跟着卡
        ffi::AXUIElementSetMessagingTimeout(app.0, 0.25);
        let value = if on { ffi::kCFBooleanTrue } else { ffi::kCFBooleanFalse };
        for (wanted, name) in [(which.manual, "AXManualAccessibility"), (which.enhanced, "AXEnhancedUserInterface")] {
            if wanted {
                AXUIElementSetAttributeValue(app.0, cf(&*attr(name)), value);
            }
        }
    }
}

/// 截图、拖卡片多久没问就放手。不能太短：树关掉之后再开要等两秒多，接着截下一张时网页里的元素就框不出来
const CAPTURE_KEEP: Duration = Duration::from_secs(600);

/// 截图这边刚用过。第一次用时起一条线程等着放手，放了就退出；平时没有这条线程
fn capture_used() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if LAST.lock().replace(Instant::now()).is_some() {
        return;
    }
    let spawned = std::thread::Builder::new().name("ax-release".into()).spawn(|| loop {
        let idle = LAST.lock().map_or(CAPTURE_KEEP, |at| at.elapsed());
        if let Some(rest) = CAPTURE_KEEP.checked_sub(idle).filter(|d| !d.is_zero()) {
            std::thread::sleep(rest);
            continue;
        }
        *LAST.lock() = None;
        release_trees(TreeUser::Capture);
        return;
    });
    if spawned.is_err() {
        *LAST.lock() = None;
    }
}

/// 读 AXValue 里装的值；不是 AXValue（对方程序回了别的类型）就不读
unsafe fn ax_value_get(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool {
    !value.is_null() && ffi::CFGetTypeID(value) == AXValueGetTypeID() && AXValueGetValue(value, kind, out)
}

/// 读一个元素的属性（拿到的要自己释放）
unsafe fn copy_attr(element: CFTypeRef, name: &str) -> Option<Ax> {
    let name = attr(name);
    let mut value: CFTypeRef = std::ptr::null();
    let err = ffi::AXUIElementCopyAttributeValue(element, cf(&*name), &mut value);
    // 别用 then_some(Ax(value))：它先把 Ax 建出来，条件不成立时立刻 drop —— 对一个空指针 CFRelease，整个程序崩掉
    if err == 0 && !value.is_null() {
        Some(Ax(value))
    } else {
        None
    }
}

/// 一个元素的角色、位置、大小，一次跨进程取完。位置大小取不到时框是空的
unsafe fn read(element: CFTypeRef, screens: &[Screen]) -> Option<(String, PhysicalRect)> {
    let names = NSArray::from_retained_slice(&[attr("AXRole"), attr("AXPosition"), attr("AXSize")]);
    let mut values: CFTypeRef = std::ptr::null();
    let err = AXUIElementCopyMultipleAttributeValues(element, cf(&*names), 0, &mut values);
    if err != 0 || values.is_null() {
        return None;
    }
    let values = Ax(values);
    let list = array_items(values.0);
    if list.len() < 3 {
        return None;
    }
    let (role_ref, pos, size) = (list[0], list[1], list[2]);
    let role = if ffi::CFGetTypeID(role_ref) == ffi::CFStringGetTypeID() {
        (*role_ref.cast::<NSString>()).to_string()
    } else {
        String::new()
    };
    let mut p = CGPoint::new(0.0, 0.0);
    let mut s = CGSize::new(0.0, 0.0);
    // 取不到的那项是一个"错误"类型的值，按位置 / 大小读会失败
    if !ax_value_get(pos, AX_VALUE_CGPOINT, std::ptr::from_mut(&mut p).cast())
        || !ax_value_get(size, AX_VALUE_CGSIZE, std::ptr::from_mut(&mut s).cast())
    {
        return Some((role, PhysicalRect::default()));
    }
    let rect = geometry::rect_to_physical_in(screens, geometry::rect(p.x, p.y, s.width, s.height));
    Some((role, rect))
}

/// 元素的子元素（最多 `cap` 个）
unsafe fn children(element: CFTypeRef, cap: usize) -> Vec<Ax> {
    let Some(list) = copy_attr(element, "AXChildren") else {
        return Vec::new();
    };
    array_items(list.0)
        .into_iter()
        .take(cap)
        // 数组里的不归我们，各自 retain 一下再交给 Ax
        .map(|item| Ax(CFRetain(item)))
        .collect()
}

fn usable(rect: &PhysicalRect) -> bool {
    rect.width >= MIN_SIDE && rect.height >= MIN_SIDE
}

/// 命中测试 + 顺着父元素往上：由里到外的元素（含窗口本身），和它们的框
struct Chain {
    nodes: Vec<(Ax, String, PhysicalRect)>,
    screens: Vec<Screen>,
}

fn hit_chain(window: WindowHandle, x: i32, y: i32) -> Option<Chain> {
    let pid = handle_pid(window.0);
    if pid == own_pid() || pid <= 0 {
        return None;
    }
    // SAFETY: 都是辅助功能的只读查询（打开辅助功能树除外，见 enable_tree）；拿到的对象由 Ax 释放
    unsafe {
        if !ffi::AXIsProcessTrusted() {
            return None;
        }
        let screens = geometry::screens();
        let at = geometry::rect_to_points_in(&screens, PhysicalRect::new(x, y, 1, 1)).origin;
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return None;
        }
        let app = Ax(app);
        // 对方程序卡住时别跟着卡
        ffi::AXUIElementSetMessagingTimeout(app.0, 0.15);
        enable_tree(pid, app.0, TreeUser::Capture);
        capture_used();
        let mut element: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyElementAtPosition(app.0, at.x as f32, at.y as f32, &mut element);
        if err != 0 || element.is_null() {
            return None;
        }
        let mut nodes = Vec::new();
        let mut current = Ax(element);
        for _ in 0..MAX_DEPTH {
            let Some((role, rect)) = read(current.0, &screens) else {
                break;
            };
            if role == "AXApplication" {
                break;
            }
            let is_window = role == "AXWindow";
            let parent = copy_attr(current.0, "AXParent");
            nodes.push((current, role, rect));
            if is_window {
                break;
            }
            let Some(parent) = parent else { break };
            current = parent;
        }
        Some(Chain { nodes, screens })
    }
}

/// 诊断用：这个窗口所属的应用现在键盘焦点在哪个元素上（角色和屏幕上的框）
pub fn focused_element(window: WindowHandle) -> Option<String> {
    let pid = handle_pid(window.0);
    // SAFETY: 只读查询，拿到的对象由 Ax 释放
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return None;
        }
        let app = Ax(app);
        ffi::AXUIElementSetMessagingTimeout(app.0, 0.15);
        let focused = copy_attr(app.0, "AXFocusedUIElement")?;
        let screens = geometry::screens();
        let (role, rect) = read(focused.0, &screens)?;
        Some(format!("{role} {},{} {}x{}", rect.x, rect.y, rect.width, rect.height))
    }
}

/// 屏幕物理坐标 `(x, y)` 下面是不是能打字的地方（输入框、文本区、网页里的可编辑区域）：拖剪贴板卡片
/// 经过时影子缩小一下，表示松手就贴在这里。DATO OCR 自己的窗口不算。没权限、问不到是 None
pub fn editable_at(x: i32, y: i32) -> Option<bool> {
    const EDITABLE: &[&str] = &["AXTextField", "AXTextArea", "AXComboBox"];
    // 到了这些就不用再往上找了：再外面是整个网页、滚动区、窗口
    const STOP: &[&str] = &["AXWebArea", "AXScrollArea", "AXWindow", "AXSplitGroup"];
    let window = super::window_enum::window_at(x, y)?;
    let chain = hit_chain(window, x, y)?;
    // SAFETY: 只读查询，元素由 chain 持有
    unsafe {
        if let Some((first, _, _)) = chain.nodes.first() {
            // 网页里可编辑区域（contenteditable）里面的字：WebKit / Chromium 都给它挂着"可编辑的祖先"
            if copy_attr(first.0, "AXEditableAncestor").is_some() {
                return Some(true);
            }
        }
    }
    for (_, role, _) in chain.nodes.iter().take(4) {
        if EDITABLE.contains(&role.as_str()) {
            return Some(true);
        }
        if STOP.contains(&role.as_str()) {
            break;
        }
    }
    Some(false)
}

/// `window` 里、屏幕物理坐标 `(x, y)` 下面的界面元素，由里到外（最后一个是窗口本身）。
/// 没权限、对方不支持、点在自己的窗口上时返回空。
pub fn elements_at(window: WindowHandle, x: i32, y: i32) -> AppResult<Vec<UiElement>> {
    let Some(chain) = hit_chain(window, x, y) else {
        return Ok(Vec::new());
    };
    let mut out: Vec<UiElement> = Vec::new();
    for (_, role, rect) in &chain.nodes {
        // 和上一层一样大的不重复给（网页里一层套一层同样大的容器很常见）
        if usable(rect) && rect.contains_point(x, y) && out.last().map(|e| e.rect) != Some(*rect) {
            out.push(UiElement {
                rect: *rect,
                role: role.clone(),
            });
        }
    }
    // 每层都裁到外面那层里面：网页内容比可视区大（滚动区域里的整篇文档）时只留看得见的部分
    let mut clip: Option<PhysicalRect> = None;
    for e in out.iter_mut().rev() {
        if let Some(outer) = clip {
            if let Some(inner) = e.rect.intersect(&outer) {
                e.rect = inner;
            }
        }
        clip = Some(e.rect);
    }
    Ok(out)
}

/// `(x, y)` 附近的元素：这条链上往上几层父元素的子元素（同一行的其他格、其他行和行里的格……），
/// 不保证包含这个点。遮罩那边存起来，鼠标在附近挪动时在本地找。有时间上限，取到多少给多少。
pub fn elements_near(window: WindowHandle, x: i32, y: i32) -> AppResult<Vec<UiElement>> {
    let started = Instant::now();
    let Some(chain) = hit_chain(window, x, y) else {
        return Ok(Vec::new());
    };
    let window_rect = chain
        .nodes
        .iter()
        .find(|(_, role, _)| role == "AXWindow")
        .map(|(_, _, r)| *r);
    let mut out: Vec<UiElement> = Vec::new();
    let mut seen: HashSet<(i32, i32, u32, u32)> = HashSet::new();
    let mut push = |role: String, rect: PhysicalRect, out: &mut Vec<UiElement>| {
        // 只留窗口里看得见的部分
        let Some(rect) = window_rect.map_or(Some(rect), |w| rect.intersect(&w)) else {
            return;
        };
        if usable(&rect) && seen.insert((rect.x, rect.y, rect.width, rect.height)) {
            out.push(UiElement { rect, role });
        }
    };
    let over = |out: &Vec<UiElement>| out.len() >= NEAR_MAX || started.elapsed() > NEAR_BUDGET;
    // 跳过链上最里面那个（它多半是一段文字），从它的父元素开始往上
    'levels: for (level, (parent, role, _)) in
        chain.nodes.iter().skip(1).take(NEAR_LEVELS).enumerate()
    {
        if role == "AXWindow" {
            break;
        }
        // SAFETY: 只读查询，拿到的对象由 Ax 释放
        unsafe {
            for child in children(parent.0, NEAR_CHILDREN) {
                if over(&out) {
                    break 'levels;
                }
                let Some((role, rect)) = read(child.0, &chain.screens) else {
                    continue;
                };
                push(role, rect, &mut out);
                // 再往上的几层（表、列表）：把每个孩子（行）的孩子（格）也取了
                if level >= 1 {
                    for grand in children(child.0, NEAR_GRANDCHILDREN) {
                        if over(&out) {
                            break 'levels;
                        }
                        if let Some((role, rect)) = read(grand.0, &chain.screens) {
                            push(role, rect, &mut out);
                        }
                    }
                }
            }
        }
    }
    tracing::debug!(
        count = out.len(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "附近的界面元素"
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Switches = Switches { enhanced: true, manual: false };

    /// 只认浏览器本身：同一家的别的程序、浏览器带的小程序都不开树
    #[test]
    fn only_the_browsers_themselves_get_the_switch() {
        for id in ["com.google.chrome.dev", "com.microsoft.edgemac.dev", "company.thebrowser.dia", "com.openai.atlas"] {
            assert!(is_chromium(id), "{id}");
        }
        for id in ["com.openai.chat", "com.google.chrome.helper", "com.microsoft.edgemac.wdgextension", "com.apple.safari", ""] {
            assert!(!is_chromium(id), "{id}");
        }
    }

    #[test]
    fn a_tree_stays_open_while_anyone_uses_it() {
        let mut t = Trees::default();
        assert!(t.hold(1, TreeUser::Selection));
        assert!(t.opened(1, ON));
        assert!(!t.hold(1, TreeUser::Codes), "已经开着，不用再开");
        assert!(!t.hold(1, TreeUser::Selection));
        // 验证码提示放手，划词还在用
        assert!(t.release(TreeUser::Codes).is_empty());
        assert!(!t.hold(1, TreeUser::Selection));
        assert_eq!(t.release(TreeUser::Selection), [(1, ON)]);
        assert!(t.hold(1, TreeUser::Codes), "关掉之后要重新开");
    }

    #[test]
    fn switches_that_were_on_already_are_left_alone() {
        let mut t = Trees::default();
        t.hold(1, TreeUser::Codes);
        t.opened(1, Switches::default());
        t.hold(2, TreeUser::Codes);
        t.opened(2, ON);
        assert_eq!(t.release(TreeUser::Codes), [(2, ON)]);
        assert!(t.0.is_empty());
    }

    /// 还在打开的时候登记的人就走了：打开的那边要知道，马上关回去
    #[test]
    fn leaving_while_it_opens_closes_it() {
        let mut t = Trees::default();
        assert!(t.hold(1, TreeUser::Codes));
        assert!(t.release(TreeUser::Codes).is_empty());
        assert!(!t.opened(1, ON));
    }
}
