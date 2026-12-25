//! 点了小条之后：把验证码打进那个输入框。
//!
//! 填错地方比填不进去严重得多，所以宁可不填：
//! 1. 光标不在那个框里（鼠标停着弹出来的、点的是六格里的第三格）先把光标放进去；
//! 2. 重新认一遍：还是那个程序在最前面、还是那个网站、还是那个框、还是空的，有一样不对就不填；
//! 3. 一个字一个字打，每个字之前再看一眼光标还在不在，不在了马上停；光标到了另一个框里（六格跳到下一格），
//!    那个框也得是同一个网站的 —— 打到一半网页整个换掉，新网页可以在同一个位置放一个自己的框等着接。
//!    键盘也得还归那个程序：聚焦搜索这类浮窗抢走键盘时，最前面的程序和它的光标都看不出变化；
//! 4. 不按回车。
//!
//! 在自己的线程（`code-fill`）上做：取两步验证码要解密，macOS 上可能要等用户点钥匙串的框。

use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter};

use super::rules::{self, ItemId, Site};
use super::{tell, Msg, Shown, Token, WINDOW};
use crate::error::{AppError, AppResult};
use crate::otp::recent;
use crate::platform::fields::{self, Asked, Field, FieldKey, FrontApp, Typed};
use crate::platform::{self, ClipboardPayload, PhysicalRect};
use crate::storage::now_ms;
use crate::{clipboard, events, totp, wm};

/// 剩这么点时间的码不填：填完网站那边多半已经换下一个了，等新的
const TOO_LATE_MS: i64 = 2000;
/// 把光标放进去，最多等对方这么久
const FOCUS_WAIT: Duration = Duration::from_millis(700);

/// 填完之后怎么跟用户说
enum Outcome {
    Filled,
    /// 一个字都没打：输入框变了
    Moved,
    /// 打了几个字，用户切走了
    Interrupted,
}

pub(super) fn start(app: &AppHandle, shown: Shown, id: ItemId, remember: bool) {
    let app = app.clone();
    let token = shown.token;
    let spawned = std::thread::Builder::new().name("code-fill".into()).spawn(move || {
        let result = run(&app, &shown, id);
        // 小条先收，再说结果
        let quiet = (!matches!(result, Ok(Outcome::Moved))).then(|| shown.site.key().to_string());
        tell(Msg::Done { token, quiet });
        match result {
            Ok(Outcome::Filled) => done(&app, &shown.site, id, remember),
            Ok(Outcome::Moved) => wm::toast(&app, "info", "输入框变了，没有填。再点一下输入框试试"),
            Ok(Outcome::Interrupted) => wm::toast(&app, "info", "填到一半光标走开了，剩下的没有填"),
            Err(err) => {
                tracing::warn!("填验证码没成：{}", err.for_log());
                wm::toast(&app, "error", err.to_string());
            }
        }
    });
    if spawned.is_err() {
        tell(Msg::Done { token, quiet: None });
    }
}

fn run(app: &AppHandle, shown: &Shown, id: ItemId) -> AppResult<Outcome> {
    let code = fresh_code(app, shown.token, id)?;
    let target = shown.row.as_ref().map_or(&shown.field.key, |r| &r.first);
    let Some(field) = put_cursor(shown, target) else {
        return Ok(Outcome::Moved);
    };
    let Some(front) = still_right(shown, &field) else { return Ok(Outcome::Moved) };
    // 允许的范围：那个框；一排小格子是整排。打的时候网页会自己跳到下一格
    let zone = shown.row.as_ref().map_or(field.rect, |r| r.rect);
    let mut known = vec![field.key.clone()];
    let mut keys = Keys::default();
    let mut there = || still_there(&front, &shown.site, &mut keys, &mut known, zone);
    let typed = if fields::needs_paste(&code) {
        paste(app, &code, &mut there).map_err(|err| copy_instead(app, &code, err))?
    } else {
        fields::type_code(&code, &mut there).map_err(|err| copy_instead(app, &code, err))?
    };
    tracing::info!(?typed, ?keys, "填验证码");
    Ok(match typed {
        Typed::All => Outcome::Filled,
        Typed::Stopped(0) => Outcome::Moved,
        Typed::Stopped(_) => Outcome::Interrupted,
    })
}

