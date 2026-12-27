//! 录制、导出时别让电脑自己睡着。
//!
//! 没有用 `SetThreadExecutionState`：它记在线程头上，只能由同一条线程还原。录制线程卡在系统抓屏里时，这一段由
//! 看门狗接过去收尾（见 `gif_record::take_if_stalled`），那边还不掉，电脑就再也不会自己休眠了。
//! 电源请求是一个句柄，哪个线程都能还。

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired,
    PowerSetRequest, POWER_REQUEST_TYPE,
};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

/// 拿着它，电脑就不会自己休眠；丢掉就恢复。有没有生效：管理员的终端里 `powercfg /requests` 能看到
pub struct KeepAwake {
    request: HANDLE,
    /// 请求成了的几种
    held: Vec<POWER_REQUEST_TYPE>,
}

// SAFETY: 内核对象的句柄，哪个线程都能用；只在 drop 里还一次
unsafe impl Send for KeepAwake {}

impl KeepAwake {
    /// `screen`：屏幕也不熄（熄了录到的就是黑的）
    pub fn new(screen: bool) -> Option<Self> {
        let mut reason = super::util::wide("DATO OCR recording");
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        // SAFETY: 说明文字以 NUL 结尾，调用期间有效，系统会自己抄一份
        let request = unsafe { PowerCreateRequest(&context) }
            .inspect_err(|err| tracing::warn!("没能让电脑先别休眠：{err}"))
            .ok()?;
        let mut awake = Self {
            request,
            held: Vec::new(),
        };
        let kinds = [
            (true, PowerRequestSystemRequired),
            (screen, PowerRequestDisplayRequired),
        ];
        for (_, kind) in kinds.into_iter().filter(|(wanted, _)| *wanted) {
            // SAFETY: 句柄是刚建的
            match unsafe { PowerSetRequest(request, kind) } {
                Ok(()) => awake.held.push(kind),
                Err(err) => tracing::warn!(kind = kind.0, "没能让电脑先别休眠：{err}"),
            }
        }
        Some(awake)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // SAFETY: 句柄还开着；请求过几种就撤几种，最后关掉
        unsafe {
            for &kind in &self.held {
                let _ = PowerClearRequest(self.request, kind);
            }
            let _ = CloseHandle(self.request);
        }
    }
}
