//! 手里还有效的、收到的验证码（短信、邮件、别的设备同步来的），给输入框旁边的提示用。
//!
//! 只放在内存里，退出就没了；不写库、不写日志。和剪贴板历史各管各的：历史里到时自动删了，
//! 这里照样按短信里写的有效期算。
//!
//! 这里的中文是拿来比对短信内容的词，不是界面文案（`scripts/backend-strings.mjs` 跳过这个文件）。

use parking_lot::Mutex;

use crate::platform::fields::typeable;
use crate::storage::now_ms;
use crate::totp::sites;

/// 最多留几条
const MAX: usize = 5;
/// 短信里没写有效期的，按这么久算
const DEFAULT_MINUTES: i64 = 5;
/// 写得再长也只认这么久：过了十分钟还没用的，多半不会再用了，别一直挂着
const MAX_MINUTES: i64 = 10;

/// 验证码是怎么来的。设置里各有各的开关
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Sms,
    Mail,
}

/// 哪几种：一条验证码从哪几条路来过、现在提示哪几种
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kinds {
    pub sms: bool,
    pub mail: bool,
}

impl Kinds {
    pub fn has(self, kind: Kind) -> bool {
        match kind {
            Kind::Sms => self.sms,
            Kind::Mail => self.mail,
        }
    }

    pub fn add(&mut self, kind: Kind) {
        match kind {
            Kind::Sms => self.sms = true,
            Kind::Mail => self.mail = true,
        }
    }

    /// 有没有一样的
    pub fn meets(self, other: Self) -> bool {
        (self.sms && other.sms) || (self.mail && other.mail)
    }
}

impl From<Kind> for Kinds {
    fn from(kind: Kind) -> Self {
        let mut kinds = Self::default();
        kinds.add(kind);
        kinds
    }
}

/// 一条收到的验证码。没有 `Debug`：里面有验证码
#[derive(Clone)]
pub struct Received {
    pub id: u64,
    pub code: String,
    /// 从哪几条路来的：同一个码短信、邮件都发了的，有一种开着就提示
    pub kinds: Kinds,
    /// 谁发来的：短信开头【】里的名字；没有就是从哪收到的（「信息」、发件人、设备名）
    pub from: String,
    /// 短信里写明了只给哪个网站用（`@example.com #123456`）
    pub bound: Option<String>,
    pub at_ms: i64,
    pub until_ms: i64,
    /// 填过了：不再自己弹出来
    pub used: bool,
}

#[derive(Default)]
struct Recent {
    items: Vec<Received>,
    next: u64,
}

impl Recent {
    fn push(&mut self, kind: Kind, code: &str, source: &str, origin: &str, now: i64) -> bool {
        let code = code.trim();
        // 内容可能是别的设备同步过来的，什么都有可能；这里收下的，用户点一下就会替他打进别的程序
        if !typeable(code) {
            return false;
        }
        self.prune(now);
        let until = now + minutes_valid(origin).unwrap_or(DEFAULT_MINUTES).clamp(1, MAX_MINUTES) * 60_000;
        if let Some(old) = self.items.iter_mut().find(|r| r.code == code) {
            // 同一条从两条路来（自己连着邮箱，别的设备又同步过来一次；短信和邮件各发了一遍）：记下来路，更新时间
            old.kinds.add(kind);
            old.at_ms = now;
            old.until_ms = old.until_ms.max(until);
            old.bound = old.bound.take().or_else(|| bound_site(origin, code));
            return true;
        }
        self.next += 1;
        self.items.push(Received {
            id: self.next,
            code: code.to_string(),
            kinds: kind.into(),
            from: signature(origin).unwrap_or_else(|| source.trim().chars().take(40).collect()),
            bound: bound_site(origin, code),
            at_ms: now,
            until_ms: until,
            used: false,
        });
        let extra = self.items.len().saturating_sub(MAX);
        self.items.drain(..extra);
        true
    }

    /// 丢掉过期的。返回丢了没有
    fn prune(&mut self, now: i64) -> bool {
        let before = self.items.len();
        // 比"刚收到"还早：用户把电脑时间往回调了，时间没法信了，也丢掉
        self.items.retain(|r| now < r.until_ms && now >= r.at_ms - 60_000);
        self.items.len() != before
    }

    /// 还能提示的（`on` = 哪几种开着），新的在前
    fn usable(&self, on: Kinds, now: i64) -> impl Iterator<Item = &Received> {
        self.items.iter().rev().filter(move |r| r.kinds.meets(on) && !r.used && now < r.until_ms)
    }
}

static RECENT: Mutex<Recent> = Mutex::new(Recent { items: Vec::new(), next: 0 });