/// 要填的码。马上要换的先等一等，等到新的
fn fresh_code(app: &AppHandle, token: u64, id: ItemId) -> AppResult<String> {
    let id = match id {
        ItemId::Received(id) => {
            return recent::get(id).map(|r| r.code).ok_or_else(|| AppError::msg("这个验证码过期了"));
        }
        ItemId::Totp(id) => id,
    };
    let code = totp::code_now(app, id)?;
    let left = code.valid_until_ms.map_or(i64::MAX, |until| until - now_ms());
    if left >= TOO_LATE_MS {
        return Ok(code.code);
    }
    let _ = app.emit_to(WINDOW, events::CODE_HINT_WAITING, Token { token });
    std::thread::sleep(Duration::from_millis(left.clamp(0, TOO_LATE_MS) as u64 + 60));
    Ok(totp::code_now(app, id)?.code)
}

/// 光标已经在 `target` 里就直接用；不在就放进去，等到真的在了为止
fn put_cursor(shown: &Shown, target: &FieldKey) -> Option<Field> {
    let here = || fields::focused(shown.pid).got().filter(|f| f.key == *target);
    if fields::front_pid() != Some(shown.pid) {
        return None;
    }
    if let Some(field) = here() {
        return Some(field);
    }
    // 光标在同一个地方的另一个框里（网页把输入框重新画了一遍，编号变了，位置没变）
    if let Some(field) = fields::focused(shown.pid).got().filter(|f| overlaps(f.rect, shown.field.rect)) {
        if shown.row.is_none() {
            return Some(field);
        }
    }
    // 焦点跑到别处去了：只有本来就不在里面的（鼠标停着弹的、六格）才替用户放进去
    if !(shown.hover || shown.row.is_some()) || !fields::focus(target) {
        return None;
    }
    let until = Instant::now() + FOCUS_WAIT;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(40));
        if let Some(field) = here() {
            return Some(field);
        }
    }
    None
}

/// 填之前最后核对：程序在最前面、框是空的、网站还是刚才小条上写的那个。都对就返回那个程序
fn still_right(shown: &Shown, field: &Field) -> Option<FrontApp> {
    if field.chars.unwrap_or(0) > 0 {
        return None;
    }
    if shown.row.is_some() && fields::row_of(field).is_none_or(|r| r.chars > 0) {
        return None;
    }
    let front = fields::front().filter(|f| f.pid == shown.pid)?;
    same_site(&front, &shown.site, fields::page_of(&field.key)).then_some(front)
}

fn same_site(front: &FrontApp, site: &Site, page: Asked<fields::Page>) -> bool {
    page.got().and_then(|page| rules::site_of(&page, front)).is_some_and(|now| now == *site)
}

/// 键盘还归不归那个程序。有的程序系统答不上来，从头到尾没答过的就不看这一条（和没有它时一样），
/// 不然在那些程序里永远填不进去；答过一次之后又不答了，才算说不准
#[derive(Debug, Default)]
struct Keys {
    answered: bool,
    /// 最后一次看的时候在别的程序手里（写进日志，填一半停下来时看得出是不是因为这个）
    elsewhere: bool,
}

impl Keys {
    fn with(&mut self, pid: i32) -> bool {
        let now = fields::key_pid().got();
        self.answered |= now.is_some();
        self.elsewhere = now.is_some_and(|now| now != pid);
        now.map_or(!self.answered, |now| now == pid)
    }
}

/// 打每个字之前：还是那个程序，键盘还归它，光标还在那块地方，那个框还是这个网站的。`known` 是已经核对过网站的框
fn still_there(front: &FrontApp, site: &Site, keys: &mut Keys, known: &mut Vec<FieldKey>, zone: PhysicalRect) -> bool {
    let mut look = || {
        if fields::front_pid() != Some(front.pid) {
            return Some(false);
        }
        // 刚点过小条，正在收起来的浮窗可能还差一会儿才把键盘还回来：再看几次，不马上放弃
        if !keys.with(front.pid) {
            return None;
        }
        let Asked::Got(f) = fields::focused(front.pid) else { return None };
        if known.contains(&f.key) {
            return Some(true);
        }
        if !overlaps(f.rect, zone) {
            return Some(false);
        }
        // 没见过的框：六格的下一格、网页重画出来的，也可能整个网页都换了，再认一遍网站
        let page = fields::page_of(&f.key);
        if matches!(page, Asked::Stuck) {
            return None;
        }
        let same = same_site(front, site, page);
        if same {
            known.push(f.key);
        }
        Some(same)
    };
    // 说不准的多看几次：六格跳到下一格时有一瞬间哪儿都没有焦点，网页忙着处理上一个字时不回话。
    // 一直说不准就停：不知道字会打到哪儿去的时候，宁可不打
    for wait in [30, 60, 120] {
        if let Some(there) = look() {
            return there;
        }
        std::thread::sleep(Duration::from_millis(wait));
    }
    look() == Some(true)
}

