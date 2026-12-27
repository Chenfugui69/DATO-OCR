//! 更新走到哪一步了。只管状态怎么变，不碰界面、网络、磁盘，好逐条做单测。
//!
//! ```text
//! 没有更新 ─检查到─▶ 有新版本 ─下载─▶ 下载中 ─下完并验过─▶ 等重启 ─用户点了─▶ 正在换
//!                      ▲               │ │                  ▲          │
//!                      └─取消、自动的失败┘ └用户点的失败▶ 失败    └─被挡住、出错┘
//! ```
//!
//! 「等重启」会一直停在那儿：从这一步往下走只有用户点「重启更新」这一条路（见 `apply.rs`）。

use std::path::PathBuf;

use serde::Serialize;

use super::{is_newer, Platform, UpdateInfo, UpdateStatus};
use crate::settings::UpdateSettings;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// 自动检查：查成了隔这么久再查
pub const CHECK_EVERY: i64 = 6 * HOUR;
/// 没查成（多半是刚好断网）早点再试，别白等六小时
pub const CHECK_RETRY: i64 = 30 * MINUTE;
/// 自动下载连着失败这么多次，就在侧栏显示出来，让用户自己点（否则他一直不知道有新版本）
const AUTO_GIVE_UP: u32 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// 没有更新
    #[default]
    Idle,
    /// 有新版本，还没下载
    Available,
    Downloading,
    /// 用户点的下载，重试用完了还是没下来
    Failed,
    /// 下好了、验过签名了，等用户点「重启更新」
    Ready,
    /// 用户点了，正在换成新版本
    Applying,
}

/// 要换成的那个版本
#[derive(Clone, Debug)]
pub struct Target {
    pub info: UpdateInfo,
    pub package: Platform,
    /// 是哪份清单说的（清单的地址）。换渠道后读到一份旧清单时，靠它看出不是撤回发布
    pub source: String,
}

/// 一次下载任务。`epoch` 是它的代次：取消、换了目标，代次就往前走，旧任务看到就停
#[derive(Clone, Debug)]
pub struct Job {
    pub epoch: u64,
    pub target: Target,
}

/// 侧栏那一行、自动下载要看的开关
#[derive(Clone, Copy, Debug, Default)]
pub struct Switches {
    /// 自动检查和自动下载都开着
    pub auto_download: bool,
    pub offline: bool,
    /// 这个版本用户点过「不显示更新提示」
    pub skipped: bool,
    /// 正在录屏、长截图、保存录制
    pub recording: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Flow {
    checking: bool,
    last_check: Option<i64>,
    /// 下一次自动检查的时间（毫秒，墙上时间：电脑睡着的那段也算）
    next_check: i64,
    /// 「检查」出的错。下载的错另放，两边不互相覆盖
    error: Option<String>,
    target: Option<Target>,
    phase: Phase,
    progress: Option<f32>,
    /// 「下载 / 换新」出的错
    download_error: Option<String>,
    /// 这次下载是用户点的（自动的失败了不打扰人）
    by_user: bool,
    /// 自动下载连着失败了几次
    auto_fails: u32,
    /// 过了这个时间才再自动下载
    auto_after: i64,
    /// 用户自己取消过这个版本的下载：不再自动开始，等他自己点
    held: bool,
    /// 有值 = 这份程序不能自己换新，只能手动下载
    manual_reason: Option<String>,
    /// 下好的包
    staged: Option<PathBuf>,
    epoch: u64,
}

impl Flow {
    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn version(&self) -> Option<&str> {
        self.target.as_ref().map(|t| t.info.version.as_str())
    }

    /// 磁盘上哪个版本的包正用着（在下、下好了、正在换），别的都可以清掉
    pub fn using(&self) -> Option<&str> {
        match self.phase {
            Phase::Downloading | Phase::Ready | Phase::Applying => self.version(),
            Phase::Idle | Phase::Available | Phase::Failed => None,
        }
    }

    pub fn is_manual(&self) -> bool {
        self.manual_reason.is_some()
    }

    pub fn manual_reason(&self) -> Option<&str> {
        self.manual_reason.as_deref()
    }

    pub fn set_manual_reason(&mut self, reason: Option<String>) {
        self.manual_reason = reason;
    }

    // ── 检查 ──

    /// 开始检查。已经在查就返回 false
    pub fn check_begin(&mut self) -> bool {
        if self.checking {
            return false;
        }
        self.checking = true;
        self.error = None;
        true
    }

