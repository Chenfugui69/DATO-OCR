//! 认两步验证的二维码：`otpauth://`（网站上给的）和 `otpauth-migration://`（谷歌验证器导出的，一张里有好几个）。
//! 都是纯函数。**报错和日志里不带原文**：原文里就是密钥。

use data_encoding::{Encoding, Specification, BASE32_NOPAD};
use zeroize::{Zeroize, Zeroizing};

use super::code::{digits_ok, period_ok, secret_ok, Algorithm, Kind, Secret};

const SCHEME: &str = "otpauth://";
const MIGRATION: &str = "otpauth-migration://";
/// 二维码最多装得下 4296 个字符，再长的不可能是从码里来的
const MAX_TEXT: usize = 8192;
/// 一张谷歌导出码最多十个，留够余量；再多就是有人在捣乱
const MAX_ENTRIES: usize = 100;
/// 一次导出最多分成几张。写着更多的不当真：要照着它列出缺哪几张
const MAX_BATCH: u64 = 100;

/// 认出来的一个，还没存
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// 哪家网站 / 服务
    pub issuer: String,
    pub account: String,
    pub kind: Kind,
    pub algorithm: Algorithm,
    pub digits: u32,
    pub period: u32,
    /// 按次数的：下一次要用的计数
    pub counter: u64,
    pub secret: Secret,
}

/// 认得出是两步验证、但加不进来的。`reason` 是给用户看的中文（送到界面前过 `i18n::text`）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub name: String,
    pub reason: &'static str,
}

/// 谷歌导出的多了会分成几张，这是第几张（从 0 数）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch {
    /// 哪一次导出的：同一次的几张一样
    pub id: u64,
    pub index: u32,
    pub size: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub entries: Vec<Entry>,
    pub skipped: Vec<Skipped>,
    /// 一张码最多一个；几张码合到一起的，每张一个
    pub batches: Vec<Batch>,
}

impl Parsed {
    fn failed(name: &str, reason: &'static str) -> Self {
        Self {
            skipped: vec![Skipped {
                name: name.to_string(),
                reason,
            }],
            ..Self::default()
        }
    }

    /// 把另一张码的并进来，已经有的不重复放。返回有没有新东西
    pub fn merge(&mut self, other: Self) -> bool {
        fn add<T: PartialEq>(to: &mut Vec<T>, from: Vec<T>) -> bool {
            let before = to.len();
            for one in from {
                if !to.contains(&one) {
                    to.push(one);
                }
            }
            to.len() > before
        }
        // 三样都要并，不能前面有新的就短路掉后面
        let entries = add(&mut self.entries, other.entries);
        let skipped = add(&mut self.skipped, other.skipped);
        let batches = add(&mut self.batches, other.batches);
        entries || skipped || batches
    }

    /// 谷歌一次导出分了好几张，这里面少了哪几张
    pub fn missing(&self) -> Vec<Missing> {
        let mut out: Vec<(u64, Missing)> = Vec::new();
        for b in &self.batches {
            if out.iter().any(|(id, m)| *id == b.id && m.total == b.size) {
                continue;
            }
            let here = |index| self.batches.iter().any(|o| (o.id, o.size, o.index) == (b.id, b.size, index));
            let pages = (0..b.size).filter(|i| !here(*i)).map(|i| i + 1).collect();
            out.push((b.id, Missing { pages, total: b.size }));
        }
        out.into_iter().map(|(_, m)| m).filter(|m| !m.pages.is_empty()).collect()
    }
}

/// 一次导出里少了的几张：第几张（从 1 数），一共几张
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Missing {
    pub pages: Vec<u32>,
    pub total: u32,
}

const BROKEN: &str = "二维码的内容不完整，换一张清楚的再试";
const EMPTY_SECRET: &str = "二维码里没有密钥";
const BAD_SECRET: &str = "密钥里有不该出现的字符";
const BAD_LENGTH: &str = "密钥太短或太长";
const BAD_ALGORITHM: &str = "它用的算法（MD5）不支持";
const BAD_DIGITS: &str = "验证码的位数不支持（只支持 6、7、8 位）";
const BAD_PERIOD: &str = "更换时间不支持（只支持 1 到 300 秒）";
const NO_COUNTER: &str = "按次数的验证码缺了计数";
const STEAM: &str = "Steam 令牌不是标准的两步验证，加不进来";

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// 二维码里的字是不是两步验证的
pub fn is_otpauth(text: &str) -> bool {
    let text = text.trim_start();
    starts_with_ignore_case(text, SCHEME) || starts_with_ignore_case(text, MIGRATION)
}

