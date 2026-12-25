//! 录制准备、录制中"遮罩上哪几块能点"：页面报上来，后台线程看鼠标在不在里面，据此切遮罩的鼠标穿透。
//!
//! 页面一动就报一次（出工具条、拖把手、按下 / 松开鼠标），每次报都是一条单独的异步命令，在后端并发跑，
//! 先后可能颠倒：松开鼠标之后才轮到"按着时整块屏都能点"的那次，整块屏就一直拦着鼠标，像是卡死了；
//! 反过来工具条就点不到。所以每次报都带着会话号和递增的序号，旧的丢掉。

use std::time::{Duration, Instant};

use crate::platform::PhysicalRect;

/// 页面报上来的能点的区域（本屏局部物理坐标）
#[derive(Default)]
pub struct Regions {
    session: u64,
    seq: u64,
    list: Vec<PhysicalRect>,
}

impl Regions {
    /// 换成新报的。同一个会话里比手上的还旧就丢掉，返回换没换
    pub fn update(&mut self, session: u64, seq: u64, list: Vec<PhysicalRect>) -> bool {
        if session == self.session && seq <= self.seq {
            // 真发生了才记（很少），"整块屏点不动"这类问题就看它
            tracing::info!(
                session,
                seq,
                newest = self.seq,
                "报上来的能点区域是旧的，丢掉"
            );
            return false;
        }
        // 只记块数变了的：拖动时每一帧都在报，位置变化不记
        if session != self.session || list.len() != self.list.len() {
            tracing::debug!(session, seq, count = list.len(), "能点的区域换了");
        }
        *self = Self { session, seq, list };
        true
    }

    /// 不用了：区域清掉，序号留着（晚到的旧报告照样认得出来）
    pub fn clear(&mut self) {
        self.list.clear();
    }

    /// 这一点（本屏局部物理坐标）能不能点
    pub fn hit(&self, x: i32, y: i32) -> bool {
        self.list.iter().any(|r| r.contains_point(x, y))
    }

    pub fn count(&self) -> usize {
        self.list.len()
    }
}

/// 遮罩穿透开关的日志。鼠标在工具条上进进出出一秒能切好几次，最多一秒记一条，中间略过几次也写上
#[derive(Default)]
pub struct SwitchLog {
    last: Option<Instant>,
    skipped: u32,
}

impl SwitchLog {
    pub fn note(&mut self, stage: &'static str, clickable: bool, regions: usize) {
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            self.skipped += 1;
            return;
        }
        tracing::info!(
            stage,
            clickable,
            regions,
            skipped = self.skipped,
            "遮罩切换鼠标穿透"
        );
        self.last = Some(Instant::now());
        self.skipped = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32) -> PhysicalRect {
        PhysicalRect::new(x, 0, 10, 10)
    }

    #[test]
    fn older_reports_are_dropped() {
        let mut r = Regions::default();
        assert!(r.update(7, 100, vec![rect(0)]));
        // 按下（整块屏）和松开（只剩工具条）的两次报告颠倒了：先到的是新的，晚到的旧的不算
        assert!(r.update(7, 102, vec![rect(50)]));
        assert!(!r.update(7, 101, vec![PhysicalRect::new(0, 0, 4000, 4000)]));
        assert!(!r.update(7, 102, vec![rect(0)]));
        assert!(r.hit(55, 5));
        assert!(!r.hit(5, 5));
    }

    #[test]
    fn another_session_starts_over() {
        let mut r = Regions::default();
        assert!(r.update(7, 100, vec![rect(0)]));
        // 换了会话：序号从头比（页面重新加载、改过系统时间都可能比上一个会话的小）
        assert!(r.update(8, 3, vec![rect(50)]));
        assert!(r.hit(55, 5));
    }

    #[test]
    fn cleared_list_still_rejects_late_reports() {
        let mut r = Regions::default();
        assert!(r.update(7, 100, vec![rect(0)]));
        r.clear();
        assert_eq!(r.count(), 0);
        assert!(!r.update(7, 99, vec![rect(0)]));
        assert!(!r.hit(5, 5));
    }
}
