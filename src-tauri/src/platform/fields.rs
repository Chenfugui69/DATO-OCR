//! 别的程序里正在打字的输入框：盯着焦点、读它的名字和位置、替用户一个字一个字地打进去。
//! 给输入框旁边的验证码提示用（见 `crate::code_hint`），两个平台各有一份 `fields.rs`。
//!
//! 除了 [`front`]、[`front_pid`]，都要跨进程去问，对方卡着就得等（有上限）：**不许在主线程上调**。
//! 只要名字、位置和有几个字（有的程序答不上来有几个字，要拿内容来数，数完就丢）。读到的网址、标题、标签都不进日志。

use std::sync::Arc;

use super::{sys, PhysicalRect};
use crate::error::AppResult;

pub use sys::fields::{FieldKey, Watch, TREE_READY};

/// 有动静了。只说可能换了，换成什么要自己去问
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// 换了程序
    App,
    /// 焦点到了别的控件、别的窗口
    Focus,
    /// 窗口标题变了（多半是换了网页）
    Title,
    /// 点了一下鼠标：有的程序换了焦点不说（Windows 上听不到，不会来）
    #[cfg_attr(windows, allow(dead_code))]
    Click,
}

pub type Handler = Arc<dyn Fn(Event) + Send + Sync>;

/// 问的结果。「没回话」要单独分出来：连着几次就先别再问它
pub enum Asked<T> {
    Got(T),
    Nothing,
    Stuck,
}

impl<T> Asked<T> {
    #[cfg_attr(windows, allow(dead_code))]
    pub fn new(value: Option<T>, stuck: bool) -> Self {
        match value {
            Some(v) => Self::Got(v),
            None if stuck => Self::Stuck,
            None => Self::Nothing,
        }
    }

    pub fn got(self) -> Option<T> {
        match self {
            Self::Got(v) => Some(v),
            _ => None,
        }
    }
}

/// 最前面的程序
pub struct FrontApp {
    pub pid: i32,
    /// macOS 的 bundle id、Windows 的 exe 名，小写
    pub id: String,
    /// 给用户看的名字
    pub name: String,
    /// 就是我们自己
    pub own: bool,
}

/// 一个能打一行字的输入框（不是密码框、搜索框、写一大段话的地方）
#[derive(Clone)]
pub struct Field {
    pub rect: PhysicalRect,
    /// 它所在的那块屏一个逻辑像素是几个物理像素
    pub scale: f64,
    /// 网页里的 id、class，原生程序的控件标识
    pub ids: Vec<String>,
    /// 标签、占位文字、说明
    pub texts: Vec<String>,
    /// 里面有几个字；问不到是 `None`
    pub chars: Option<usize>,
    pub key: FieldKey,
}

impl Field {
    /// 宽、高（逻辑像素）
    pub fn size(&self) -> (f64, f64) {
        let s = self.scale.max(0.5);
        (f64::from(self.rect.width) / s, f64::from(self.rect.height) / s)
    }

    /// `other` 和它是同一行、差不多一样大的
    pub fn same_row(&self, other: &PhysicalRect) -> bool {
        same_row(&self.rect, other)
    }
}

fn same_row(a: &PhysicalRect, b: &PhysicalRect) -> bool {
    let close = |a: u32, b: u32, part: f64| (f64::from(a) - f64::from(b)).abs() <= f64::from(a) * part;
    let middle = |r: &PhysicalRect| r.y + r.height as i32 / 2;
    close(a.width, b.width, 0.25)
        && close(a.height, b.height, 0.25)
        && f64::from((middle(a) - middle(b)).abs()) <= f64::from(a.height) * 0.25
}

/// 一排「一格一个数字」的小框
#[derive(Clone)]
pub struct Row {
    /// 整排
    pub rect: PhysicalRect,
    pub count: usize,
    /// 几格里一共有几个字
    pub chars: usize,
    /// 最左边那格：要从它填起
    pub first: FieldKey,
}

impl Row {
    /// 找到的几格凑不凑得成一排。`cells` 是每格的（是谁、位置、有几个字）
    pub fn of(cells: Vec<(FieldKey, PhysicalRect, usize)>, me: &FieldKey) -> Option<Self> {
        let (first, rect) = line_up(&cells, me)?;
        Some(Self {
            rect,
            count: cells.len(),
            chars: cells.iter().map(|c| c.2).sum(),
            first: cells[first].0.clone(),
        })
    }
}

/// 最左边的是哪一格、整排的外框。四到八格、`me` 也在里面才算
fn line_up<K: PartialEq>(cells: &[(K, PhysicalRect, usize)], me: &K) -> Option<(usize, PhysicalRect)> {
    if !crate::code_hint::detect::ROW.contains(&cells.len()) || !cells.iter().any(|c| c.0 == *me) {
        return None;
    }
    let first = (0..cells.len()).min_by_key(|i| cells[*i].1.x)?;
    let rects = || cells.iter().map(|c| c.1);
    let (x, y) = (rects().map(|r| r.x).min()?, rects().map(|r| r.y).min()?);
    let (right, bottom) = (rects().map(|r| r.right()).max()?, rects().map(|r| r.bottom()).max()?);
    Some((first, PhysicalRect::new(x, y, (right - x) as u32, (bottom - y) as u32)))
}

/// 输入框在哪个网页里
pub enum Page {
    /// 不在网页里：普通程序
    None,
    /// `url` 是它所在的那一层，`top` 是最外面那层（地址栏里的）
    Web { url: String, top: String },
}