/// 一段文字里有没有夹着两步验证的密钥（剪贴板历史、同步收东西前查）。
/// 只看真带着密钥的：文档、代码里光写着 `otpauth://totp/` 的照常记
pub fn contains_secret(text: &str) -> bool {
    let run = |text: &str| {
        text.bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'%' | b'+' | b'/' | b'=' | b'-' | b'_'))
            .count()
    };
    // 后面像个网址的才细看；最多看这么多处，几 MB 的文字里反复出现也不会拖住入库
    const MAX_LINKS: usize = 1000;
    let like_link = |rest: &&str| {
        let after = &rest.as_bytes()["otpauth".len()..];
        ["://", "%3a", "-migration"]
            .iter()
            .any(|p| after.get(..p.len()).is_some_and(|a| a.eq_ignore_ascii_case(p.as_bytes())))
    };
    ["otpauth", "OTPAUTH", "Otpauth"].iter().any(|word| {
        let links = text.match_indices(word).map(|(at, _)| &text[at..]).filter(like_link);
        links.take(MAX_LINKS).any(|rest| {
            let mut end = rest.len().min(MAX_TEXT);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            // 一个网址里不会有空白：到空白为止就是它
            let link = rest[..end].split(char::is_whitespace).next().unwrap_or("");
            let mut link = Zeroizing::new(link.to_ascii_lowercase());
            // 网页上的二维码图常常是让别的网站画的，密钥在图片地址里又转义了一层：
            // …/chart?chl=otpauth%3A%2F%2Ftotp%2F…%3Fsecret%3D…
            if link["otpauth".len()..].starts_with("%3a") || link.starts_with("otpauth-migration%3a") {
                link = Zeroizing::new(percent_decode(&link, false));
            }
            let value = |key: &str| link.find(key).map(|i| run(&link[i + key.len()..]));
            if link.starts_with(MIGRATION) {
                value("data=").is_some_and(|n| n >= 16)
            } else {
                // 5 字节的密钥（最短的）写成 Base32 是 8 个字符
                link.starts_with(SCHEME) && value("secret=").is_some_and(|n| n >= 8)
            }
        })
    })
}

/// 认一张码。不是两步验证的返回 None；是、但一个都加不进来时 `entries` 是空的，原因在 `skipped` 里
pub fn parse(text: &str) -> Option<Parsed> {
    let text = text.trim();
    if !is_otpauth(text) {
        return None;
    }
    if text.len() > MAX_TEXT {
        return Some(Parsed::failed("", BROKEN));
    }
    Some(if starts_with_ignore_case(text, MIGRATION) {
        migration(&text[MIGRATION.len()..])
    } else {
        match single(&text[SCHEME.len()..]) {
            Ok(entry) => Parsed {
                entries: vec![entry],
                ..Parsed::default()
            },
            Err(skipped) => Parsed {
                skipped: vec![skipped],
                ..Parsed::default()
            },
        }
    })
}

/// `totp/发行方:账号?secret=…&issuer=…`
fn single(rest: &str) -> Result<Entry, Skipped> {
    // 不用 url 库：各家生成的码不守规矩的多（标签里有没转义的空格、井号），它会报错或者截断
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (kind, label) = path.split_once('/').unwrap_or((path, ""));
    let label = tidy(&percent_decode(label, false));

    let mut secret = None;
    let mut issuer = String::new();
    let mut algorithm = Some(Algorithm::Sha1);
    let mut digits = Some(6);
    let mut period = Some(30);
    let mut counter = None;
    let mut steam = false;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = Zeroizing::new(percent_decode(value, true));
        match key.to_ascii_lowercase().as_str() {
            "secret" => secret = Some(value),
            "issuer" => issuer = tidy(&value),
            "algorithm" if !value.is_empty() => algorithm = Algorithm::parse(&value),
            "digits" if !value.is_empty() => digits = value.trim().parse().ok(),
            "period" if !value.is_empty() => period = value.trim().parse().ok(),
            "counter" => counter = value.trim().parse().ok(),
            "encoder" => steam = value.eq_ignore_ascii_case("steam"),
            _ => {}
        }
    }

    let (from_label, account) = match label.split_once(':') {
        Some((head, tail)) => (head.trim().to_string(), tail.trim().to_string()),
        None => (String::new(), label),
    };
    if issuer.is_empty() {
        issuer = from_label;
    }
    let name = if issuer.is_empty() { &account } else { &issuer };
    let skip = |reason| Skipped {
        name: name.clone(),
        reason,
    };

    let kind = Kind::parse(&kind.to_ascii_lowercase()).ok_or_else(|| {
        skip(if kind.eq_ignore_ascii_case("steam") { STEAM } else { BROKEN })
    })?;
    if steam || (issuer.eq_ignore_ascii_case("steam") && digits == Some(5)) {
        return Err(skip(STEAM));
    }
    let secret = decode_secret(secret.as_deref().map_or("", |s| s.as_str())).map_err(skip)?;
    let algorithm = algorithm.ok_or_else(|| skip(BAD_ALGORITHM))?;
    let digits = digits.filter(|d| digits_ok(*d)).ok_or_else(|| skip(BAD_DIGITS))?;
    let period = period.filter(|p| period_ok(*p)).ok_or_else(|| skip(BAD_PERIOD))?;
    let counter = match kind {
        Kind::Totp => 0,
        Kind::Hotp => counter.ok_or_else(|| skip(NO_COUNTER))?,
    };
    Ok(Entry {
        issuer,
        account,
        kind,
        algorithm,
        digits,
        period,
        counter,
        secret,
    })
}

