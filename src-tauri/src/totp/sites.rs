//! 两步验证用在哪些网站：网址整理成统一的写法、按服务名猜网站、看一个网站对不对得上。纯函数。
//!
//! 对得上才会在输入框旁边提示，所以这里宁可认不出，不能认错：`evilgithub.com`、`github.com.evil.com`
//! 都不是 github.com。

/// 每条最多记几个网站 / 程序
pub const MAX_SITES: usize = 20;

/// 很多人共用的后缀：下面每个子域名都是不同的人的，整个后缀不能当成一个网站记下来。
/// 完整的名单有上万条，这里只挡常见的
const SHARED: &[&str] = &[
    "com.cn", "net.cn", "org.cn", "gov.cn", "edu.cn", "ac.cn", "com.hk", "com.tw", "com.sg", "com.au", "com.br",
    "co.uk", "org.uk", "ac.uk", "co.jp", "ne.jp", "or.jp", "co.kr", "co.in", "co.nz", "co.za", "eu.org",
    "github.io", "gitlab.io", "pages.dev", "workers.dev", "vercel.app", "netlify.app", "web.app", "firebaseapp.com",
    "herokuapp.com", "blogspot.com", "azurewebsites.net", "cloudfront.net", "amazonaws.com", "s3.amazonaws.com",
    "onrender.com", "fly.dev", "surge.sh", "ngrok.io", "ngrok-free.app", "myshopify.com",
];

/// 用户填的、或者从浏览器里拿到的网址 → 只留网站名，小写，中文域名换成 punycode。不像网站的返回 None。
/// 整个网址、带端口的、带 `www.` 的都收
pub fn normalize_host(text: &str) -> Option<String> {
    let text = text.trim();
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next()?;
    // 用户名那一段是用来骗人的：https://github.com@evil.com 实际去的是 evil.com
    let host = host.rsplit('@').next()?;
    let host = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    let host = match url::Host::parse(host.trim_end_matches('.')).ok()? {
        url::Host::Domain(name) => name.to_ascii_lowercase(),
        // 路由器、内网服务用 IP 打开的也有两步验证
        url::Host::Ipv4(ip) => return Some(ip.to_string()),
        url::Host::Ipv6(_) => return None,
    };
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    let ok = plain && !SHARED.contains(&host) && (host == "localhost" || (host.contains('.') && host.len() >= 4));
    ok.then(|| host.to_string())
}

/// 整理一串网站：去掉不像网站的、重复的，最多留 [`MAX_SITES`] 个
pub fn normalize_hosts(hosts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for host in hosts.iter().filter_map(|h| normalize_host(h)) {
        if out.len() < MAX_SITES && !out.contains(&host) {
            out.push(host);
        }
    }
    out
}

/// 程序的标识（macOS 的 bundle id、Windows 的 exe 名）：只比小写
pub fn normalize_apps(apps: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for app in apps.iter().map(|a| a.trim().to_lowercase()) {
        if !app.is_empty() && app.len() <= 200 && out.len() < MAX_SITES && !out.contains(&app) {
            out.push(app);
        }
    }
    out
}

/// 正在看的网站 `host` 算不算记下的 `site`：就是它，或者是它的子域名。两边都是 [`normalize_host`] 整理过的
pub fn host_matches(host: &str, site: &str) -> bool {
    host == site
        || host
            .strip_suffix(site)
            // IP 没有子域名：10.1.1.1 不是 1.1.1 的一部分
            .is_some_and(|head| head.ends_with('.') && site.parse::<std::net::Ipv4Addr>().is_err())
}

/// 同一家的登录页和账号设置页不在一个网址上的：左边是记下的登录页，右边是开两步验证的那一页。
/// 刚扫完二维码，网站马上就要填一次验证码，那时人在设置页上。
/// 只写到具体的子域名，不放宽成整个 `google.com`：它下面有别人能放网页的地方
const SETUP_PAGES: &[(&str, &[&str])] = &[
    ("accounts.google.com", &["myaccount.google.com"]),
    ("login.microsoftonline.com", &["mysignins.microsoft.com"]),
    ("login.live.com", &["account.live.com", "account.microsoft.com"]),
    ("auth.openai.com", &["chatgpt.com"]),
    ("signin.aws.amazon.com", &["console.aws.amazon.com"]),
];

/// 记着 `site` 的那一条，在 `host` 上能不能用：对得上，或者是同一家开两步验证的那一页。
/// 比的时候才看，不写进记录：以前存的也管用
pub fn usable_on(host: &str, site: &str) -> bool {
    host_matches(host, site)
        || SETUP_PAGES.iter().any(|(login, pages)| *login == site && pages.iter().any(|page| host_matches(host, page)))
}

