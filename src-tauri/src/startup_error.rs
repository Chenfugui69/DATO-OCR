//! 数据库这会儿打不开、这次不启动时，退出前用系统自带的提示框说清原因。
//!
//! 不在自己这个进程里弹：那时正在主线程的启动回调里，界面、状态都还没建好。就地弹的话，要么一边等一边转消息
//! （再点图标、别的窗口的回调跑进来，碰到没建好的状态就崩），要么一直堵到用户点（单实例的锁也占着，
//! 腾出空间再打开没有反应）。所以另起一个自己，只管弹框，这边马上退出，怎么都不会卡在这条路上。

use std::path::Path;
use std::process::Command;

use crate::storage::Trouble;
use crate::{i18n, platform};

const ARG: &str = "--startup-error=";

/// 另起一个自己去弹框。起不来就算了，日志里有原因
pub fn tell(trouble: Trouble, data: &Path) {
    let why = match trouble {
        Trouble::Busy => "busy",
        Trouble::Disk => "disk",
    };
    let shown = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(format!("{ARG}{why}"))
            // 那边按正常的文字读参数，路径里的怪字符先换掉，不然一读就崩
            .arg(data.display().to_string())
            .spawn()
    });
    if let Err(err) = shown {
        tracing::error!("弹不出打不开的提示：{err}");
    }
}

/// 是被 [`tell`] 叫起来弹框的：弹完返回 true，后面什么都不用做
pub fn show_if_asked() -> bool {
    let mut args = std::env::args().skip_while(|a| !a.starts_with(ARG));
    let Some(why) = args.next() else { return false };
    // 设置还没读（可能就在打不开的那个盘上），按系统的语言说
    i18n::set_language("system");
    let (title, body) = words(&why[ARG.len()..], &args.next().unwrap_or_default());
    platform::alert(&title, &body);
    true
}

fn words(why: &str, data: &str) -> (String, String) {
    let reason = if why == "busy" {
        i18n::text("数据正被另一个程序占着，可能是上一个 DATO OCR 还没退干净。等一会儿再打开；还是不行就重启电脑。")
    } else {
        i18n::text("数据写不进去，多半是磁盘满了。腾出一些空间后再打开。")
    };
    let place = i18n::text("你的记录都还在，放在：");
    (i18n::text("DATO OCR 打不开"), format!("{reason}\n\n{place}\n{data}"))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// 真的弹一下系统的框，两秒后自己收走。平时不跑（会出现在屏幕上）
    #[test]
    #[ignore]
    fn the_alert_shows_and_goes_away() {
        let (title, body) = words(&std::env::var("WHY").unwrap_or_default(), "/Users/me/Library/Application Support/DATO OCR");
        let from = std::time::Instant::now();
        platform::alert_for(&title, &body, 2.0);
        assert!(from.elapsed().as_secs_f64() < 10.0);
    }
}