    pub fn check_failed(&mut self, error: String, now: i64) {
        self.checking = false;
        self.last_check = Some(now);
        self.next_check = now + CHECK_RETRY;
        self.error = Some(error);
    }

    /// 查到一半不查了（打开了离线模式）：当没查过，下次该查还查
    pub fn check_dropped(&mut self) {
        self.checking = false;
    }

    /// 该自动检查了没有
    pub fn check_due(&self, now: i64) -> bool {
        // 下次检查离现在超过六小时：系统时间往回调过，不能真的等到那时候
        now >= self.next_check || self.next_check - now > CHECK_EVERY
    }

    /// 检查成功。`source` 是读到的那份清单，`latest` 是它说的新版本（没有比现在新的就是 None）。
    /// 返回 true = 手上的下载、下好的包不要了，磁盘上的要清掉。
    ///
    /// 检查可能和下载撞在一起，所以先和手上的目标比，不能直接盖掉
    pub fn checked(&mut self, source: &str, latest: Option<Target>, now: i64) -> bool {
        self.checking = false;
        self.last_check = Some(now);
        self.next_check = now + CHECK_EVERY;
        self.error = None;
        if self.phase == Phase::Applying {
            return false;
        }
        let Some(old) = self.target.as_mut() else {
            if let Some(new) = latest {
                self.aim(new);
            }
            return false;
        };
        match latest {
            Some(new) if is_newer(&new.info.version, &old.info.version) => {
                self.aim(new);
                true
            }
            Some(new) if new.info.version == old.info.version => {
                // 同一个版本：已经在下、下好了的照旧，只把更新简介换成新的
                old.info = new.info;
                if matches!(self.phase, Phase::Available | Phase::Failed) {
                    old.package = new.package;
                    old.source = new.source;
                }
                false
            }
            // 更低的、或者说没有新版本：同一份清单说的才算撤回发布；换了渠道读到的旧清单不理
            _ if old.source != source => false,
            Some(new) => {
                self.aim(new);
                true
            }
            None => {
                self.forget();
                true
            }
        }
    }

    /// 换成这个目标，从头来。始终只认最新的一个
    fn aim(&mut self, target: Target) {
        self.forget();
        self.target = Some(target);
        self.phase = Phase::Available;
    }

    fn forget(&mut self) {
        self.target = None;
        self.phase = Phase::Idle;
        self.progress = None;
        self.download_error = None;
        self.by_user = false;
        self.auto_fails = 0;
        self.auto_after = 0;
        self.held = false;
        self.staged = None;
        self.epoch += 1;
    }

    // ── 下载 ──

    /// 开始下载。返回要干的活；已经在下、已经下好的返回 None
    pub fn download_begin(&mut self, by_user: bool) -> Option<Job> {
        match self.phase {
            // 正在自动下载时用户也点了：接着同一个，只是从现在起当成用户点的
            Phase::Downloading => {
                self.by_user |= by_user;
                None
            }
            Phase::Available | Phase::Failed => {
                let target = self.target.clone()?;
                self.phase = Phase::Downloading;
                self.progress = None;
                self.download_error = None;
                self.by_user = by_user;
                if by_user {
                    self.held = false;
                }
                self.epoch += 1;
                Some(Job {
                    epoch: self.epoch,
                    target,
                })
            }
            Phase::Idle | Phase::Ready | Phase::Applying => None,
        }
    }

    fn is_current(&self, epoch: u64) -> bool {
        self.phase == Phase::Downloading && self.epoch == epoch
    }

    pub fn download_progress(&mut self, epoch: u64, progress: Option<f32>) {
        if self.is_current(epoch) {
            self.progress = progress;
        }
    }

    /// 下完了、验过了。返回 false = 这个任务早就不算数了
    pub fn download_done(&mut self, epoch: u64, file: PathBuf) -> bool {
        if !self.is_current(epoch) {
            return false;
        }
        self.phase = Phase::Ready;
        self.progress = None;
        self.download_error = None;
        self.auto_fails = 0;
        self.staged = Some(file);
        true
    }

    pub fn download_failed(&mut self, epoch: u64, error: String, now: i64) {
        if !self.is_current(epoch) {
            return;
        }
        self.progress = None;
        if self.by_user {
            self.phase = Phase::Failed;
            self.download_error = Some(error);
        } else {
            // 自动的失败了不打扰人，过一阵再试
            self.phase = Phase::Available;
            self.auto_fails += 1;
            self.auto_after = now + backoff(self.auto_fails);
        }
    }

