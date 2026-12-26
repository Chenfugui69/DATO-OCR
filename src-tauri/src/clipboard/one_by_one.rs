//! 对方的粘贴只收第一个文件时，一个一个贴。
//!
//! Antigravity、VS Code 这类编辑器的聊天框，剪贴板里有好几个文件时只取第一个，后面的直接丢掉，也不提示
//! （拖进去的倒是全收，所以 macOS 上从面板拖出去没有这个问题）。认出对方是它们、又有两个以上图片或文件时改成：
//! 写一个 → 按粘贴 → 等它读完 → 写下一个，最后把用户原来的剪贴板放回去。
//! 也可以从面板菜单手动开启。只有文字或单个文件时照平常粘贴（见 `panel`）。
//!
//! 对方什么时候读完是不知道的，只能固定等一会儿。每写一个、每按一次之前都看一眼：窗口换了、键盘归了别人、
//! 剪贴板里换了别的东西，就停下，告诉用户贴了几个。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use tauri::AppHandle;

use crate::error::{AppError, AppResult};
use crate::platform::{self, fields, ClipboardPayload, Picture, WindowHandle};
use crate::state::state;
use crate::storage::clipboard as repo;
use crate::wm;

/// 粘贴时只收第一个文件的程序：（Windows 的 exe 名，macOS 的包标识），都写小写。要加一个就添一行。
/// Antigravity 看过它的代码，VS Code 看过开源的代码；其余是从 VS Code 改出来的，按一样处理 ——
/// 就算它其实收得下好几个，一个一个贴结果也一样，只是慢一点
const FIRST_ONLY: &[(&str, &str)] = &[
    ("antigravity.exe", "com.google.antigravity"),
    ("antigravity ide.exe", "com.google.antigravity-ide"),
    ("code.exe", "com.microsoft.vscode"),
    ("code - insiders.exe", "com.microsoft.vscodeinsiders"),
    ("vscodium.exe", "com.vscodium"),
    ("vscodium - insiders.exe", "com.vscodium.vscodiuminsiders"),
    ("cursor.exe", "com.todesktop.230313mzl4w4u92"),
    ("windsurf.exe", "com.exafunction.windsurf"),
    // Windsurf 改名以后，macOS 上的包标识没变
    ("devin.exe", "com.exafunction.windsurf"),
    ("trae.exe", "com.trae.app"),
    ("trae cn.exe", "cn.trae.app"),
    ("kiro.exe", "dev.kiro.desktop"),
    ("qoder.exe", "com.qoder.ide"),
    ("codebuddy.exe", "com.tencent.codebuddy"),
    ("codebuddy cn.exe", "com.tencent.codebuddycn"),
];

/// 剪贴板换了内容，对方要一点时间才认得到（和平常分段贴时一样）
const SETTLE: Duration = Duration::from_millis(40);
/// 按完粘贴，等它读完再换下一个。太短的话它读到的是下一个：少一个、又重一个
const READ: Duration = Duration::from_millis(400);
/// 最后一个读完才能把原来的剪贴板放回去。这时候已经贴完了，多等一会儿用户感觉不到
const LAST_READ: Duration = Duration::from_millis(800);
/// 等对方的窗口到最前面，最多这么久
const FRONT_WAIT: Duration = Duration::from_millis(800);

/// 一次贴出去的一样东西
#[derive(Clone, Debug, PartialEq)]
enum Piece {
    /// 图片也按文件给：用数据目录里存的那份，我们不用解码，对方读文件也比读位图快
    File(PathBuf),
    Text { text: String, html: Option<String>, rtf: Option<String> },
}

impl Piece {
    fn payload(&self) -> ClipboardPayload {
        match self.clone() {
            Self::File(path) => ClipboardPayload::Files(vec![path]),
            Self::Text { text, html, rtf } => ClipboardPayload::Text { text, html, rtf },
        }
    }

    /// 确实已经不在了的文件。说不准的（没权限看、网络盘没回话）不算，照样贴
    fn gone(&self) -> bool {
        matches!(self, Self::File(path) if matches!(path.try_exists(), Ok(false)))
    }
}

/// 要一个一个贴的一批
pub struct Job {
    pub target: WindowHandle,
    pieces: Vec<Piece>,
    /// 只贴一条记录（一张卡片里有好几个文件）：让它冒到最前，和平常粘贴一样
    touch: Option<i64>,
}

