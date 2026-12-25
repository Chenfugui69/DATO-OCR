//! 扫到了、用户还没点「添加」的密钥：只放内存，过一会儿就丢。
//!
//! 截图一开始就会在后台扫整块屏，用户根本没打算加的二维码也会被扫到。密钥不能给页面，也不能就这么存下来，
//! 所以先放在这里，页面只拿到一个编号；用户点了添加才按编号取出来存。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::uri::Parsed;

/// 放多久
const TTL: Duration = Duration::from_secs(10 * 60);
/// 最多放几份，多了丢最早的
const MAX: usize = 8;

struct Draft {
    token: String,
    parsed: Parsed,
    at: Instant,
}

#[derive(Default)]
struct Drafts(VecDeque<Draft>);

static DRAFTS: Mutex<Drafts> = Mutex::new(Drafts(VecDeque::new()));

impl Drafts {
    fn sweep(&mut self, now: Instant) {
        self.0.retain(|d| now.saturating_duration_since(d.at) < TTL);
    }

    fn put(&mut self, parsed: Parsed, now: Instant) -> String {
        self.sweep(now);
        // 同一张码再扫一次（每次截图都会扫整屏）：接着用原来的编号，不然八份一会儿就被同一张码占满
        let at = self.0.iter().position(|d| d.parsed == parsed);
        let draft = match at.and_then(|i| self.0.remove(i)) {
            Some(old) => Draft { at: now, ..old },
            None => Draft {
                token: uuid::Uuid::new_v4().simple().to_string(),
                parsed,
                at: now,
            },
        };
        let token = draft.token.clone();
        self.0.push_back(draft);
        while self.0.len() > MAX {
            self.0.pop_front();
        }
        token
    }

    fn get(&mut self, token: &str, now: Instant) -> Option<Parsed> {
        self.sweep(now);
        self.0.iter().find(|d| d.token == token).map(|d| d.parsed.clone())
    }

    fn forget(&mut self, token: &str) {
        self.0.retain(|d| d.token != token);
    }
}

pub fn put(parsed: Parsed) -> String {
    DRAFTS.lock().put(parsed, Instant::now())
}

pub fn get(token: &str) -> Option<Parsed> {
    DRAFTS.lock().get(token, Instant::now())
}

/// 加好了、用户取消了：马上丢掉，不等过期
pub fn forget(token: &str) {
    DRAFTS.lock().forget(token);
}

/// 丢掉过期的。没有人再来取时也要按时丢，由 `otp` 那条每 5 秒跑一次的线程顺带调
pub fn sweep() {
    DRAFTS.lock().sweep(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::totp::uri::parse;

    fn code(name: &str) -> Parsed {
        parse(&format!("otpauth://totp/{name}?secret=JBSWY3DPEHPK3PXP")).unwrap()
    }

    #[test]
    fn expires_and_keeps_only_the_latest() {
        let mut drafts = Drafts::default();
        let start = Instant::now();
        let first = drafts.put(code("a"), start);
        assert_eq!(drafts.get(&first, start), Some(code("a")));
        // 同一张码：编号不变，时间重新算
        let later = start + Duration::from_secs(300);
        assert_eq!(drafts.put(code("a"), later), first);
        assert!(drafts.get(&first, start + TTL).is_some());
        assert!(drafts.get(&first, later + TTL).is_none());
        assert_eq!(drafts.0.len(), 0);

        let tokens: Vec<_> = (0..10).map(|i| drafts.put(code(&i.to_string()), start)).collect();
        assert_eq!(drafts.0.len(), MAX);
        assert!(drafts.get(&tokens[0], start).is_none());
        assert!(drafts.get(&tokens[9], start).is_some());
        drafts.forget(&tokens[9]);
        assert!(drafts.get(&tokens[9], start).is_none());
        assert!(drafts.get("没有这个", start).is_none());
    }
}