/// 密钥的 Base32。各家写法宽松：有的四个一组隔着空格、有的小写、有的带末尾的等号。
/// 也给手动输入用，所以报错要说得清
pub fn decode_secret(text: &str) -> Result<Secret, &'static str> {
    let mut clean = Zeroizing::new(String::with_capacity(text.len()));
    clean.extend(
        text.chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '=' | '\u{200b}' | '\u{feff}'))
            .map(|c| c.to_ascii_uppercase()),
    );
    if clean.is_empty() {
        return Err(EMPTY_SECRET);
    }
    if !clean.bytes().all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7')) {
        return Err(BAD_SECRET);
    }
    // 字数不成整组的（少了一位、多了一位）别的验证器也照样收：多出来的那几比特凑不成一个字节，丢掉
    if matches!(clean.len() % 8, 1 | 3 | 6) {
        clean.pop();
    }
    let bytes = lenient_base32()
        .and_then(|base32| base32.decode(clean.as_bytes()).ok())
        .ok_or(BAD_SECRET)?;
    let secret = Secret::new(bytes);
    if secret_ok(&secret) {
        Ok(secret)
    } else {
        Err(BAD_LENGTH)
    }
}

/// 标准的 Base32，但不查最后多出来的几比特是不是 0（有的网站给的就不是）
fn lenient_base32() -> Option<Encoding> {
    let mut spec: Specification = BASE32_NOPAD.specification();
    spec.check_trailing_bits = false;
    spec.encoding().ok()
}

/// 服务名、账号名：去掉两头的空白和看不见的控制字符（换行、改变文字方向的），太长的截断
pub fn tidy(text: &str) -> String {
    const MAX_CHARS: usize = 200;
    text.chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        })
        .take(MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// `%E4%BD%A0` 还原成字。`plus`：把 + 当空格（查询参数里的写法）
fn percent_decode(text: &str, plus: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) if plus => out.push(b' '),
            (b, ..) => out.push(b),
        }
        i += 1;
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    // 里面可能是密钥
    out.zeroize();
    text
}

// ───────────────────────── 谷歌验证器导出的 ─────────────────────────
//
// data 是一段 protobuf（没有官方文档，字段号来自公开的非官方定义 qistoph/otp_export）：
//   外层  1 = 一个账号（可以有很多个）  2 = 版本  3 = 一共几张  4 = 第几张  5 = 这一批的编号
//   账号  1 = 密钥  2 = 名字  3 = 发行方  4 = 算法  5 = 位数  6 = 类型  7 = 计数
// 只用得到这几个字段，不为它引入一整个 protobuf 库。

enum Value<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.rest.split_first()?;
            self.rest = rest;
            value |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        if len > self.rest.len() {
            return None;
        }
        let (head, rest) = self.rest.split_at(len);
        self.rest = rest;
        Some(head)
    }

    /// 下一个字段。读完了是 `Some(None)`，坏了是 `None`
    #[allow(clippy::option_option)]
    fn field(&mut self) -> Option<Option<(u64, Value<'a>)>> {
        if self.rest.is_empty() {
            return Some(None);
        }
        let tag = self.varint()?;
        let value = match tag & 7 {
            0 => Value::Number(self.varint()?),
            1 => Value::Bytes(self.take(8)?),
            2 => {
                let len = usize::try_from(self.varint()?).ok()?;
                Value::Bytes(self.take(len)?)
            }
            5 => Value::Bytes(self.take(4)?),
            _ => return None,
        };
        Some(Some((tag >> 3, value)))
    }
}