impl Job {
    /// 剪贴板历史里的几条，贴到 `target`。用不着一个一个贴的返回 None
    pub fn of_clips(app: &AppHandle, ids: &[i64], plain: bool, target: Option<WindowHandle>) -> AppResult<Option<Self>> {
        let Some(target) = target.filter(|t| takes_first_only(app, *t)) else {
            return Ok(None);
        };
        let st = state(app);
        let details = st
            .db
            .with(|c| ids.iter().map(|id| repo::get_detail(c, *id)).collect::<AppResult<Vec<_>>>())?;
        let mut pieces = Vec::new();
        for d in details {
            match d.item.kind.as_str() {
                "image" => pieces.extend(d.item.file_path.map(|rel| Piece::File(st.paths.abs(&rel)))),
                "files" => pieces.extend(d.item.files.iter().map(|f| Piece::File(f.into()))),
                _ => pieces.push(Piece::Text {
                    text: d.content_text.unwrap_or_default(),
                    html: d.content_html.filter(|_| !plain),
                    rtf: d.content_rtf.filter(|_| !plain),
                }),
            }
        }
        let touch = (ids.len() == 1).then(|| ids[0]);
        Ok(worth_it(&pieces).then(|| Self { target, pieces: join_texts(pieces), touch }))
    }

    /// 已经合成一份的（截图库里选中的几张），贴到 `target`。用不着一个一个贴的返回 None
    pub fn of_payload(app: &AppHandle, payload: &ClipboardPayload, target: Option<WindowHandle>) -> Option<Self> {
        let ClipboardPayload::Files(files) = payload else { return None };
        let pieces: Vec<_> = files.iter().cloned().map(Piece::File).collect();
        let target = target.filter(|t| worth_it(&pieces) && takes_first_only(app, *t))?;
        Some(Self { target, pieces, touch: None })
    }

    /// 一个一个贴。在后台线程上调，对方的窗口已经叫到前台、光标已经落好
    pub fn run(self, app: &AppHandle) {
        let total = self.pieces.len();
        // 复制之后又挪走、删掉了的：写进剪贴板对方也读不到，先拿出来，最后说一声。
        // 网络盘断开时问一句要等很久，所以在拿锁之前问
        let pieces: Vec<_> = self.pieces.into_iter().filter(|p| !p.gone()).collect();
        let missing = total - pieces.len();
        // 顺序粘贴的热键也用这把锁：两边交错着写剪贴板的话，贴出去的东西会串
        let _one = super::status::PASTING.lock();

        let (done, end) = match wait_front(self.target) {
            None => {
                tell(app, 0, total, missing, &End::Moved);
                (0, End::Moved)
            }
            Some((window, pid)) => {
                let backup = platform::clipboard_backup();
                let mut desk = Real {
                    app,
                    window,
                    pid,
                    ours: platform::clipboard_sequence(),
                    last: None,
                    touch: self.touch,
                };
                let result = paste_each(&mut desk, &pieces);
                // 停下来的先说，不用等剪贴板放回去
                tell(app, result.0, total, missing, &result.1);
                desk.put_back(backup);
                result
            }
        };
        tracing::info!(done, total, missing, end = end.name(), "一个一个贴");
    }
}

/// 怎么停下来的
#[derive(Debug)]
enum End {
    /// 都贴了
    All,
    /// 要贴的那个窗口不在最前面了，或者键盘归了别的程序
    Moved,
    /// 剪贴板里换了别的东西（用户自己又复制了）
    Copied,
    Failed(AppError),
}

impl End {
    fn name(&self) -> String {
        match self {
            Self::Failed(err) => format!("Failed（{}）", err.for_log()),
            other => format!("{other:?}"),
        }
    }
}

/// 没贴全就告诉用户贴了几个；都贴好了不说话
fn report(done: usize, total: usize, missing: usize, end: &End) -> Option<(&'static str, String)> {
    Some(match end {
        End::All if missing == 0 => return None,
        End::All => ("info", format!("有的文件找不到了，只贴了 {done}/{total} 个")),
        End::Moved if done == 0 => ("info", "要粘贴的窗口不在最前面，没有贴".into()),
        End::Moved => ("info", format!("窗口换了，只贴了 {done}/{total} 个")),
        End::Copied => ("info", format!("剪贴板换了内容，只贴了 {done}/{total} 个")),
        End::Failed(err) => ("error", format!("只贴了 {done}/{total} 个：{err}")),
    })
}