    /// 用户点了「取消下载」。下了一半的留着，下次接着下
    pub fn cancel(&mut self) -> bool {
        if self.phase != Phase::Downloading {
            return false;
        }
        self.stop();
        // 开着自动更新的话，不能一分钟后又自己下起来
        self.held = true;
        true
    }

    /// 关掉了自动更新：正在自动下载的停掉，用户点的不动
    pub fn cancel_auto(&mut self) -> bool {
        if self.phase != Phase::Downloading || self.by_user {
            return false;
        }
        self.stop();
        true
    }

    /// 打开了离线模式：不管谁点的都停
    pub fn go_offline(&mut self) -> bool {
        if self.phase != Phase::Downloading {
            return false;
        }
        self.stop();
        true
    }

    fn stop(&mut self) {
        self.phase = Phase::Available;
        self.progress = None;
        self.by_user = false;
        self.epoch += 1;
    }

    /// 用户点了「不显示更新提示」：下载停掉，下好的不要了。返回 true = 要清磁盘
    pub fn skip(&mut self, version: &str) -> bool {
        if self.version() != Some(version) || matches!(self.phase, Phase::Idle | Phase::Applying) {
            return false;
        }
        self.stop();
        self.download_error = None;
        self.staged = None;
        true
    }

    /// 现在该不该自动开始下载
    pub fn auto_due(&self, now: i64, on: Switches) -> bool {
        self.phase == Phase::Available
            && on.auto_download
            && !on.offline
            && !on.skipped
            && !on.recording
            && !self.held
            && self.manual_reason.is_none()
            // 差得比最长的间隔还远：系统时间往回调过
            && (now >= self.auto_after || self.auto_after - now > backoff(u32::MAX))
    }

    // ── 换成新版本 ──

    /// 上次就下好的包（重开软件后）
    pub fn restore(&mut self, target: Target, file: PathBuf, error: Option<String>) {
        self.aim(target);
        self.phase = Phase::Ready;
        self.staged = Some(file);
        self.download_error = error;
    }

    /// 开始换。只有下好了才行，连点只有第一下算数
    pub fn apply_begin(&mut self) -> Option<(Target, PathBuf)> {
        if self.phase != Phase::Ready {
            return None;
        }
        let found = (self.target.clone()?, self.staged.clone()?);
        self.phase = Phase::Applying;
        self.download_error = None;
        Some(found)
    }

    /// 被手上的活挡住了、或者没换成：退回等重启
    pub fn apply_back(&mut self, error: Option<String>) {
        if self.phase == Phase::Applying {
            self.phase = Phase::Ready;
            self.download_error = error;
        }
    }

    /// 磁盘上那个包坏了：得重新下
    pub fn apply_broken(&mut self, error: String) {
        if self.phase == Phase::Applying {
            self.phase = Phase::Failed;
            self.staged = None;
            self.download_error = Some(error);
            self.by_user = true;
        }
    }

    // ── 给界面 ──

    /// 自动下载不顶用了，得让用户知道
    fn auto_stuck(&self) -> bool {
        self.held || self.auto_fails >= AUTO_GIVE_UP
    }