/// 输入框这会儿的样子
#[derive(Clone, Copy)]
pub struct Now {
    pub rect: PhysicalRect,
    pub chars: Option<usize>,
    pub focused: bool,
}

/// 开始盯着焦点。没有动静时不费一点 CPU；守卫丢掉就停，不等
pub fn watch(handler: Handler) -> AppResult<Watch> {
    sys::fields::watch(handler)
}

/// 系统让不让我们看别的程序的输入框（macOS 的「辅助功能」权限；Windows 不用授权）。只是查一下，不弹框
pub fn allowed() -> bool {
    sys::fields::allowed()
}

/// 最前面的程序。不问它本身，它卡着也马上有
pub fn front() -> Option<FrontApp> {
    sys::fields::front()
}

pub fn front_pid() -> Option<i32> {
    sys::fields::front_pid()
}

/// 键盘这会儿归哪个程序。多半就是 [`front_pid`]，不一样的时候：macOS 的聚焦搜索、Raycast 这类浮窗
/// 抢走键盘，最前面的程序却不变，它自己也还以为光标在它的输入框里。
/// Windows 上键盘总是跟着前台窗口走，[`focused`] 问的也是整个系统的焦点，不用另外看
pub fn key_pid() -> Asked<i32> {
    sys::fields::key_pid()
}

/// 最前面那个窗口的标题
pub fn title(pid: i32) -> Asked<String> {
    sys::fields::title(pid)
}

/// 不先 [`open_tree`] 就什么都问不到
pub fn needs_tree(pid: i32, app_id: &str) -> bool {
    sys::fields::needs_tree(pid, app_id)
}

/// 让浏览器把网页的内容摆出来给人问。它会拖慢网页，只在值得的时候开、用完要 [`close_trees`]。
/// 返回 true = 刚打开，过 [`TREE_READY`] 那么久再问
pub fn open_tree(pid: i32) -> bool {
    sys::fields::open_tree(pid)
}

pub fn close_trees() {
    sys::fields::close_trees()
}

/// 键盘焦点在哪个输入框里
pub fn focused(pid: i32) -> Asked<Field> {
    sys::fields::focused(pid)
}

/// 屏幕上这个点（物理像素）下面是哪个输入框
pub fn at(pid: i32, x: i32, y: i32) -> Asked<Field> {
    sys::fields::at(pid, x, y)
}

pub fn page_of(key: &FieldKey) -> Asked<Page> {
    sys::fields::page_of(key)
}

pub fn row_of(field: &Field) -> Option<Row> {
    sys::fields::row_of(field)
}

pub fn now(key: &FieldKey) -> Asked<Now> {
    sys::fields::now(key)
}

/// 把键盘焦点放进去
pub fn focus(key: &FieldKey) -> bool {
    sys::fields::focus(key)
}

/// 打进去的结果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    All,
    /// 半路发现已经不在那个输入框里了，停在第几个字
    Stopped(usize),
}

/// 替用户把验证码打进有焦点的输入框，一个字一个字地打（网页认的是按键，直接改内容它不知道）。
/// 每个字之前问一次 `still_there`，不在了马上停。不按回车。
///
/// 只收 [`typeable`] 的内容：验证码可能是别的设备同步来的，里面要是带着回车，等于替用户在别的程序里按键
pub fn type_code(code: &str, still_there: &mut dyn FnMut() -> bool) -> AppResult<Typed> {
    if !typeable(code) {
        return Err(crate::error::AppError::msg("这个验证码的样子不对，没有填"));
    }
    sys::input::type_code(code, still_there)
}

/// 4–10 位字母、数字
pub fn typeable(code: &str) -> bool {
    (4..=10).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 全是数字的一个个按键打；带字母的不行：中文、日文输入法开着时会被它拿去拼音，要改走粘贴
pub fn needs_paste(code: &str) -> bool {
    !code.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_codes_can_be_typed() {
        for ok in ["1234", "482913", "AB12CD", "1234567890"] {
            assert!(typeable(ok), "{ok}");
        }
        for bad in ["", "123", "12345678901", "1234\n", "12 34", "1234\r", "12-34", "１２３４", "1234\u{8}", "é234"] {
            assert!(!typeable(bad), "{bad:?}");
            let mut asked = 0;
            let typed = type_code(bad, &mut || {
                asked += 1;
                true
            });
            assert!(typed.is_err() && asked == 0, "一个字都不许打出去");
        }
        assert!(needs_paste("AB12CD") && !needs_paste("482913"));
    }

    #[test]
    fn a_row_starts_at_its_leftmost_cell() {
        let cell = |k: u32, x: i32| (k, PhysicalRect::new(x, 100, 48, 56), 0);
        let cells = [cell(3, 220), cell(1, 100), cell(2, 160), cell(4, 280)];
        assert_eq!(line_up(&cells, &3), Some((1, PhysicalRect::new(100, 100, 228, 56))));
        assert!(line_up(&cells, &9).is_none(), "自己不在里面");
        assert!(line_up(&cells[..3], &3).is_none(), "三格是日期");
    }

    #[test]
    fn the_same_row_means_same_size_and_height() {
        let me = PhysicalRect::new(100, 100, 48, 56);
        assert!(same_row(&me, &PhysicalRect::new(160, 101, 48, 56)));
        assert!(!same_row(&me, &PhysicalRect::new(160, 180, 48, 56)), "下一行");
        assert!(!same_row(&me, &PhysicalRect::new(160, 100, 200, 56)), "大得多");
    }
}
