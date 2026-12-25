//! 临界阻尼弹簧：滚轮平滑（`platform/macos/wheel.rs`）和贴图缩放共用的缓动。
//!
//! 为什么用它，不用"每帧走剩下距离的百分之几"：
//! - 目标可以随时往前加，速度是接着的，连着拨几格滚轮不会一顿一顿；
//! - 用的是解析解，按真实的时间算：60 / 120 / 165Hz、中间掉了一帧，走出来的轨迹都一样；
//! - 临界阻尼不会冲过头再弹回来。

/// 一帧最多按多长时间算（秒）。主线程卡了一下之后接着走，不会一步跳很远
pub const MAX_DT: f64 = 0.05;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    /// 现在的位置减去目标（0 = 到了）
    pub d: f64,
    /// 速度（每秒）
    pub v: f64,
}

impl Spring {
    /// 目标往前挪了 `by`。只改离目标的距离，速度不动
    pub fn push(&mut self, by: f64) {
        self.d -= by;
    }

    /// 走 `dt` 秒，返回这一步挪了多少。`w` 越大越快：走完一半约 1.7 / w 秒，停稳约 6.6 / w 秒
    pub fn step(&mut self, w: f64, dt: f64) -> f64 {
        let dt = dt.clamp(0.0, MAX_DT);
        let before = self.d;
        let tmp = (self.v + w * self.d) * dt;
        let e = (-w * dt).exp();
        self.v = (self.v - w * tmp) * e;
        self.d = (self.d + tmp) * e;
        self.d - before
    }

    /// 离目标不到 `distance`、速度不到 `speed`：可以停了（剩下的一点由调用方一步补齐）
    pub fn settled(&self, distance: f64, speed: f64) -> bool {
        self.d.abs() < distance && self.v.abs() < speed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同样的一段时间，切成多少帧走，停在同一个地方（60 / 120 / 165Hz 手感一样）
    #[test]
    fn frame_rate_does_not_change_the_path() {
        let run = |frames: u32| {
            let mut s = Spring::default();
            s.push(100.0);
            for _ in 0..frames {
                s.step(22.0, 0.2 / f64::from(frames));
            }
            s
        };
        let base = run(12);
        for frames in [6, 24, 33, 200] {
            let s = run(frames);
            assert!((s.d - base.d).abs() < 1e-6, "{frames} 帧：{s:?} {base:?}");
            assert!((s.v - base.v).abs() < 1e-6, "{frames} 帧：{s:?} {base:?}");
        }
    }

    /// 不冲过头，而且方案里说的快慢对得上：约 80ms 走一半，约 300ms 停稳
    #[test]
    fn it_never_overshoots_and_settles_in_time() {
        let mut s = Spring::default();
        s.push(60.0);
        let (mut moved, mut t) = (0.0, 0.0);
        let mut half = None;
        while !s.settled(0.5, 10.0) {
            let step = s.step(22.0, 1.0 / 120.0);
            assert!(step >= 0.0, "往回走了 {step}");
            moved += step;
            t += 1.0 / 120.0;
            if half.is_none() && moved >= 30.0 {
                half = Some(t);
            }
            assert!(s.d <= 0.0, "冲过头了 {}", s.d);
            assert!(t < 1.0, "一直停不下来");
        }
        let half = half.unwrap();
        assert!((0.06..0.1).contains(&half), "走一半用了 {half}");
        assert!((0.2..0.4).contains(&t), "停稳用了 {t}");
    }

    /// 走到一半又加了目标：速度接着，不会先停一下
    #[test]
    fn pushing_again_keeps_the_speed() {
        let mut s = Spring::default();
        s.push(60.0);
        for _ in 0..5 {
            s.step(22.0, 1.0 / 60.0);
        }
        let v = s.v;
        s.push(60.0);
        assert_eq!(s.v, v);
        s.step(22.0, 1.0 / 60.0);
        assert!(s.v > v * 0.9);
    }

    /// 卡了半秒再来一帧，只按 50ms 走
    #[test]
    fn a_long_stall_is_capped() {
        let mut a = Spring { d: -100.0, v: 0.0 };
        let mut b = a;
        assert_eq!(a.step(22.0, 0.5), b.step(22.0, MAX_DT));
        assert_eq!(a, b);
    }
}
