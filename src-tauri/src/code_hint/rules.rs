//! 在这个网站（程序）上该提示什么。纯函数。
//!
//! 最要紧的一条：**网站对不上，绝不拿出验证码来**。钓鱼网站长得和真的一模一样，用户看不出来，
//! 可地址是对不上的 —— 这时只说「没存过」，要用就得用户自己选、自己确认。

use crate::otp::recent::Received;
use crate::platform::fields::{FrontApp, Page};
use crate::totp::sites::{host_matches, normalize_host, usable_on};
use crate::totp::Brief;

use super::detect::Verdict;

/// 一次最多列几个
pub const MAX_CHOICES: usize = 5;

/// 输入框在哪儿
#[derive(Clone, PartialEq, Eq)]
pub enum Site {
    /// 网页。`host` 是输入框所在的那一层网页（验证码会交给它），`top` 是地址栏里的
    Web { host: String, top: String },
    /// 普通程序
    App { id: String, name: String },
}

impl Site {
    /// 给用户看的名字
    pub fn label(&self) -> &str {
        match self {
            Site::Web { host, .. } => host,
            Site::App { name, .. } => name,
        }
    }

    /// 记「别在这提示」用的名字
    pub fn key(&self) -> &str {
        match self {
            Site::Web { host, .. } => host,
            Site::App { id, .. } => id,
        }
    }

    /// 地址栏里是另一家的网站（网页里嵌着别家的网页）
    pub fn embedded_in(&self) -> Option<&str> {
        match self {
            Site::Web { host, top } if !related(host, top) => Some(top),
            _ => None,
        }
    }

    /// 在用户「不提示的网站」里没有。写了 `github.com`，它的子域名也算
    pub fn blocked(&self, list: &[String]) -> bool {
        list.iter().any(|site| site == self.key() || matches!(self, Site::Web { host, .. } if host_matches(host, site)))
    }
}

/// 一个是另一个的子域名（或者就是同一个）
fn related(a: &str, b: &str) -> bool {
    host_matches(a, b) || host_matches(b, a)
}

/// 网址能不能信：只认 https，外加本机。明文的网页谁都能在路上改，验证码填进去等于公开
fn trusted_host(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?;
    let local = matches!(host, "localhost" | "127.0.0.1") || host.ends_with(".localhost");
    match url.scheme() {
        "https" => {}
        "http" if local => {}
        _ => return None,
    }
    normalize_host(host)
}

/// `url` 是输入框所在的那一层，`top` 是最外层
pub fn web_site(url: &str, top: &str) -> Option<Site> {
    Some(Site::Web { host: trusted_host(url)?, top: trusted_host(top)? })
}

/// 输入框在哪儿。`None` = 不该在这儿提示：不可信的网页、浏览器自己的地址栏
pub fn site_of(page: &Page, app: &FrontApp) -> Option<Site> {
    let own = || Site::App { id: app.id.clone(), name: app.name.clone() };
    let browser = BROWSERS.contains(&app.id.as_str());
    match page {
        Page::None => (!browser && !app.id.is_empty()).then(own),
        Page::Web { url, top } => {
            let remote = |u: &str| u.starts_with("http:") || u.starts_with("https:");
            if browser || remote(top) {
                return web_site(url, top);
            }
            // 用网页写的程序（Electron）：外壳是装在本机的文件。里面开着别人的网页就按那个网页算，
            // 没有的话整个就是这个程序自己
            if remote(url) {
                web_site(url, url)
            } else {
                (!app.id.is_empty()).then(own)
            }
        }
    }
}

/// 不在这些程序里提示：密码管理器自己会填，终端里的「输入框」是整个屏幕，系统的授权框不该碰
pub fn keep_away(app_id: &str) -> bool {
    KEEP_AWAY.contains(&app_id)
}

