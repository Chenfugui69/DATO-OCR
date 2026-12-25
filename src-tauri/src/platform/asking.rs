//! 划词监听松开鼠标后要问那个程序"选中了什么字"：问几次、什么时候算问到了。两个平台共用。
//!
//! 没开语言过滤时只有一条：问到有字就停。开了过滤多两条，都是为了别认错、别干等：
//! - 问到的和上一次选的一字不差：可能对方还没更新选区，给的是上一次的字，再问一次；还一样就是真的
//! - 连着两次没人答：这个程序多半不会答了，交给上层看屏幕（见 `translate::glimpse`）

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

/// 问一次的结果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    Text(&'a str),
    /// 对方说没选中。只有 macOS 分得出来
    #[cfg_attr(windows, allow(dead_code))]
    Empty,
    /// 对方不答
    Unknown,
}

pub struct Asking {
    need_language: bool,
    /// 上一次选的字的指纹（只留一个数，不留原文）
    last: &'static AtomicU64,
    unknown: u32,
    asked_again: bool,
    done: bool,
}

impl Asking {
    pub fn new(need_language: bool, last: &'static AtomicU64) -> Self {
        Self { need_language, last, unknown: 0, asked_again: false, done: false }
    }

    /// 又问了一次。返回 true = 不用再问了
    pub fn settled(&mut self, answer: Answer) -> bool {
        match answer {
            _ if self.done => {}
            Answer::Text(_) if !self.need_language => self.done = true,
            Answer::Text(text) => {
                let mark = fingerprint(text);
                let same = self.last.swap(mark, Ordering::SeqCst) == mark;
                self.done = !same || self.asked_again;
                self.asked_again = true;
            }
            Answer::Unknown => {
                self.unknown += 1;
                self.done = self.need_language && self.unknown >= 2;
            }
            Answer::Empty => {}
        }
        self.done
    }
}

fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last() -> &'static AtomicU64 {
        Box::leak(Box::new(AtomicU64::new(0)))
    }

    /// 一次选字：依次得到这些回答，问到第几次停（None = 问完了也没停）
    fn rounds(need_language: bool, last: &'static AtomicU64, answers: &[Answer]) -> Option<usize> {
        let mut asking = Asking::new(need_language, last);
        answers.iter().position(|&a| asking.settled(a)).map(|i| i + 1)
    }

    #[test]
    fn without_filter_only_text_stops_it() {
        use Answer::*;
        let mark = last();
        assert_eq!(rounds(false, mark, &[Text("refund")]), Some(1));
        // 和上一次一样也不多问
        assert_eq!(rounds(false, mark, &[Text("refund")]), Some(1));
        assert_eq!(rounds(false, mark, &[Unknown, Unknown, Unknown, Text("a")]), Some(4));
        assert_eq!(rounds(false, mark, &[Unknown, Empty, Unknown, Unknown]), None);
        // 没开过滤连指纹都不算
        assert_eq!(mark.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn with_filter_rechecks_stale_text_and_gives_up_early() {
        use Answer::*;
        let mark = last();
        assert_eq!(rounds(true, mark, &[Text("refund")]), Some(1));
        // 还是上一次的字：再问一次，换成新的了
        assert_eq!(rounds(true, mark, &[Text("refund"), Text("退款")]), Some(2));
        // 真的又选了同一段：再问一次还一样，就是它
        assert_eq!(rounds(true, mark, &[Text("退款"), Text("退款"), Text("退款")]), Some(2));
        // 没人答：两次就放手；说"没选中"的接着问（可能还没更新）
        assert_eq!(rounds(true, mark, &[Unknown, Unknown, Unknown]), Some(2));
        assert_eq!(rounds(true, mark, &[Empty, Unknown, Text("refund")]), Some(3));
        assert_eq!(rounds(true, mark, &[Empty, Empty, Empty, Empty]), None);
    }

    /// 停了就是停了：Windows 等位置时还会接着问，那几次不能又说没好
    #[test]
    fn stays_settled() {
        let mut asking = Asking::new(true, last());
        assert!(asking.settled(Answer::Text("refund")));
        assert!(asking.settled(Answer::Text("refund")));
        assert!(asking.settled(Answer::Unknown));
    }
}