/// 收到一个。那种关着的别拿来（见 `code_hint::received`）。
/// `origin` 是短信、邮件的原文，只用来看有效期、发件人和绑定的网站，不留下来。返回 false = 不像验证码，没收
pub fn push(kind: Kind, code: &str, source: &str, origin: &str) -> bool {
    RECENT.lock().push(kind, code, source, origin, now_ms())
}

/// 还没过期、没填过、那种开着的，新的在前
pub fn fresh(on: Kinds) -> Vec<Received> {
    RECENT.lock().usable(on, now_ms()).cloned().collect()
}

/// 有没有能提示的
pub fn any(on: Kinds) -> bool {
    RECENT.lock().usable(on, now_ms()).next().is_some()
}

/// 按编号取（点开看、填入时）
pub fn get(id: u64) -> Option<Received> {
    let now = now_ms();
    RECENT.lock().items.iter().find(|r| r.id == id && now < r.until_ms).cloned()
}

/// 填过了
pub fn mark_used(id: u64) {
    if let Some(item) = RECENT.lock().items.iter_mut().find(|r| r.id == id) {
        item.used = true;
    }
}

/// 丢掉过期的，返回丢了没有（定时调）
pub fn prune() -> bool {
    RECENT.lock().prune(now_ms())
}

// ───────────────────────── 从原文里看 ─────────────────────────

/// 「5 分钟内有效」「valid for 10 minutes」「expires in 5 min」：写的是几分钟。写了好几个的取最长的：
/// 「1 分钟后可重新获取，10 分钟内有效」。留久一点没有坏处，过期的网站自己会拒绝；早早没了用户就得回去翻短信
fn minutes_valid(text: &str) -> Option<i64> {
    const SAYS: &[&str] = &["有效", "有効", "失效", "过期", "過期", "内", "內", "以内", "유효", "이내", "valid", "expire", "within"];
    const UNITS: &[&str] = &["分钟", "分鐘", "分間", "分以内", "分内", "분", "min"];
    let text = text.to_lowercase();
    if !SAYS.iter().any(|w| text.contains(w)) {
        return None;
    }
    UNITS
        .iter()
        .flat_map(|unit| text.match_indices(unit))
        .filter_map(|(at, _)| number_before(&text[..at]))
        .max()
        .filter(|n| *n > 0)
}

/// 紧挨在后面的那个数：`5`、`10 `、`十`、`五`
fn number_before(text: &str) -> Option<i64> {
    let text = text.trim_end();
    let digits: String = text.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    if !digits.is_empty() {
        return digits.parse().ok();
    }
    let word = text.chars().next_back()?;
    "一二三四五六七八九十".chars().position(|c| c == word).map(|at| at as i64 + 1)
}

/// 短信最后一行的 `@example.com #123456`（发送方声明这个码只给这个网站用，手机上的自动填充也认它）
fn bound_site(text: &str, code: &str) -> Option<String> {
    let last = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let mut parts = last.split_whitespace();
    let host = parts.next()?.strip_prefix('@')?;
    let given = parts.next()?.strip_prefix('#')?;
    (given == code).then(|| sites::normalize_host(host)).flatten()
}