fn migration(rest: &str) -> Parsed {
    let query = rest.split_once('?').map_or("", |(_, q)| q);
    // 不能按查询参数那样把 + 当空格：这一段是 Base64，有的程序不转义就写进去了
    let data = query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        key.eq_ignore_ascii_case("data")
            .then(|| Zeroizing::new(percent_decode(value, false)))
    });
    let Some(bytes) = data.and_then(|d| decode_base64(&d)) else {
        return Parsed::failed("", BROKEN);
    };

    let mut out = Parsed::default();
    let (mut size, mut index, mut id) = (0u64, 0u64, 0u64);
    let mut reader = Reader { rest: &bytes };
    loop {
        match reader.field() {
            Some(Some((1, Value::Bytes(body)))) => {
                if out.entries.len() + out.skipped.len() >= MAX_ENTRIES {
                    break;
                }
                match migration_entry(body) {
                    Ok(entry) => out.entries.push(entry),
                    Err(skipped) => out.skipped.push(skipped),
                }
            }
            Some(Some((3, Value::Number(n)))) => size = n,
            Some(Some((4, Value::Number(n)))) => index = n,
            Some(Some((5, Value::Number(n)))) => id = n,
            Some(Some(_)) => {}
            Some(None) => break,
            // 后半截坏了：前面认出来的也不敢用，免得用户以为都加进来了、其实少了几个
            None => return Parsed::failed("", BROKEN),
        }
    }
    if out.entries.is_empty() && out.skipped.is_empty() {
        return Parsed::failed("", BROKEN);
    }
    if (2..=MAX_BATCH).contains(&size) && index < size {
        out.batches.push(Batch {
            id,
            index: index as u32,
            size: size as u32,
        });
    }
    out
}

fn migration_entry(body: &[u8]) -> Result<Entry, Skipped> {
    let mut secret = None;
    let (mut name, mut issuer) = (String::new(), String::new());
    let (mut algorithm, mut digits, mut kind, mut counter) = (0, 0, 0, 0);
    let mut broken = false;
    let mut reader = Reader { rest: body };
    loop {
        match reader.field() {
            Some(Some((1, Value::Bytes(b)))) => secret = Some(Secret::new(b.to_vec())),
            Some(Some((2, Value::Bytes(b)))) => name = tidy(&String::from_utf8_lossy(b)),
            Some(Some((3, Value::Bytes(b)))) => issuer = tidy(&String::from_utf8_lossy(b)),
            Some(Some((4, Value::Number(n)))) => algorithm = n,
            Some(Some((5, Value::Number(n)))) => digits = n,
            Some(Some((6, Value::Number(n)))) => kind = n,
            Some(Some((7, Value::Number(n)))) => counter = n,
            Some(Some(_)) => {}
            Some(None) => break,
            None => {
                broken = true;
                break;
            }
        }
    }
    // 名字常常是「发行方:账号」，发行方又单独给一遍
    let account = match name.split_once(':') {
        Some((head, tail)) => {
            if issuer.is_empty() {
                issuer = head.trim().to_string();
            }
            tail.trim().to_string()
        }
        None => name,
    };
    let shown = if issuer.is_empty() { &account } else { &issuer };
    let skip = |reason| Skipped {
        name: shown.clone(),
        reason,
    };
    if broken {
        return Err(skip(BROKEN));
    }
    let secret = secret.ok_or_else(|| skip(EMPTY_SECRET))?;
    if !secret_ok(&secret) {
        return Err(skip(BAD_LENGTH));
    }
    let algorithm = match algorithm {
        // 0 = 没写，都当 SHA1
        0 | 1 => Algorithm::Sha1,
        2 => Algorithm::Sha256,
        3 => Algorithm::Sha512,
        _ => return Err(skip(BAD_ALGORITHM)),
    };
    let digits = match digits {
        0 | 1 => 6,
        2 => 8,
        _ => return Err(skip(BAD_DIGITS)),
    };
    let kind = match kind {
        1 => Kind::Hotp,
        0 | 2 => Kind::Totp,
        _ => return Err(skip(BROKEN)),
    };
    Ok(Entry {
        issuer,
        account,
        kind,
        algorithm,
        digits,
        period: 30,
        // 谷歌验证器是先加一再算，导出来的是上一次用掉的计数：从下一个接着用
        counter: if kind == Kind::Hotp { counter.saturating_add(1) } else { 0 },
        secret,
    })
}