    pub fn status(&self, current: String, settings: &UpdateSettings) -> UpdateStatus {
        let skipped = self.version() == Some(settings.skipped_version.as_str());
        let tr = |s: &Option<String>| s.as_ref().map(crate::i18n::text);
        UpdateStatus {
            current,
            checking: self.checking,
            last_check: self.last_check,
            error: tr(&self.error),
            available: self.target.as_ref().map(|t| t.info.clone()),
            phase: self.phase,
            progress: self.progress,
            download_error: tr(&self.download_error),
            by_user: self.by_user,
            manual_reason: tr(&self.manual_reason),
            sidebar: row_visible(
                self.phase,
                self.by_user,
                settings.auto_check && settings.auto_download,
                self.auto_stuck(),
                skipped,
                self.is_manual(),
            ),
        }
    }
}

/// 自动下载失败后隔多久再试：10 分钟、30 分钟、2 小时，之后跟着六小时一次的检查走
fn backoff(fails: u32) -> i64 {
    match fails {
        0 => 0,
        1 => 10 * MINUTE,
        2 => 30 * MINUTE,
        3 => 2 * HOUR,
        _ => CHECK_EVERY,
    }
}

/// 侧栏那一行显示不显示。只在这里算，页面不自己判断
fn row_visible(phase: Phase, by_user: bool, auto_download: bool, auto_stuck: bool, skipped: bool, manual: bool) -> bool {
    if skipped {
        return false;
    }
    match phase {
        Phase::Idle => false,
        Phase::Ready | Phase::Applying | Phase::Failed => true,
        // 自动下载是静默的，下完才出现
        Phase::Downloading => by_user,
        Phase::Available => !auto_download || auto_stuck || manual,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GITHUB: &str = "https://github/latest.json";
    const GITEE: &str = "https://gitee/latest-cn.json";

    fn target(version: &str, source: &str) -> Target {
        Target {
            info: UpdateInfo {
                version: version.into(),
                ..Default::default()
            },
            package: Platform {
                url: format!("https://x/{version}"),
                signature: format!("sig-{version}"),
                size: None,
            },
            source: source.into(),
        }
    }

    fn found(version: &str) -> Flow {
        let mut f = Flow::default();
        assert!(f.check_begin());
        assert!(!f.check_begin(), "正在查时再点一次不重复查");
        assert!(!f.checked(GITHUB, Some(target(version, GITHUB)), 0));
        f
    }

    fn ready(version: &str) -> Flow {
        let mut f = found(version);
        let job = f.download_begin(true).unwrap();
        assert!(f.download_done(job.epoch, "/x/pkg".into()));
        f
    }

    fn settings(auto_check: bool, auto_download: bool, skipped: &str) -> UpdateSettings {
        UpdateSettings {
            auto_check,
            auto_download,
            skipped_version: skipped.into(),
            ..Default::default()
        }
    }

    const AUTO_ON: Switches = Switches {
        auto_download: true,
        offline: false,
        skipped: false,
        recording: false,
    };

    #[test]
    fn click_download_then_restart() {
        let mut f = found("0.4.0");
        assert_eq!(f.phase(), Phase::Available);
        assert!(f.apply_begin().is_none(), "没下好不能换");
        let job = f.download_begin(true).unwrap();
        assert!(f.download_begin(true).is_none(), "连点只起一个任务");
        f.download_progress(job.epoch, Some(0.42));
        assert_eq!(f.status("0.3.5".into(), &settings(true, false, "")).progress, Some(0.42));
        assert!(f.download_done(job.epoch, "/x/pkg".into()));
        assert_eq!(f.phase(), Phase::Ready);
        // 下好之后自己不会再往下走
        assert!(f.download_begin(false).is_none());
        assert_eq!(f.phase(), Phase::Ready);
        let (t, file) = f.apply_begin().unwrap();
        assert_eq!((t.info.version.as_str(), file), ("0.4.0", "/x/pkg".into()));
        assert!(f.apply_begin().is_none(), "连点只有第一下算数");
        // 被录屏挡住：退回等重启，不带报错
        f.apply_back(None);
        assert_eq!(f.phase(), Phase::Ready);
        assert!(f.apply_begin().is_some());
        f.apply_broken("坏了".into());
        assert_eq!(f.phase(), Phase::Failed);
        assert!(f.download_begin(true).is_some(), "坏了的能重新下");
    }

    #[test]
    fn failures_tell_the_user_only_when_he_asked() {
        let mut f = found("0.4.0");
        let job = f.download_begin(true).unwrap();
        f.download_failed(job.epoch, "断了".into(), 0);
        assert_eq!(f.phase(), Phase::Failed);

        // 自动的：退回「有新版本」，按 10 分钟、30 分钟、2 小时隔开，三次之后才露面
        let mut f = found("0.4.0");
        let on = settings(true, true, "");
        let mut now = 0;
        for (n, wait) in [10 * MINUTE, 30 * MINUTE, 2 * HOUR, 6 * HOUR].into_iter().enumerate() {
            assert!(f.auto_due(now, AUTO_ON));
            let job = f.download_begin(false).unwrap();
            f.download_failed(job.epoch, "断了".into(), now);
            assert_eq!(f.phase(), Phase::Available);
            let status = f.status("0.3.5".into(), &on);
            assert_eq!(status.download_error, None);
            assert_eq!(status.sidebar, n >= 2, "第 {} 次失败", n + 1);
            assert!(!f.auto_due(now + wait - 1, AUTO_ON));
            now += wait;
        }
        // 系统时间往回调了几年：不能真的等那么久
        assert!(f.auto_due(now - 1000 * 24 * HOUR, AUTO_ON));
    }

    #[test]
    fn auto_download_conditions() {
        let f = found("0.4.0");
        assert!(f.auto_due(0, AUTO_ON));
        for off in [
            Switches { auto_download: false, ..AUTO_ON },
            Switches { offline: true, ..AUTO_ON },
            Switches { skipped: true, ..AUTO_ON },
            Switches { recording: true, ..AUTO_ON },
        ] {
            assert!(!f.auto_due(0, off), "{off:?}");
        }
        let mut manual = found("0.4.0");
        manual.set_manual_reason(Some("开发版".into()));
        assert!(!manual.auto_due(0, AUTO_ON));
        assert!(!Flow::default().auto_due(0, AUTO_ON));
        assert!(!ready("0.4.0").auto_due(0, AUTO_ON));
    }

    #[test]
    fn click_takes_over_the_silent_download() {
        let mut f = found("0.4.0");
        let on = settings(true, true, "");
        let job = f.download_begin(false).unwrap();
        assert!(!f.status("0.3.5".into(), &on).sidebar, "自动下载时侧栏不出声");
        assert!(f.download_begin(true).is_none(), "接着同一个任务，不重下");
        assert!(f.status("0.3.5".into(), &on).sidebar);
        assert!(!f.cancel_auto(), "已经算用户点的了，关掉自动更新也不停");
        f.download_failed(job.epoch, "断了".into(), 0);
        assert_eq!(f.phase(), Phase::Failed);
    }

    #[test]
    fn cancel_keeps_quiet_until_clicked_again() {
        let mut f = found("0.4.0");
        let job = f.download_begin(true).unwrap();
        assert!(f.cancel());
        assert!(!f.cancel());
        assert_eq!(f.phase(), Phase::Available);
        assert!(f.epoch() > job.epoch, "旧任务看代次就知道自己该停了");
        // 停得慢一步的旧任务说什么都不算
        f.download_progress(job.epoch, Some(0.9));
        assert!(!f.download_done(job.epoch, "/x/pkg".into()));
        f.download_failed(job.epoch, "断了".into(), 0);
        assert_eq!(f.phase(), Phase::Available);
        // 开着自动更新也不会自己又下起来，但侧栏要看得到
        assert!(!f.auto_due(i64::MAX / 2, AUTO_ON));
        assert!(f.status("0.3.5".into(), &settings(true, true, "")).sidebar);
        assert!(f.download_begin(true).is_some());
        assert!(f.go_offline());
        assert!(f.auto_due(0, AUTO_ON), "离线停下的，联网后可以接着自动下");
    }

    #[test]
    fn turning_auto_off_stops_only_the_silent_one() {
        let mut f = found("0.4.0");
        f.download_begin(false).unwrap();
        assert!(f.cancel_auto());
        assert_eq!(f.phase(), Phase::Available);
        assert!(!ready("0.4.0").cancel_auto(), "已经下好的不动");
    }

    #[test]
    fn check_while_downloading_or_ready() {
        // 同一个版本：不动进度，只换简介
        let mut f = found("0.4.0");
        let job = f.download_begin(true).unwrap();
        let mut again = target("0.4.0", GITEE);
        again.info.notes = Some("改过的简介".into());
        assert!(!f.checked(GITEE, Some(again), 0));
        assert_eq!(f.phase(), Phase::Downloading);
        assert_eq!(f.epoch(), job.epoch);
        assert_eq!(f.target.as_ref().unwrap().info.notes.as_deref(), Some("改过的简介"));
        assert_eq!(f.target.as_ref().unwrap().source, GITHUB);

        // 更高的版本：旧的停掉，从头来
        assert!(f.checked(GITHUB, Some(target("0.5.0", GITHUB)), 0));
        assert_eq!((f.phase(), f.version()), (Phase::Available, Some("0.5.0")));
        assert!(!f.download_done(job.epoch, "/x/old".into()));

        // 换了渠道读到旧清单、或者那边说没有：不算撤回
        let mut f = ready("0.5.0");
        assert!(!f.checked(GITEE, Some(target("0.4.0", GITEE)), 0));
        assert!(!f.checked(GITEE, None, 0));
        assert_eq!((f.phase(), f.version()), (Phase::Ready, Some("0.5.0")));
        // 同一份清单说没有了：撤回发布，下好的也不装
        assert!(f.checked(GITHUB, Some(target("0.4.0", GITHUB)), 0));
        assert_eq!((f.phase(), f.version()), (Phase::Available, Some("0.4.0")));
        assert!(f.checked(GITHUB, None, 0));
        assert_eq!((f.phase(), f.version()), (Phase::Idle, None));

        // 正在换的时候查到什么都不理
        let mut f = ready("0.4.0");
        f.apply_begin().unwrap();
        assert!(!f.checked(GITHUB, Some(target("0.5.0", GITHUB)), 0));
        assert!(!f.checked(GITHUB, None, 0));
        assert_eq!((f.phase(), f.version()), (Phase::Applying, Some("0.4.0")));
    }

    #[test]
    fn check_errors_do_not_touch_the_download() {
        let mut f = ready("0.4.0");
        // 查到一半打开了离线模式：不算没查成，关掉离线马上还能再查，也不留红字
        let due = f.check_due(CHECK_EVERY);
        assert!(due && f.check_begin());
        f.check_dropped();
        assert_eq!(f.check_due(CHECK_EVERY), due);
        assert!(f.status("0.3.5".into(), &settings(true, false, "")).error.is_none());
        assert!(f.check_begin());
        f.check_failed("连不上".into(), 1000);
        let s = f.status("0.3.5".into(), &settings(true, false, ""));
        assert_eq!(s.error.as_deref(), Some("连不上"));
        assert_eq!((s.phase, s.download_error), (Phase::Ready, None));
    }

    #[test]
    fn check_schedule() {
        let mut f = Flow::default();
        assert!(f.check_due(1000));
        f.check_begin();
        f.checked(GITHUB, None, 1000);
        assert!(!f.check_due(1000 + CHECK_EVERY - 1));
        assert!(f.check_due(1000 + CHECK_EVERY));
        f.check_begin();
        f.check_failed("断网".into(), 1000);
        assert!(!f.check_due(1000 + CHECK_RETRY - 1));
        assert!(f.check_due(1000 + CHECK_RETRY));
        // 系统时间调回去了
        assert!(f.check_due(1000 - 24 * HOUR));
    }

    #[test]
    fn skip_drops_the_download() {
        let mut f = ready("0.4.0");
        assert!(!f.skip("0.3.9"));
        assert_eq!(f.using(), Some("0.4.0"));
        assert!(f.skip("0.4.0"));
        assert_eq!(f.using(), None, "磁盘上的可以清了");
        assert!(f.apply_begin().is_none());
        assert!(!f.status("0.3.5".into(), &settings(true, false, "0.4.0")).sidebar);
        let mut f = ready("0.4.0");
        f.apply_begin().unwrap();
        assert!(!f.skip("0.4.0"), "正在换了，来不及了");
    }

    #[test]
    fn restored_after_reopen() {
        let mut f = Flow::default();
        f.restore(target("0.4.0", GITHUB), "/x/pkg".into(), Some("上次没有装成功，再点一次试试".into()));
        let s = f.status("0.3.5".into(), &settings(true, true, ""));
        assert_eq!((s.phase, s.sidebar), (Phase::Ready, true));
        assert!(s.download_error.is_some());
        assert!(f.apply_begin().is_some());
    }

    /// 侧栏那一行的全部组合：先列出该显示的，其余都不该显示
    #[test]
    fn row_visibility_table() {
        use Phase::*;
        for phase in [Idle, Available, Downloading, Failed, Ready, Applying] {
            for bits in 0..32u8 {
                let on = |n: u8| bits & (1 << n) != 0;
                let (by_user, auto, stuck, skipped, manual) = (on(0), on(1), on(2), on(3), on(4));
                let want = !skipped
                    && match phase {
                        Idle => false,
                        Failed | Ready | Applying => true,
                        Downloading => by_user,
                        Available => !auto || stuck || manual,
                    };
                assert_eq!(row_visible(phase, by_user, auto, stuck, skipped, manual), want, "{phase:?} {bits:05b}");
            }
        }
        // 几个最要紧的写死，免得上面两边一起写错
        assert!(row_visible(Available, false, false, false, false, false));
        assert!(!row_visible(Available, false, true, false, false, false));
        assert!(!row_visible(Downloading, false, true, false, false, false));
        assert!(row_visible(Ready, false, true, false, false, false));
        assert!(!row_visible(Ready, false, true, false, true, false));
    }
}