/// 常见的服务在哪个网站登录。只写肯定没错的：猜错了，提示就会出现在不该出现的地方
const KNOWN: &[(&str, &[&str])] = &[
    ("github", &["github.com"]),
    ("gitlab", &["gitlab.com"]),
    ("google", &["accounts.google.com"]),
    ("microsoft", &["login.microsoftonline.com", "login.live.com"]),
    ("amazon", &["amazon.com"]),
    ("amazon web services", &["signin.aws.amazon.com"]),
    ("aws", &["signin.aws.amazon.com"]),
    ("facebook", &["facebook.com"]),
    ("instagram", &["instagram.com"]),
    ("twitter", &["x.com", "twitter.com"]),
    ("x", &["x.com", "twitter.com"]),
    ("discord", &["discord.com"]),
    ("dropbox", &["dropbox.com"]),
    ("slack", &["slack.com"]),
    ("notion", &["notion.so", "notion.com"]),
    ("figma", &["figma.com"]),
    ("linkedin", &["linkedin.com"]),
    ("reddit", &["reddit.com"]),
    ("paypal", &["paypal.com"]),
    ("stripe", &["dashboard.stripe.com"]),
    ("cloudflare", &["dash.cloudflare.com"]),
    ("digitalocean", &["cloud.digitalocean.com"]),
    ("npm", &["npmjs.com"]),
    ("npmjs", &["npmjs.com"]),
    ("pypi", &["pypi.org"]),
    ("docker", &["docker.com"]),
    ("openai", &["auth.openai.com"]),
    ("proton", &["account.proton.me"]),
    ("protonmail", &["account.proton.me"]),
    ("epic games", &["epicgames.com"]),
    ("nintendo", &["accounts.nintendo.com"]),
    ("binance", &["binance.com"]),
    ("coinbase", &["coinbase.com"]),
    ("kraken", &["kraken.com"]),
    ("okx", &["okx.com"]),
    ("adobe", &["adobe.com"]),
    ("bitwarden", &["bitwarden.com"]),
    ("1password", &["1password.com"]),
];

/// 按服务名猜它在哪个网站上用：名字本身就是网站的（`gitlab.example.com`）直接用，不然查上面的表
pub fn suggest(issuer: &str) -> Vec<String> {
    let name = issuer.trim().to_lowercase();
    if let Some((_, hosts)) = KNOWN.iter().find(|(known, _)| *known == name) {
        return hosts.iter().map(|h| (*h).to_string()).collect();
    }
    if name.contains('.') && !name.contains(char::is_whitespace) {
        return normalize_host(&name).into_iter().collect();
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_tidied() {
        for (text, want) in [
            ("github.com", Some("github.com")),
            (" https://www.GitHub.com/login?a=b#c ", Some("github.com")),
            ("github.com:443", Some("github.com")),
            ("github.com.", Some("github.com")),
            ("https://github.com@evil.com/", Some("evil.com")),
            ("localhost:3000", Some("localhost")),
            ("192.168.1.1:8443", Some("192.168.1.1")),
            ("例子.中国", Some("xn--fsqu00a.xn--fiqs8s")),
            ("com", None),
            ("co.uk", None),
            ("github.io", None),
            ("", None),
            ("git hub.com", None),
            ("https://", None),
            ("[::1]", None),
        ] {
            assert_eq!(normalize_host(text).as_deref(), want, "{text}");
        }
        let list = ["A.com", "https://a.com/x", "不是", "b.com"].map(String::from);
        assert_eq!(normalize_hosts(&list), ["a.com", "b.com"]);
        assert_eq!(normalize_apps(&[" Com.Apple.Safari ".into(), "com.apple.safari".into(), "".into()]), ["com.apple.safari"]);
    }

    #[test]
    fn only_the_site_and_its_subdomains_match() {
        assert!(host_matches("github.com", "github.com"));
        assert!(host_matches("gist.github.com", "github.com"));
        for fake in ["evilgithub.com", "github.com.evil.com", "githud.com", "com", "github.co", ""] {
            assert!(!host_matches(fake, "github.com"), "{fake}");
        }
        // 记的是子域名，主站不算
        assert!(!host_matches("google.com", "accounts.google.com"));
        assert!(!host_matches("1.10.0.0.1", "10.0.0.1"));
        // 长得像的中文域名 / 西里尔字母：换成 punycode 之后就不一样了
        let fake = normalize_host("githуb.com").unwrap();
        assert!(!host_matches(&fake, "github.com"));
    }

    /// 扫完二维码那一页就要填一次，那一页的网址和登录页不一样
    #[test]
    fn the_page_that_shows_the_qr_code_counts_too() {
        for (issuer, page) in [
            ("Google", "myaccount.google.com"),
            ("Microsoft", "mysignins.microsoft.com"),
            ("Microsoft", "account.live.com"),
            ("OpenAI", "chatgpt.com"),
            ("Amazon Web Services", "us-east-1.console.aws.amazon.com"),
            ("Google", "accounts.google.com"),
        ] {
            assert!(suggest(issuer).iter().any(|site| usable_on(page, site)), "{issuer} {page}");
        }
        for fake in ["google.com", "sites.google.com", "myaccount.google.com.evil.com", "evilmyaccount.google.com", "myaccount-google.com"] {
            assert!(!usable_on(fake, "accounts.google.com"), "{fake}");
        }
        // 只认记了登录页的那一家
        assert!(!usable_on("myaccount.google.com", "github.com"));
        // 登录页都是表里会猜出来的，两边的写法都整理过
        for (login, pages) in SETUP_PAGES {
            assert!(KNOWN.iter().any(|(_, hosts)| hosts.contains(login)), "{login}");
            for host in pages.iter().chain([login]) {
                assert_eq!(normalize_host(host).as_deref(), Some(*host));
            }
        }
    }

    #[test]
    fn guesses_only_what_it_knows() {
        assert_eq!(suggest("GitHub"), ["github.com"]);
        assert_eq!(suggest(" google "), ["accounts.google.com"]);
        assert_eq!(suggest("gitlab.example.com"), ["gitlab.example.com"]);
        assert!(suggest("我的路由器").is_empty());
        assert!(suggest("").is_empty());
        assert!(suggest("GitHub 公司号").is_empty());
        // 表里的写法都是整理过的
        for (_, hosts) in KNOWN {
            for host in *hosts {
                assert_eq!(normalize_host(host).as_deref(), Some(*host));
            }
        }
    }
}