/// 标准的、网址里用的，带不带末尾等号的都认
fn decode_base64(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    use base64::engine::{general_purpose::GeneralPurpose, DecodePaddingMode, GeneralPurposeConfig};
    use base64::Engine;
    let clean: Zeroizing<String> = Zeroizing::new(
        text.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                c => c,
            })
            .collect(),
    );
    let engine = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(clean.as_bytes()).ok().map(Zeroizing::new)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::totp::code::totp;

    fn one(text: &str) -> Entry {
        let mut parsed = parse(text).expect("认得出是两步验证");
        assert_eq!(parsed.skipped, vec![], "{text}");
        assert_eq!(parsed.entries.len(), 1);
        parsed.entries.remove(0)
    }

    fn reason(text: &str) -> &'static str {
        let parsed = parse(text).expect("认得出是两步验证");
        assert_eq!(parsed.entries, vec![]);
        assert_eq!(parsed.skipped.len(), 1);
        parsed.skipped[0].reason
    }

    #[test]
    fn an_ordinary_code() {
        let e = one("otpauth://totp/GitHub:octocat?secret=JBSWY3DPEHPK3PXP&issuer=GitHub");
        assert_eq!((e.issuer.as_str(), e.account.as_str()), ("GitHub", "octocat"));
        assert_eq!((e.kind, e.algorithm, e.digits, e.period), (Kind::Totp, Algorithm::Sha1, 6, 30));
        assert_eq!(e.secret.bytes(), b"Hello!\xde\xad\xbe\xef");
    }

    #[test]
    fn secrets_with_spaces_lowercase_and_padding() {
        for text in ["jbsw y3dp ehpk 3pxp", "JBSW-Y3DP-EHPK-3PXP", "JBSWY3DPEHPK3PXP======", " jbswy3dpehpk3pxp\n"] {
            assert_eq!(decode_secret(text).unwrap().bytes(), b"Hello!\xde\xad\xbe\xef", "{text}");
        }
        assert_eq!(
            one("otpauth://totp/a?secret=jbsw%20y3dp+ehpk%203pxp").secret.bytes(),
            b"Hello!\xde\xad\xbe\xef"
        );
        // 字数不成整组、最后几比特不是 0：谷歌验证器照样收
        assert_eq!(decode_secret("JBSWY3DPEHPK3PXPA").unwrap().bytes().len(), 10);
        assert!(decode_secret("GEZDGNBVGY3TQOJQGEZDGNBVGZ").is_ok());
        assert_eq!(decode_secret(""), Err(EMPTY_SECRET));
        assert_eq!(decode_secret(" = "), Err(EMPTY_SECRET));
        assert_eq!(decode_secret("JBSWY3DPEHPK3PX1"), Err(BAD_SECRET));
        assert_eq!(decode_secret("密钥密钥密钥"), Err(BAD_SECRET));
        assert_eq!(decode_secret("密"), Err(BAD_SECRET));
        assert_eq!(decode_secret("JBSW"), Err(BAD_LENGTH));
        assert_eq!(decode_secret(&"A".repeat(400)), Err(BAD_LENGTH));
    }

    #[test]
    fn names_in_other_languages_and_odd_labels() {
        let e = one("otpauth://totp/%E5%85%AC%E5%8F%B8%E9%82%AE%E7%AE%B1%3A%E5%BC%A0%E4%B8%89?secret=JBSWY3DPEHPK3PXP");
        assert_eq!((e.issuer.as_str(), e.account.as_str()), ("公司邮箱", "张三"));
        // 没转义的中文、空格、井号
        let e = one("otpauth://totp/公司 邮箱: 张三 #2?secret=JBSWY3DPEHPK3PXP");
        assert_eq!((e.issuer.as_str(), e.account.as_str()), ("公司 邮箱", "张三 #2"));
        // 没写发行方
        let e = one("otpauth://totp/alice@example.com?secret=JBSWY3DPEHPK3PXP");
        assert_eq!((e.issuer.as_str(), e.account.as_str()), ("", "alice@example.com"));
        // 参数里的发行方优先
        let e = one("otpauth://totp/Old:me?secret=JBSWY3DPEHPK3PXP&issuer=New%20Name");
        assert_eq!(e.issuer, "New Name");
        // 什么名字都没有也收
        assert_eq!(one("otpauth://totp?secret=JBSWY3DPEHPK3PXP").account, "");
        // 改变文字方向的看不见的字符去掉：不然能把名字显示成别家的
        let e = one("otpauth://totp/x?secret=JBSWY3DPEHPK3PXP&issuer=Git%E2%80%AEbuH%0A");
        assert_eq!(e.issuer, "GitbuH");
    }

    #[test]
    fn other_parameters() {
        let e = one("OTPAUTH://TOTP/A:b?SECRET=JBSWY3DPEHPK3PXP&PERIOD=60&DIGITS=8&ALGORITHM=SHA256");
        assert_eq!((e.period, e.digits, e.algorithm), (60, 8, Algorithm::Sha256));
        let e = one("otpauth://hotp/A:b?secret=JBSWY3DPEHPK3PXP&counter=7");
        assert_eq!((e.kind, e.counter), (Kind::Hotp, 7));
        // 写了空的当没写
        assert_eq!(one("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP&digits=&period=").period, 30);
    }

    #[test]
    fn unsupported_ones_say_why() {
        let s = "secret=JBSWY3DPEHPK3PXP";
        assert_eq!(reason("otpauth://totp/a?issuer=X"), EMPTY_SECRET);
        assert_eq!(reason("otpauth://totp/a?secret=!!!!"), BAD_SECRET);
        assert_eq!(reason(&format!("otpauth://totp/a?{s}&algorithm=MD5")), BAD_ALGORITHM);
        assert_eq!(reason(&format!("otpauth://totp/a?{s}&digits=4")), BAD_DIGITS);
        assert_eq!(reason(&format!("otpauth://totp/a?{s}&digits=x")), BAD_DIGITS);
        assert_eq!(reason(&format!("otpauth://totp/a?{s}&period=0")), BAD_PERIOD);
        assert_eq!(reason(&format!("otpauth://totp/a?{s}&period=9999999999999")), BAD_PERIOD);
        assert_eq!(reason(&format!("otpauth://hotp/a?{s}")), NO_COUNTER);
        assert_eq!(reason(&format!("otpauth://totp/Steam:me?{s}&issuer=Steam&digits=5")), STEAM);
        assert_eq!(reason(&format!("otpauth://totp/Steam:me?{s}&encoder=steam")), STEAM);
        assert_eq!(reason(&format!("otpauth://steam/me?{s}")), STEAM);
        assert_eq!(reason("otpauth://"), BROKEN);
        assert_eq!(reason("otpauth://totp/a?secret=%"), BAD_SECRET);
    }

    #[test]
    fn not_ours() {
        for text in ["", "https://example.com", "otpauth", "wifi:T:WPA;", "密钥 otpauth://totp/a"] {
            assert!(parse(text).is_none(), "{text}");
        }
    }

    // ── 谷歌导出的 ──

    fn varint(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            out.push(if n == 0 { b } else { b | 0x80 });
            if n == 0 {
                return out;
            }
        }
    }

    fn bytes_field(no: u8, body: &[u8]) -> Vec<u8> {
        [vec![no << 3 | 2], varint(body.len() as u64), body.to_vec()].concat()
    }

    fn number_field(no: u8, n: u64) -> Vec<u8> {
        [vec![no << 3], varint(n)].concat()
    }

    fn account(secret: &[u8], name: &str, issuer: &str, rest: &[(u8, u64)]) -> Vec<u8> {
        let mut body = [
            bytes_field(1, secret),
            bytes_field(2, name.as_bytes()),
            bytes_field(3, issuer.as_bytes()),
        ]
        .concat();
        for (no, n) in rest {
            body.extend(number_field(*no, *n));
        }
        bytes_field(1, &body)
    }

    fn encode(raw: &[u8]) -> String {
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, raw)
    }

    fn link(raw: &[u8]) -> String {
        let data = encode(raw).replace('+', "%2B").replace('/', "%2F").replace('=', "%3D");
        format!("otpauth-migration://offline?data={data}")
    }

    /// 谷歌导出的第 `index` 张（从 0 数，共 `size` 张），每个名字一个账号。密钥是编的，名字不同密钥就不同
    pub fn export(names: &[&str], id: u64, index: u64, size: u64) -> String {
        let mut raw = Vec::new();
        for name in names {
            let key: Vec<u8> = name.bytes().cycle().take(20).collect();
            raw.extend(account(&key, name, "Example", &[(4, 1), (5, 1), (6, 2)]));
        }
        for (no, n) in [(2, 1), (3, size), (4, index), (5, id)] {
            raw.extend(number_field(no, n));
        }
        link(&raw)
    }

    /// 别人公开的一张示例（dim13/otpauth 的说明里那张），不是自己拼的：确认字段号没弄错
    #[test]
    fn a_published_sample() {
        let e = one("otpauth-migration://offline?data=CjEKCkhlbGxvId6tvu8SGEV4YW1wbGU6YWxpY2VAZ29vZ2xlLmNvbRoHRXhhbXBsZTAC");
        assert_eq!((e.issuer.as_str(), e.account.as_str()), ("Example", "alice@google.com"));
        assert_eq!((e.kind, e.algorithm, e.digits, e.period), (Kind::Totp, Algorithm::Sha1, 6, 30));
        assert_eq!(e.secret, decode_secret("JBSWY3DPEHPK3PXP").unwrap());
    }

    #[test]
    fn several_accounts_in_one_code() {
        let key = b"12345678901234567890";
        let raw = [
            account(key, "Example:alice", "Example", &[(4, 1), (5, 1), (6, 2)]),
            account(key, "bob", "", &[(4, 2), (5, 2), (6, 2)]),
            account(key, "Shop:carol", "", &[(4, 1), (5, 1), (6, 1), (7, 4)]),
            account(key, "old", "Legacy", &[(4, 4), (5, 1), (6, 2)]),
            number_field(2, 1),
            number_field(3, 3),
            number_field(4, 1),
            number_field(5, 1_234_567),
        ]
        .concat();
        let parsed = parse(&link(&raw)).unwrap();
        assert_eq!(parsed.batches, [Batch { id: 1_234_567, index: 1, size: 3 }]);
        assert_eq!(parsed.missing(), [Missing { pages: vec![1, 3], total: 3 }]);
        let [a, b, c] = parsed.entries.as_slice() else { panic!("{parsed:?}") };
        assert_eq!((a.issuer.as_str(), a.account.as_str(), a.digits), ("Example", "alice", 6));
        assert_eq!((b.issuer.as_str(), b.account.as_str(), b.digits), ("", "bob", 8));
        assert_eq!(b.algorithm, Algorithm::Sha256);
        // 谷歌记的是上一次用掉的计数
        assert_eq!((c.issuer.as_str(), c.kind, c.counter), ("Shop", Kind::Hotp, 5));
        // MD5 的那个跳过，不影响别的
        assert_eq!(parsed.skipped, vec![Skipped { name: "Legacy".into(), reason: BAD_ALGORITHM }]);
        // 算出来的和 RFC 的样例一样
        assert_eq!(totp(a.algorithm, &a.secret, a.period, 8, 59_000).0, "94287082");
    }

    #[test]
    fn several_codes_put_together() {
        let part = |name: &str, id, index, size| parse(&export(&[name], id, index, size)).unwrap();
        let mut all = Parsed::default();
        assert!(all.merge(part("a", 7, 0, 3)));
        assert!(all.merge(part("c", 7, 2, 3)));
        // 同一张又来一遍：什么都没多
        assert!(!all.merge(part("a", 7, 0, 3)));
        assert_eq!(all.entries.len(), 2);
        assert_eq!(all.missing(), [Missing { pages: vec![2], total: 3 }]);
        // 另一次导出的，张数一样也不混在一起
        assert!(all.merge(part("d", 8, 1, 3)));
        assert_eq!(all.missing(), [Missing { pages: vec![2], total: 3 }, Missing { pages: vec![1, 3], total: 3 }]);
        // 里面的账号都有了，但少的那一张补上了
        assert!(all.merge(part("a", 7, 1, 3)));
        assert_eq!(all.missing(), [Missing { pages: vec![1, 3], total: 3 }]);
        // 网站给的单个码：没有缺不缺
        all.batches.clear();
        assert!(all.merge(parse("otpauth://totp/x?secret=JBSWY3DPEHPK3PXP").unwrap()));
        assert_eq!(all.missing(), []);
        // 张数写成天文数字：不照着它数
        assert_eq!(part("a", 7, 0, u64::from(u32::MAX)).batches, []);
        assert_eq!(part("a", 7, 3, 3).batches, []);
    }

    #[test]
    fn migration_data_with_a_bare_plus() {
        // 找一个编码后带 + 和 / 的密钥
        let raw = account(&[0xef, 0xbe, 0xfb, 0xef, 0xbe, 0xfb, 0xff, 0xff, 0xff, 0xff], "a", "", &[(6, 2)]);
        let data = encode(&raw);
        assert!(data.contains('+') && data.contains('/'), "{data}");
        let want = parse(&link(&raw)).unwrap();
        assert_eq!(want.entries.len(), 1);
        // 没转义的 +、网址安全的写法、去掉末尾等号
        for data in [data.clone(), data.replace('+', "-").replace('/', "_"), data.trim_end_matches('=').to_string()] {
            assert_eq!(parse(&format!("otpauth-migration://offline?data={data}")).unwrap(), want);
        }
    }

    #[test]
    fn broken_migration_data_never_panics() {
        for text in [
            "otpauth-migration://",
            "otpauth-migration://offline",
            "otpauth-migration://offline?data=",
            "otpauth-migration://offline?data=****",
            "otpauth-migration://offline?data=%",
        ] {
            assert_eq!(reason(text), BROKEN, "{text}");
        }
        // 从好的一张上面截断、逐字节改坏
        let raw = [
            account(b"12345678901234567890", "Example:alice", "Example", &[(4, 1), (5, 1), (6, 2)]),
            number_field(3, 1),
        ]
        .concat();
        for cut in 0..raw.len() {
            let _ = parse(&link(&raw[..cut]));
            let mut bad = raw.clone();
            bad[cut] ^= 0xff;
            let _ = parse(&link(&bad));
        }
        // 长度写成天文数字
        assert_eq!(reason(&link(&[&[0x0a][..], &varint(u64::MAX)].concat())), BROKEN);
        // 超长输入
        assert_eq!(reason(&format!("otpauth://totp/{}", "a".repeat(100_000))), BROKEN);
    }

    /// 胡乱拼的、从好的上面改坏的，怎么都不能崩；认出来的一定是能用的
    #[test]
    fn garbage_never_panics() {
        const PIECES: &[&str] = &[
            "otpauth://", "OTPAUTH://", "otpauth-migration://", "offline", "totp", "hotp", "steam", "/", "?", "&", "=", ":", "%", "%E4", "%3A",
            "%2", "+", " ", "secret=", "issuer=", "digits=", "period=", "counter=", "algorithm=", "data=", "encoder=", "JBSWY3DPEHPK3PXP",
            "CjEKCkhlbGxvId6tvu8", "6", "8", "-1", "99999999999999999999", "SHA256", "MD5", "验证", "\u{202e}", "\u{0}", "🔑", "a", "é", "\n",
        ];
        // 线性同余，每次跑都一样
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % n
        };
        for round in 0..20_000 {
            let mut text = String::from(PIECES[next(3)]);
            for _ in 0..next(14) {
                text.push_str(PIECES[next(PIECES.len())]);
            }
            for e in parse(&text).map(|p| p.entries).unwrap_or_default() {
                assert!(digits_ok(e.digits) && period_ok(e.period) && secret_ok(&e.secret), "第 {round} 个 {text:?}");
                assert_eq!(totp(e.algorithm, &e.secret, e.period, e.digits, 59_000).0.len(), e.digits as usize);
            }
            let _ = (contains_secret(&text), decode_secret(&text), tidy(&text));
        }
    }

    #[test]
    fn finds_secrets_inside_longer_text() {
        assert!(contains_secret("otpauth://totp/a?secret=JBSWY3DPEHPK3PXP"));
        assert!(contains_secret("备用：\nOTPAUTH://TOTP/A?ISSUER=B&SECRET=JBSWY3DPEHPK3PXP 收好"));
        assert!(contains_secret("x otpauth-migration://offline?data=CjEKCkhlbGxvIQ%3D%3D"));
        // 夹在图片地址里、转义过一层的
        let image = |inner: &str| format!("<img src=\"https://chart.example.com/?cht=qr&chl={inner}\">");
        assert!(contains_secret(&image("otpauth%3A%2F%2Ftotp%2FA%3Ab%3Fsecret%3DJBSWY3DPEHPK3PXP%26issuer%3DA")));
        assert!(contains_secret(&image("otpauth-migration%3A%2F%2Foffline%3Fdata%3DCjEKCkhlbGxvIQ%253D%253D")));
        assert!(!contains_secret(&image("otpauth%3A%2F%2Ftotp%2FA%3Ab")));
        // 只是提到，没有密钥
        assert!(!contains_secret("二维码里是 otpauth://totp/ 开头的网址"));
        assert!(!contains_secret("otpauth://totp/{issuer}?secret={secret}&issuer=x"));
        assert!(!contains_secret("otpauth://totp/a secret=JBSWY3DPEHPK3PXP"));
        assert!(!contains_secret("https://example.com/?secret=JBSWY3DPEHPK3PXP"));
        assert!(!contains_secret(&format!("otpauth://{}", "啊".repeat(5000))));
        // 几 MB 没有空白、反复出现这个词的文字：不能把入库线程拖住
        let started = std::time::Instant::now();
        assert!(!contains_secret(&"otpauth".repeat(300_000)));
        assert!(!contains_secret(&"otpauth://totp/".repeat(100_000)));
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let parsed = parse("otpauth://totp/GitHub:octocat?secret=JBSWY3DPEHPK3PXP&issuer=GitHub").unwrap();
        let text = format!("{parsed:?}");
        assert!(text.contains("octocat"));
        for leak in ["JBSWY3DPEHPK3PXP", "Hello", "72, 101"] {
            assert!(!text.contains(leak), "{text}");
        }
    }
}