fn tell(app: &AppHandle, done: usize, total: usize, missing: usize, end: &End) {
    if let Some((kind, message)) = report(done, total, missing, end) {
        wm::toast(app, kind, message);
    }
}

fn takes_first_only(app: &AppHandle, target: WindowHandle) -> bool {
    let manually = state(app).settings.read().clipboard.paste_files_individually;
    use_separate_paste(manually, platform::app_id_of(target).as_deref())
}

fn use_separate_paste(manually: bool, app_id: Option<&str>) -> bool {
    manually || app_id.is_some_and(listed)
}

fn listed(app_id: &str) -> bool {
    FIRST_ONLY.iter().any(|(exe, bundle)| *exe == app_id || *bundle == app_id)
}

/// 图片、文件有两个以上才用得着一个一个贴
fn worth_it(pieces: &[Piece]) -> bool {
    pieces.iter().filter(|p| matches!(p, Piece::File(_))).count() >= 2
}

/// 挨着的几段文字拼成一段，一次贴完（格式拼不到一起，只留纯文字）；空的不要。顺序不变
fn join_texts(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for piece in pieces {
        match (out.last_mut(), piece) {
            (_, Piece::Text { text, .. }) if text.is_empty() => {}
            (Some(Piece::Text { text: prev, html, rtf }), Piece::Text { text, .. }) => {
                prev.push('\n');
                prev.push_str(&text);
                *html = None;
                *rtf = None;
            }
            (_, piece) => out.push(piece),
        }
    }
    out
}

/// 键盘归了别的程序：面板又被叫出来、聚焦搜索这类浮窗抢走了它。这时最前面的程序不变，按键却到了它们那儿。
/// 问不出来的当没有
fn keyboard_elsewhere(pid: i32) -> bool {
    fields::key_pid().got().is_some_and(|now| now != pid)
}