/// 短信开头或结尾【】里的签名：国内短信都有，比「信息」两个字有用得多
fn signature(text: &str) -> Option<String> {
    let (_, rest) = text.split_once('【')?;
    let (name, _) = rest.split_once('】')?;
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 16 && !name.contains(['\n', '\r'])).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_800_000_000_000;
    const BOTH: Kinds = Kinds { sms: true, mail: true };

    fn list_on(r: &Recent, on: Kinds, now: i64) -> Vec<String> {
        r.usable(on, now).map(|r| r.code.clone()).collect()
    }

    fn list(r: &Recent, now: i64) -> Vec<String> {
        list_on(r, BOTH, now)
    }

    /// 只提示开着的那种；收下之后才关掉的，马上就不算了
    #[test]
    fn only_the_kinds_that_are_on_are_offered() {
        let mut r = Recent::default();
        r.push(Kind::Sms, "111111", "信息", "", T);
        r.push(Kind::Mail, "222222", "GitHub", "", T + 1);
        assert_eq!(list(&r, T + 2), ["222222", "111111"]);
        assert_eq!(list_on(&r, Kind::Sms.into(), T + 2), ["111111"]);
        assert_eq!(list_on(&r, Kind::Mail.into(), T + 2), ["222222"]);
        assert!(list_on(&r, Kinds::default(), T + 2).is_empty());
    }

    /// 同一个码短信、邮件各来了一遍：哪种开着都提示，还是一条
    #[test]
    fn a_code_that_came_both_ways_needs_only_one_kind_on() {
        for (first, second) in [(Kind::Sms, Kind::Mail), (Kind::Mail, Kind::Sms)] {
            let mut r = Recent::default();
            r.push(first, "482913", "", "", T);
            assert!(list_on(&r, second.into(), T).is_empty());
            r.push(second, "482913", "", "", T + 1000);
            assert_eq!(r.items.len(), 1);
            for on in [first.into(), second.into(), BOTH] {
                assert_eq!(list_on(&r, on, T + 1000), ["482913"], "{on:?}");
            }
            assert!(list_on(&r, Kinds::default(), T + 1000).is_empty());
        }
    }

    #[test]
    fn expires_and_keeps_the_newest_five() {
        let mut r = Recent::default();
        for i in 0..7 {
            assert!(r.push(Kind::Sms, &format!("10000{i}"), "信息", "", T + i));
        }
        assert_eq!(list(&r, T + 10), ["100006", "100005", "100004", "100003", "100002"]);
        assert!(!r.prune(T + 10));
        assert!(r.prune(T + 10 + 5 * 60_000));
        assert!(r.items.is_empty());
    }

    #[test]
    fn the_same_code_again_only_refreshes() {
        let mut r = Recent::default();
        r.push(Kind::Sms, "482913", "信息", "【淘宝】验证码 482913，5分钟内有效", T);
        r.push(Kind::Sms, "482913", "MacBook", "", T + 60_000);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].from, "淘宝");
        assert_eq!(r.items[0].until_ms, T + 6 * 60_000);
    }

    #[test]
    fn used_ones_are_not_offered_again() {
        let mut r = Recent::default();
        r.push(Kind::Sms, "482913", "信息", "", T);
        r.items[0].used = true;
        assert!(list(&r, T).is_empty());
        // 又同步过来一次，还是用过的
        r.push(Kind::Sms, "482913", "MacBook", "", T + 1000);
        assert!(list(&r, T + 1000).is_empty());
    }

    #[test]
    fn the_clock_going_back_drops_them() {
        let mut r = Recent::default();
        r.push(Kind::Sms, "482913", "信息", "", T);
        assert!(!r.prune(T - 1000), "差一点点是校时");
        assert!(r.prune(T - 3_600_000));
    }

    /// 只收能直接打进去的：带回车、空格的会在别的程序里变成按键
    #[test]
    fn only_plain_codes_are_kept() {
        let mut r = Recent::default();
        for bad in ["", "123", "12345678901", "1234\n", "12 34", "1234\r\nrm", "验证码1234", "12-34", "１２３４"] {
            // 两头的空白会先去掉，中间的不行
            assert_eq!(r.push(Kind::Sms, bad, "", "", T), bad.trim() == "1234", "{bad:?}");
        }
        assert!(r.push(Kind::Sms, "AB12CD", "", "", T));
    }

    #[test]
    fn validity_is_read_from_the_text() {
        for (text, want) in [
            ("您的验证码为 482913，5分钟内有效，请勿泄露。", Some(5)),
            ("动态密码 652341，请于2分钟内输入", Some(2)),
            ("验证码 1234，有效期十分钟", Some(10)),
            ("Your code is 123456. It is valid for 10 minutes.", Some(10)),
            ("123456 is your code. Expires in 5 min.", Some(5)),
            ("認証コード 1234（10分間有効）", Some(10)),
            ("認証コード 1234、10分以内に入力", Some(10)),
            ("인증번호 [123456] 3분 이내", Some(3)),
            ("验证码 1234，60分钟内有效", Some(60)),
            ("验证码 1234，1分钟后可重新获取，10分钟内有效", Some(10)),
            ("您的验证码是 1234", None),
            ("会议 30 分钟后开始", None),
        ] {
            assert_eq!(minutes_valid(text), want, "{text}");
        }
        let mut r = Recent::default();
        r.push(Kind::Sms, "1234", "", "验证码 1234，60分钟内有效", T);
        assert_eq!(r.items[0].until_ms, T + 10 * 60_000, "最多认十分钟");
    }

    #[test]
    fn bound_sites_need_the_exact_form() {
        let at = |text: &str| bound_site(text, "123456");
        assert_eq!(at("Your code is 123456.\n\n@example.com #123456").as_deref(), Some("example.com"));
        assert_eq!(at("验证码 123456\n@login.example.com #123456 @ads.example.net").as_deref(), Some("login.example.com"));
        // 顺序反了、码对不上、不在最后一行的都不认
        assert_eq!(at("code\n#123456 @example.com"), None);
        assert_eq!(at("code\n@example.com #999999"), None);
        assert_eq!(at("@example.com #123456\n谢谢"), None);
        assert_eq!(at("【淘宝】您的验证码是 123456"), None);
        assert_eq!(at(""), None);
    }

    #[test]
    fn the_signature_names_the_sender() {
        assert_eq!(signature("【淘宝】您的验证码为 482913").as_deref(), Some("淘宝"));
        assert_eq!(signature("您的验证码为 1234【招商银行】").as_deref(), Some("招商银行"));
        assert_eq!(signature("Your code is 1234"), None);
        assert_eq!(signature("【】1234"), None);
    }
}