/// 都是小写。macOS 的 bundle id 和 Windows 的 exe 名放在一起，两边不会撞名
const BROWSERS: &[&str] = &[
    "com.apple.safari", "com.apple.safaritechnologypreview", "com.google.chrome", "com.google.chrome.beta",
    "com.google.chrome.dev", "com.google.chrome.canary", "org.chromium.chromium", "com.microsoft.edgemac",
    "com.microsoft.edgemac.beta", "com.microsoft.edgemac.dev", "com.brave.browser", "company.thebrowser.browser",
    "company.thebrowser.dia", "com.vivaldi.vivaldi", "com.operasoftware.opera", "org.mozilla.firefox",
    "org.mozilla.firefoxdeveloperedition", "org.mozilla.nightly", "app.zen-browser.zen", "com.kagi.kagimacos",
    "com.duckduckgo.macos.browser", "org.torproject.torbrowser", "com.openai.atlas",
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "vivaldi.exe", "opera.exe", "arc.exe", "chromium.exe",
    "360chrome.exe", "360se.exe", "qqbrowser.exe", "sogouexplorer.exe", "zen.exe", "iexplore.exe",
];
const KEEP_AWAY: &[&str] = &[
    "com.1password.1password", "com.agilebits.onepassword7", "com.bitwarden.desktop", "org.keepassxc.keepassxc",
    "com.apple.passwords", "com.apple.keychainaccess", "in.sinew.enpass-desktop", "com.markmcguill.strongbox",
    "com.markmcguill.strongbox.pro", "com.dashlane.dashlanephonefinal", "com.lastpass.lastpassmacdesktop",
    "com.apple.terminal", "com.googlecode.iterm2", "net.kovidgoyal.kitty", "io.alacritty", "org.alacritty",
    "com.github.wez.wezterm", "com.mitchellh.ghostty", "dev.warp.warp-stable", "co.zeit.hyper", "org.tabby",
    "com.apple.loginwindow", "com.apple.securityagent", "com.apple.localauthentication.uiagent",
    "com.apple.systempreferences", "com.apple.finder", "com.apple.dock",
    "1password.exe", "bitwarden.exe", "keepassxc.exe", "keepass.exe", "enpass.exe", "dashlane.exe", "lastpass.exe",
    "windowsterminal.exe", "openconsole.exe", "conhost.exe", "cmd.exe", "powershell.exe", "pwsh.exe", "wsl.exe",
    "bash.exe", "mintty.exe", "putty.exe", "kitty.exe", "alacritty.exe", "wezterm-gui.exe", "wezterm.exe",
    "conemu.exe", "conemu64.exe", "cmder.exe", "mobaxterm.exe", "tabby.exe", "hyper.exe", "termius.exe",
    "xshell.exe", "securecrt.exe", "fluent-terminal.exe", "rio.exe", "ghostty.exe", "warp.exe", "explorer.exe",
    "consent.exe", "credentialuibroker.exe", "lockapp.exe", "logonui.exe",
];

/// 小条上的一个
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemId {
    Received(u64),
    Totp(i64),
}

impl ItemId {
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, id) = text.split_once(':')?;
        match kind {
            "r" => id.parse().ok().map(Self::Received),
            "t" => id.parse().ok().map(Self::Totp),
            _ => None,
        }
    }
}

impl std::fmt::Display for ItemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Received(id) => write!(f, "r:{id}"),
            Self::Totp(id) => write!(f, "t:{id}"),
        }
    }
}

/// 该提示什么
#[derive(Clone, PartialEq, Eq)]
pub enum Offer {
    /// 这几个都对得上，点一下就填。收到的排前面
    Choices { received: Vec<u64>, totp: Vec<i64> },
    /// 收到了验证码，可它写明了是给别的网站用的
    Bound { site: String },
    /// 要两步验证，但没有给这里存过
    Unmatched,
}

/// 手里有什么
pub struct Stock<'a> {
    pub received: &'a [Received],
    /// 存着的两步验证里能用的（按时间变的、没删的），最近用过的在前
    pub totp: &'a [Brief],
}

pub fn decide(verdict: Verdict, site: &Site, stock: &Stock) -> Option<Offer> {
    if verdict == Verdict::No {
        return None;
    }
    // 只写着「Code」、单独一个小方格的，收到的短信也不敢往上凑
    let received: &[Received] = if verdict >= Verdict::Code { stock.received } else { &[] };
    let (fits, elsewhere): (Vec<_>, Vec<_>) = received.iter().partition(|r| match (&r.bound, site) {
        (None, _) => true,
        (Some(bound), Site::Web { host, .. }) => host_matches(host, bound),
        (Some(_), Site::App { .. }) => false,
    });
    let totp: Vec<i64> = stock.totp.iter().filter(|b| belongs(b, site)).map(|b| b.id).collect();
    if !fits.is_empty() || !totp.is_empty() {
        let received: Vec<u64> = fits.iter().map(|r| r.id).take(MAX_CHOICES).collect();
        let room = MAX_CHOICES - received.len();
        return Some(Offer::Choices { received, totp: totp.into_iter().take(room).collect() });
    }
    if let Some(site) = elsewhere.first().and_then(|r| r.bound.clone()) {
        return Some(Offer::Bound { site });
    }
    (verdict == Verdict::TwoFactor && !stock.totp.is_empty()).then_some(Offer::Unmatched)
}