/// 等要贴的窗口到最前面、键盘也归它，返回它和它的进程号
fn wait_front(target: WindowHandle) -> Option<(WindowHandle, i32)> {
    let until = Instant::now() + FRONT_WAIT;
    loop {
        let late = Instant::now() >= until;
        if let (Some(front), Some(pid)) = (platform::foreground_window(), fields::front_pid()) {
            // 等到头了，最前面是同一个程序的另一个窗口（它弹了个小窗口）：也算
            let right = front == target || late && platform::app_id_of(front) == platform::app_id_of(target);
            // 我们的面板刚收起，macOS 上最前面的程序已经报成了它，键盘可能还没交过去
            if right && !platform::own_app_active() && !keyboard_elsewhere(pid) {
                return Some((front, pid));
            }
        }
        if late {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 贴的时候要做的几件事。单列出来，测试里换成假的
trait Desk {
    /// 还能不能接着贴，不能就说为什么
    fn check(&mut self) -> Option<End>;
    fn write(&mut self, piece: &Piece) -> AppResult<()>;
    fn press(&mut self) -> AppResult<()>;
    fn wait(&mut self, time: Duration);
}

/// 一个一个贴，返回贴了几个、怎么停的
fn paste_each(desk: &mut impl Desk, pieces: &[Piece]) -> (usize, End) {
    for (done, piece) in pieces.iter().enumerate() {
        if let Some(end) = desk.check() {
            return (done, end);
        }
        if let Err(err) = desk.write(piece) {
            return (done, End::Failed(err));
        }
        desk.wait(SETTLE);
        if let Some(end) = desk.check() {
            return (done, end);
        }
        if let Err(err) = desk.press() {
            return (done, End::Failed(err));
        }
        desk.wait(if done + 1 < pieces.len() { READ } else { LAST_READ });
    }
    (pieces.len(), End::All)
}

struct Real<'a> {
    app: &'a AppHandle,
    /// 要贴的窗口和它的进程
    window: WindowHandle,
    pid: i32,
    /// 剪贴板是这个序列号时，里面还是我们放的（一开始是用户原来的）
    ours: u32,
    /// 最近写进去的那一份
    last: Option<Piece>,
    touch: Option<i64>,
}

impl Desk for Real<'_> {
    fn check(&mut self) -> Option<End> {
        // 看的是窗口，不是程序：同一个编辑器开着两个窗口时，切到另一个也要停
        if platform::foreground_window() != Some(self.window) || keyboard_elsewhere(self.pid) {
            return Some(End::Moved);
        }
        (!self.still_ours()).then_some(End::Copied)
    }

    fn write(&mut self, piece: &Piece) -> AppResult<()> {
        // 这些只是路过剪贴板：自己的历史不记，也像验证码那样标上「别记」，不在 Win+V 和云剪贴板里留一串
        super::write_code(self.app, &piece.payload(), self.touch.take())?;
        self.ours = platform::clipboard_sequence();
        if let Piece::Text { text, .. } = piece {
            super::expect_echo(text, None);
        }
        self.last = Some(piece.clone());
        Ok(())
    }

    fn press(&mut self) -> AppResult<()> {
        platform::send_paste()
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

impl Real<'_> {
    /// 剪贴板里还是我们写的。序列号变了也可能是输入法把刚复制的东西原样又写了一遍（微信输入法会这样），
    /// 看看内容，一样的不算换了
    fn still_ours(&mut self) -> bool {
        let now = platform::clipboard_sequence();
        if now == self.ours {
            return true;
        }
        let same = match &self.last {
            Some(Piece::Text { text, .. }) => platform::clipboard_read_text()
                .is_some_and(|t| super::normalize_text(&t) == super::normalize_text(text)),
            Some(Piece::File(path)) => {
                matches!(platform::clipboard_read_picture(), Some(Picture::Files(now)) if now == [path.clone()])
            }
            None => false,
        };
        if same {
            self.ours = now;
        }
        same
    }

    /// 把用户原来的剪贴板放回去。没写过的不用放；用户自己又复制了别的，留着他的
    fn put_back(&mut self, backup: Option<platform::ClipboardBackup>) {
        if self.last.is_none() || !self.still_ours() {
            return;
        }
        let Some(backup) = backup else {
            tracing::debug!("一个一个贴：原来的剪贴板太大，没有备份，留着最后贴的那个");
            return;
        };
        let _ignore = super::IgnoreGuard::begin(self.app);
        platform::clipboard_restore(backup);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Piece {
        Piece::File(name.into())
    }

    fn text(text: &str) -> Piece {
        Piece::Text { text: text.into(), html: None, rtf: None }
    }

    #[test]
    fn the_list_is_written_the_way_it_is_compared() {
        for (exe, bundle) in FIRST_ONLY {
            assert!(exe.ends_with(".exe") && *exe == exe.to_lowercase(), "{exe}");
            assert!(bundle.contains('.') && *bundle == bundle.to_lowercase(), "{bundle}");
            assert!(listed(exe) && listed(bundle));
        }
        for other in ["", "wechat.exe", "com.google.chrome", "chrome.exe", "vscode", "code", "com.microsoft.vscode.helper"] {
            assert!(!listed(other), "{other}");
        }
    }

    #[test]
    fn manual_mode_sends_each_file_in_click_order_even_for_unknown_targets() {
        assert!(!use_separate_paste(false, Some("other.exe")));
        assert!(use_separate_paste(false, Some("code.exe")));
        assert!(use_separate_paste(true, Some("other.exe")));
        assert!(use_separate_paste(true, None));
        let mut desk = Fake::default();
        let pieces = join_texts(vec![file("middle.png"), file("right.jpg"), file("left.png")]);
        let (done, end) = paste_each(&mut desk, &pieces);
        assert!(done == 3 && matches!(end, End::All));
        let writes: Vec<_> = desk.log.iter().filter(|s| s.starts_with('写')).map(String::as_str).collect();
        assert_eq!(writes, ["写 middle.png", "写 right.jpg", "写 left.png"]);
        assert_eq!(desk.log.iter().filter(|s| *s == "按").count(), 3);
    }

    #[test]
    fn only_two_or_more_files_are_worth_it() {
        assert!(!worth_it(&[]));
        assert!(!worth_it(&[file("a.png")]));
        assert!(!worth_it(&[text("一"), file("a.png"), text("二")]));
        assert!(!worth_it(&[text("一"), text("二"), text("三")]));
        assert!(worth_it(&[file("a.png"), text("一"), file("b.pdf")]));
    }

    #[test]
    fn neighbouring_texts_become_one_and_files_keep_their_order() {
        let rich = Piece::Text { text: "一".into(), html: Some("<b>一</b>".into()), rtf: Some("{}".into()) };
        let joined = join_texts(vec![rich.clone(), text("二"), file("a"), text(""), file("b"), rich.clone(), file("c")]);
        // 拼过的只剩纯文字；单独一段的格式还在；空的不占一次
        assert_eq!(joined, [text("一\n二"), file("a"), file("b"), rich, file("c")]);
    }

    #[test]
    fn only_files_that_are_surely_gone_are_skipped() {
        let here = std::env::temp_dir().join(format!("chenocr-one-by-one-{}", std::process::id()));
        std::fs::write(&here, b"x").unwrap();
        assert!(!Piece::File(here.clone()).gone());
        std::fs::remove_file(&here).unwrap();
        assert!(Piece::File(here).gone());
        assert!(!text("字").gone());
    }

    /// 假的桌面：记下做过什么，到了第几次 `check` 就说停
    #[derive(Default)]
    struct Fake {
        log: Vec<String>,
        checks: usize,
        stop: Option<(usize, fn() -> End)>,
        broken: Option<&'static str>,
    }

    impl Fake {
        fn act(&mut self, name: &'static str, line: String) -> AppResult<()> {
            if self.broken == Some(name) {
                return Err(AppError::msg("坏了"));
            }
            self.log.push(line);
            Ok(())
        }
    }

    impl Desk for Fake {
        fn check(&mut self) -> Option<End> {
            self.checks += 1;
            self.stop.filter(|(at, _)| *at == self.checks).map(|(_, end)| end())
        }

        fn write(&mut self, piece: &Piece) -> AppResult<()> {
            let name = match piece {
                Piece::File(path) => path.display().to_string(),
                Piece::Text { text, .. } => text.clone(),
            };
            self.act("write", format!("写 {name}"))
        }

        fn press(&mut self) -> AppResult<()> {
            self.act("press", "按".into())
        }

        fn wait(&mut self, time: Duration) {
            self.log.push(format!("等 {}", time.as_millis()));
        }
    }

    #[test]
    fn each_one_is_written_pressed_and_waited_for() {
        let mut desk = Fake::default();
        let (done, end) = paste_each(&mut desk, &[file("a"), text("字"), file("b")]);
        assert!(done == 3 && matches!(end, End::All));
        assert_eq!(
            desk.log,
            ["写 a", "等 40", "按", "等 400", "写 字", "等 40", "按", "等 400", "写 b", "等 40", "按", "等 800"]
        );
        assert_eq!(desk.checks, 6, "写之前、按之前各看一次");
    }

    #[test]
    fn it_stops_before_writing_or_pressing_the_next_one() {
        let three = [file("a"), file("b"), file("c")];
        // 第一个贴完用户就切走了：第二个连剪贴板都不写
        let mut desk = Fake { stop: Some((3, || End::Moved)), ..Default::default() };
        let (done, end) = paste_each(&mut desk, &three);
        assert!(done == 1 && matches!(end, End::Moved));
        assert_eq!(desk.log, ["写 a", "等 40", "按", "等 400"]);

        // 第二个写好了、还没按，用户自己复制了东西：不按，不然贴出去的是他复制的
        let mut desk = Fake { stop: Some((4, || End::Copied)), ..Default::default() };
        let (done, end) = paste_each(&mut desk, &three);
        assert!(done == 1 && matches!(end, End::Copied));
        assert_eq!(desk.log, ["写 a", "等 40", "按", "等 400", "写 b", "等 40"]);

        for (broken, log) in [("write", &[][..]), ("press", &["写 a", "等 40"][..])] {
            let mut desk = Fake { broken: Some(broken), ..Default::default() };
            let (done, end) = paste_each(&mut desk, &three);
            assert!(done == 0 && matches!(end, End::Failed(_)), "{broken}");
            assert_eq!(desk.log, log);
        }
    }

    #[test]
    fn it_only_speaks_up_when_something_was_left_out() {
        let say = |done, total, missing, end: End| report(done, total, missing, &end).map(|(_, message)| message);
        assert_eq!(say(3, 3, 0, End::All), None);
        assert_eq!(say(2, 3, 1, End::All).unwrap(), "有的文件找不到了，只贴了 2/3 个");
        assert_eq!(say(0, 3, 0, End::Moved).unwrap(), "要粘贴的窗口不在最前面，没有贴");
        assert_eq!(say(2, 5, 0, End::Moved).unwrap(), "窗口换了，只贴了 2/5 个");
        assert_eq!(say(1, 5, 0, End::Copied).unwrap(), "剪贴板换了内容，只贴了 1/5 个");
        assert_eq!(say(1, 5, 0, End::Failed(AppError::msg("坏了"))).unwrap(), "只贴了 1/5 个：坏了");
    }
}