/// `a` 的大半在 `zone` 里
fn overlaps(a: PhysicalRect, zone: PhysicalRect) -> bool {
    a.intersect(&zone).is_some_and(|i| i.area() * 2 > a.area())
}

/// 带字母的走粘贴：一个个字母打，中文输入法会拿去拼音。粘完把用户原来剪贴板里的放回去
fn paste(app: &AppHandle, code: &str, there: &mut dyn FnMut() -> bool) -> AppResult<Typed> {
    if !there() {
        return Ok(Typed::Stopped(0));
    }
    let backup = platform::clipboard_backup();
    clipboard::write_secret(app, &text(code))?;
    let ours = platform::clipboard_sequence();
    let sent = if there() { platform::send_paste().map(|()| Typed::All) } else { Ok(Typed::Stopped(0)) };
    if matches!(sent, Ok(Typed::All)) {
        // 对方要一点时间来读
        std::thread::sleep(Duration::from_millis(400));
    }
    // 粘没粘成都要放回去。这期间用户自己又复制了别的，就不动了
    if let Some(backup) = backup.filter(|_| platform::clipboard_sequence() == ours) {
        let _ignore = clipboard::IgnoreGuard::begin(app);
        platform::clipboard_restore(backup);
    }
    sent
}

/// 打不进去（Windows 上对方是管理员身份运行的）：放进剪贴板，用户自己粘贴
fn copy_instead(app: &AppHandle, code: &str, why: AppError) -> AppError {
    match clipboard::write_secret(app, &text(code)) {
        Ok(()) => AppError::msg(format!("没填进去，验证码已经复制好，粘贴就行（{why}）")),
        Err(err) => {
            tracing::warn!("验证码写入剪贴板失败：{err}");
            why
        }
    }
}

fn text(code: &str) -> ClipboardPayload {
    ClipboardPayload::Text { text: code.to_string(), html: None, rtf: None }
}

fn done(app: &AppHandle, site: &Site, id: ItemId, remember: bool) {
    match id {
        ItemId::Received(id) => recent::mark_used(id),
        ItemId::Totp(id) => {
            totp::mark_used(app, id);
            if remember {
                let (host, app_id) = match site {
                    Site::Web { host, .. } => (Some(host.as_str()), None),
                    Site::App { id, .. } => (None, Some(id.as_str())),
                };
                if let Err(err) = totp::remember_site(app, id, host, app_id) {
                    wm::toast(app, "error", format!("验证码填好了，网站没记住：{err}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_may_move_only_inside_the_row() {
        let row = PhysicalRect::new(100, 100, 320, 56);
        assert!(overlaps(PhysicalRect::new(160, 100, 48, 56), row), "跳到下一格");
        assert!(overlaps(PhysicalRect::new(100, 102, 48, 56), row), "差一两个像素");
        assert!(!overlaps(PhysicalRect::new(100, 200, 48, 56), row), "下面的框");
        assert!(!overlaps(PhysicalRect::new(100, 90, 600, 400), row), "包着它的大框");
    }

    /// 网站变了一点点都不填
    #[test]
    fn a_changed_page_is_not_the_same_site() {
        let front = FrontApp { pid: 1, id: "com.apple.safari".into(), name: "Safari".into(), own: false };
        let page = |url: &str, top: &str| Asked::Got(fields::Page::Web { url: url.into(), top: top.into() });
        let site = rules::web_site("https://github.com/a", "https://github.com/a").unwrap();
        assert!(same_site(&front, &site, page("https://github.com/b?c", "https://github.com/b?c")));
        assert!(!same_site(&front, &site, page("https://gist.github.com/", "https://gist.github.com/")));
        assert!(!same_site(&front, &site, page("https://github.com/", "https://evil.com/")));
        assert!(!same_site(&front, &site, page("http://github.com/", "http://github.com/")));
        assert!(!same_site(&front, &site, Asked::Nothing));
        assert!(!same_site(&front, &site, Asked::Stuck), "没回话就不填");
        assert!(!same_site(&front, &site, Asked::Got(fields::Page::None)));
    }
}