/// 这一条是不是存着给这里用的
fn belongs(brief: &Brief, site: &Site) -> bool {
    let knows = |host: &str| brief.hosts.iter().any(|h| usable_on(host, h));
    match site {
        // 嵌在别家网页里的：地址栏里那家也得是记过的，不然就当没对上，让用户自己看清楚再说
        Site::Web { host, top } => knows(host) && (related(host, top) || knows(top)),
        Site::App { id, .. } => brief.apps.iter().any(|a| a == id),
    }
}

/// 用户自己挑了一条、要填到没记过的地方：它平时用在哪儿（有的话要提醒他看清楚地址）
pub fn usual_place(brief: &Brief, site: &Site) -> Option<String> {
    if belongs(brief, site) {
        return None;
    }
    brief.hosts.first().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::totp::code::Kind;

    fn brief(id: i64, hosts: &[&str], apps: &[&str]) -> Brief {
        Brief {
            id,
            issuer: format!("服务{id}"),
            account: String::new(),
            kind: Kind::Totp,
            digits: 6,
            period: 30,
            hosts: hosts.iter().map(|s| (*s).into()).collect(),
            apps: apps.iter().map(|s| (*s).into()).collect(),
            locked: false,
            last_used_at: None,
            deleted_at: None,
        }
    }

    fn sms(id: u64, bound: Option<&str>) -> Received {
        Received {
            id,
            code: "123456".into(),
            kinds: crate::otp::recent::Kind::Sms.into(),
            from: "淘宝".into(),
            bound: bound.map(String::from),
            at_ms: 0,
            until_ms: 1,
            used: false,
        }
    }

    fn web(url: &str) -> Site {
        web_site(url, url).unwrap()
    }

    fn choices(received: &[u64], totp: &[i64]) -> Option<Offer> {
        Some(Offer::Choices { received: received.to_vec(), totp: totp.to_vec() })
    }

    #[test]
    fn only_secure_pages_count() {
        let host = |url: &str| web_site(url, url).map(|s| s.label().to_string());
        assert_eq!(host("https://www.GitHub.com/sessions/two-factor").as_deref(), Some("github.com"));
        assert_eq!(host("https://github.com@evil.com/").as_deref(), Some("evil.com"));
        assert_eq!(host("http://localhost:8123/hint.html").as_deref(), Some("localhost"));
        assert_eq!(host("http://127.0.0.1:8123/").as_deref(), Some("127.0.0.1"));
        assert_eq!(host("https://例子.中国/").as_deref(), Some("xn--fsqu00a.xn--fiqs8s"));
        for bad in ["http://github.com/", "file:///Users/me/a.html", "data:text/html,1", "about:blank", "javascript:1", "", "github.com"] {
            assert_eq!(host(bad), None, "{bad}");
        }
        // 里外有一层不可信就都不算
        assert!(web_site("https://github.com/", "http://example.com/").is_none());
        assert!(web_site("http://github.com/", "https://example.com/").is_none());
    }

    #[test]
    fn tells_pages_from_programs() {
        let app = |id: &str| FrontApp { pid: 1, id: id.into(), name: "名字".into(), own: false };
        let page = |url: &str, top: &str| Page::Web { url: url.into(), top: top.into() };
        let at = |page: &Page, id: &str| site_of(page, &app(id)).map(|s| s.key().to_string());
        // 浏览器：只看网页；地址栏、查找框是它自己的，不算
        assert_eq!(at(&page("https://github.com/a", "https://github.com/a"), "com.apple.safari").as_deref(), Some("github.com"));
        assert_eq!(at(&Page::None, "com.google.chrome"), None);
        assert_eq!(at(&page("file:///a.html", "file:///a.html"), "com.google.chrome"), None);
        assert_eq!(at(&page("", ""), "com.google.chrome"), None);
        // 普通程序、用网页写的程序
        assert_eq!(at(&Page::None, "com.valvesoftware.steam").as_deref(), Some("com.valvesoftware.steam"));
        assert_eq!(at(&page("file:///app/index.html", "file:///app/index.html"), "com.some.app").as_deref(), Some("com.some.app"));
        assert_eq!(at(&page("https://discord.com/login", "https://discord.com/login"), "com.hnc.discord").as_deref(), Some("discord.com"));
        assert_eq!(at(&page("https://discord.com/login", "file:///shell.html"), "com.some.app").as_deref(), Some("discord.com"));
        // 程序里自带的浏览器打开了明文网页：不能当成程序自己
        assert_eq!(at(&page("http://evil.com/", "http://evil.com/"), "com.tencent.xinwechat"), None);
        assert_eq!(at(&page("http://evil.com/", "file:///shell.html"), "com.some.app"), None);
        assert_eq!(at(&Page::None, ""), None);
        assert!(keep_away("com.apple.terminal") && !keep_away("com.apple.safari"));
        for id in BROWSERS.iter().chain(KEEP_AWAY) {
            assert_eq!(*id, id.to_lowercase(), "名单里都要写小写");
        }
    }

    #[test]
    fn a_saved_site_is_offered_in_every_tier() {
        let totp = [brief(1, &["github.com"], &[]), brief(2, &["gitlab.com"], &[]), brief(3, &["github.com"], &[])];
        let stock = Stock { received: &[], totp: &totp };
        for v in [Verdict::Maybe, Verdict::Code, Verdict::TwoFactor] {
            assert!(decide(v, &web("https://github.com/login"), &stock) == choices(&[], &[1, 3]));
        }
        assert!(decide(Verdict::Code, &web("https://gist.github.com/"), &stock) == choices(&[], &[1, 3]));
        assert!(decide(Verdict::No, &web("https://github.com/"), &stock).is_none());
    }

    /// 刚在 Google 的设置页扫了码，下一步就在那一页填
    #[test]
    fn the_setup_page_is_offered_right_after_scanning() {
        let totp = [brief(2, &["accounts.google.com"], &[]), brief(1, &["accounts.google.com"], &[])];
        let stock = Stock { received: &[], totp: &totp };
        assert!(decide(Verdict::TwoFactor, &web("https://myaccount.google.com/two-step-verification/authenticator"), &stock) == choices(&[], &[2, 1]));
        assert!(decide(Verdict::TwoFactor, &web("https://sites.google.com/view/x"), &stock) == Some(Offer::Unmatched));
        assert_eq!(usual_place(&totp[0], &web("https://myaccount.google.com/")), None);
    }

    /// 长得像的网址一个都不能认
    #[test]
    fn lookalikes_get_nothing() {
        let totp = [brief(1, &["github.com"], &[])];
        let stock = Stock { received: &[], totp: &totp };
        for fake in ["https://github.com.evil.com/", "https://githud.com/", "https://evilgithub.com/", "https://githуb.com/"] {
            assert!(decide(Verdict::TwoFactor, &web(fake), &stock) == Some(Offer::Unmatched), "{fake}");
            // 没明说是两步验证的，连「没存过」都不说
            assert!(decide(Verdict::Code, &web(fake), &stock).is_none(), "{fake}");
        }
        assert_eq!(usual_place(&totp[0], &web("https://githud.com/")).as_deref(), Some("github.com"));
        assert_eq!(usual_place(&totp[0], &web("https://github.com/")), None);
        assert_eq!(usual_place(&brief(2, &[], &[]), &web("https://githud.com/")), None);
    }

    /// 网页里嵌着别家的网页：验证码会交给里面那家，地址栏里的那家也得认识
    #[test]
    fn frames_must_belong_together() {
        let totp = [brief(1, &["github.com"], &[]), brief(2, &["apple.com", "icloud.com"], &[])];
        let stock = Stock { received: &[], totp: &totp };
        let framed = |inner: &str, top: &str| decide(Verdict::TwoFactor, &web_site(inner, top).unwrap(), &stock);
        assert!(framed("https://github.com/", "https://evil.com/") == Some(Offer::Unmatched));
        assert!(framed("https://evil.com/", "https://github.com/") == Some(Offer::Unmatched));
        assert!(framed("https://login.github.com/", "https://github.com/") == choices(&[], &[1]));
        assert!(framed("https://idmsa.apple.com/", "https://www.icloud.com/") == choices(&[], &[2]));
        let site = web_site("https://github.com/", "https://evil.com/").unwrap();
        assert_eq!(site.embedded_in(), Some("evil.com"));
        assert_eq!(web("https://github.com/").embedded_in(), None);
    }

    #[test]
    fn received_codes_come_first_and_need_a_clear_field() {
        let totp = [brief(1, &["taobao.com"], &[])];
        let received = [sms(7, None), sms(6, None)];
        let stock = Stock { received: &received, totp: &totp };
        let site = web("https://login.taobao.com/");
        assert!(decide(Verdict::Code, &site, &stock) == choices(&[7, 6], &[1]));
        assert!(decide(Verdict::Maybe, &site, &stock) == choices(&[], &[1]));
        assert!(decide(Verdict::Maybe, &web("https://other.com/"), &stock).is_none());
        // 没存过的网站也能用短信里的
        assert!(decide(Verdict::Code, &web("https://other.com/"), &stock) == choices(&[7, 6], &[]));
    }

    #[test]
    fn a_bound_code_stays_with_its_site() {
        let received = [sms(1, Some("example.com"))];
        let stock = Stock { received: &received, totp: &[] };
        assert!(decide(Verdict::Code, &web("https://login.example.com/"), &stock) == choices(&[1], &[]));
        for elsewhere in [web("https://examp1e.com/"), Site::App { id: "com.a.b".into(), name: "A".into() }] {
            assert!(decide(Verdict::Code, &elsewhere, &stock) == Some(Offer::Bound { site: "example.com".into() }));
        }
        // 还有别的能用：只列能用的
        let both = [sms(1, Some("example.com")), sms(2, None)];
        let stock = Stock { received: &both, totp: &[] };
        assert!(decide(Verdict::Code, &web("https://other.com/"), &stock) == choices(&[2], &[]));
    }

    #[test]
    fn at_most_five() {
        let totp: Vec<Brief> = (1..=6).map(|i| brief(i, &["a.com"], &[])).collect();
        let received = [sms(1, None), sms(2, None)];
        let stock = Stock { received: &received, totp: &totp };
        assert!(decide(Verdict::Code, &web("https://a.com/"), &stock) == choices(&[1, 2], &[1, 2, 3]));
    }

    #[test]
    fn apps_match_by_id() {
        let totp = [brief(1, &["steampowered.com"], &["com.valvesoftware.steam"])];
        let stock = Stock { received: &[], totp: &totp };
        let app = |id: &str| Site::App { id: id.into(), name: "Steam".into() };
        assert!(decide(Verdict::Code, &app("com.valvesoftware.steam"), &stock) == choices(&[], &[1]));
        assert!(decide(Verdict::TwoFactor, &app("com.other"), &stock) == Some(Offer::Unmatched));
    }

    #[test]
    fn nothing_saved_says_nothing() {
        let stock = Stock { received: &[], totp: &[] };
        assert!(decide(Verdict::TwoFactor, &web("https://github.com/"), &stock).is_none());
    }

    #[test]
    fn blocked_sites_cover_their_subdomains() {
        let list = ["github.com".to_string(), "com.valvesoftware.steam".to_string()];
        assert!(web("https://github.com/").blocked(&list));
        assert!(web("https://gist.github.com/").blocked(&list));
        assert!(!web("https://evilgithub.com/").blocked(&list));
        assert!(Site::App { id: "com.valvesoftware.steam".into(), name: String::new() }.blocked(&list));
        assert!(!Site::App { id: "github.com.app".into(), name: String::new() }.blocked(&list));
    }

    #[test]
    fn item_ids_round_trip() {
        for id in [ItemId::Received(3), ItemId::Totp(12)] {
            assert_eq!(ItemId::parse(&id.to_string()), Some(id));
        }
        for bad in ["", "3", "x:3", "t:", "t:a", "r:-1"] {
            assert_eq!(ItemId::parse(bad), None, "{bad}");
        }
    }
}
