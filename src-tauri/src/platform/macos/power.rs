//! 录制、导出时别让电脑自己睡着。

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

/// 拿着它，电脑就不会自己休眠，也不给后台的我们降速；丢掉就恢复。
/// 有没有生效：`pmset -g assertions` 里能看到 "DATO OCR recording"
pub struct KeepAwake(Retained<ProtocolObject<dyn NSObjectProtocol>>);

// SAFETY: 只是系统给的一张凭据，里面的东西我们不碰；开始和结束这两个方法哪个线程都能调
unsafe impl Send for KeepAwake {}

impl KeepAwake {
    /// `screen`：屏幕也不熄（熄了录到的就是黑的）
    pub fn new(screen: bool) -> Option<Self> {
        let mut options = NSActivityOptions::UserInitiated;
        if screen {
            options |= NSActivityOptions::IdleDisplaySleepDisabled;
        }
        let reason = NSString::from_str("DATO OCR recording");
        Some(Self(
            NSProcessInfo::processInfo().beginActivityWithOptions_reason(options, &reason),
        ))
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // SAFETY: 凭据就是上面那个方法给的，只还一次
        unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 我们这个进程现在占着哪几种
    fn held() -> (bool, bool) {
        let out = std::process::Command::new("pmset").args(["-g", "assertions"]).output().unwrap();
        let all = String::from_utf8_lossy(&out.stdout).into_owned();
        let me = format!("pid {}(", std::process::id());
        let has = |kind: &str| all.lines().any(|l| l.contains(&me) && l.contains(kind));
        (has("PreventUserIdleSystemSleep"), has("PreventUserIdleDisplaySleep"))
    }

    /// 拿着时系统里看得到，丢掉就没了；换一个线程丢也一样（看门狗接手时就是这样）
    #[test]
    fn lets_go_when_dropped_on_any_thread() {
        assert_eq!(held(), (false, false));
        let awake = KeepAwake::new(true).unwrap();
        assert_eq!(held(), (true, true));
        std::thread::spawn(move || drop(awake)).join().unwrap();
        assert_eq!(held(), (false, false));
        // 导出时只管休眠，屏幕照常熄
        let awake = KeepAwake::new(false).unwrap();
        assert_eq!(held(), (true, false));
        drop(awake);
        assert_eq!(held(), (false, false));
    }
}
