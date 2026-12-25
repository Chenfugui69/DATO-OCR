//! 算验证码：按次数的（HOTP，RFC 4226）和按时间的（TOTP，RFC 6238）。纯函数，对着 RFC 里的样例测过。

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// 两步验证的密钥（明文）。丢掉时把内存抹掉；`{:?}` 只印一个「…」，不小心写进日志也漏不出来
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Zeroizing::new(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("…")
    }
}

/// 按时间变，还是按一次变一次
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Totp,
    Hotp,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Totp => "totp",
            Self::Hotp => "hotp",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "totp" => Some(Self::Totp),
            "hotp" => Some(Self::Hotp),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Algorithm {
    #[serde(rename = "SHA1")]
    Sha1,
    #[serde(rename = "SHA256")]
    Sha256,
    #[serde(rename = "SHA512")]
    Sha512,
}

impl Algorithm {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha512 => "SHA512",
        }
    }

    /// 各家写法不一：`SHA1`、`sha-256`、`HmacSHA512`。不支持的（MD5）是 None
    pub fn parse(name: &str) -> Option<Self> {
        let name: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        match name.strip_prefix("HMAC").unwrap_or(&name) {
            "SHA1" => Some(Self::Sha1),
            "SHA256" => Some(Self::Sha256),
            "SHA512" => Some(Self::Sha512),
            _ => None,
        }
    }
}

/// 几位数字。只有这三种有人用，别的多半是二维码坏了
pub fn digits_ok(digits: u32) -> bool {
    (6..=8).contains(&digits)
}

/// 多少秒换一个
pub fn period_ok(period: u32) -> bool {
    (1..=300).contains(&period)
}

/// 密钥长度（字节）。RFC 建议 20，常见的最短是 10；太短的一猜就中，太长的多半不是密钥
pub fn secret_ok(secret: &Secret) -> bool {
    (5..=128).contains(&secret.bytes().len())
}

/// 按次数的验证码
pub fn hotp(algorithm: Algorithm, secret: &Secret, counter: u64, digits: u32) -> String {
    let message = counter.to_be_bytes();
    // HMAC 什么长度的密钥都收，`new_from_slice` 不会失败
    macro_rules! mac {
        ($hash:ty) => {
            Hmac::<$hash>::new_from_slice(secret.bytes())
                .map(|mut mac| {
                    mac.update(&message);
                    mac.finalize().into_bytes().to_vec()
                })
                .unwrap_or_default()
        };
    }
    let digest = Zeroizing::new(match algorithm {
        Algorithm::Sha1 => mac!(sha1::Sha1),
        Algorithm::Sha256 => mac!(sha2::Sha256),
        Algorithm::Sha512 => mac!(sha2::Sha512),
    });
    // RFC 4226 §5.3：最后一个字节的低 4 位说从哪儿取 4 个字节
    let at = digest.last().map_or(0, |b| usize::from(b & 0x0f));
    let word = digest
        .get(at..at + 4)
        .map_or(0, |b| u32::from_be_bytes([b[0] & 0x7f, b[1], b[2], b[3]]));
    let digits = digits.clamp(1, 9);
    format!("{:0width$}", word % 10u32.pow(digits), width = digits as usize)
}

/// 按时间的验证码，和它到哪一刻（Unix 毫秒）就换下一个
pub fn totp(algorithm: Algorithm, secret: &Secret, period: u32, digits: u32, now_ms: i64) -> (String, i64) {
    let span = i64::from(period.max(1)) * 1000;
    let step = now_ms.max(0) / span;
    (
        hotp(algorithm, secret, step.unsigned_abs(), digits),
        (step + 1) * span,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Secret {
        Secret::new(text.as_bytes().to_vec())
    }

    /// RFC 4226 附录 D
    #[test]
    fn rfc4226_vectors() {
        let key = secret("12345678901234567890");
        let want = [
            "755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583", "399871",
            "520489",
        ];
        for (counter, code) in want.iter().enumerate() {
            assert_eq!(&hotp(Algorithm::Sha1, &key, counter as u64, 6), code, "第 {counter} 次");
        }
    }

    /// RFC 6238 附录 B：三种算法，8 位。各自的密钥长度不一样（RFC 正文没写清，勘误里说明了）
    #[test]
    fn rfc6238_vectors() {
        let sha1 = secret("12345678901234567890");
        let sha256 = secret("12345678901234567890123456789012");
        let sha512 = secret("1234567890123456789012345678901234567890123456789012345678901234");
        for (secs, a, b, c) in [
            (59, "94287082", "46119246", "90693936"),
            (1_111_111_109, "07081804", "68084774", "25091201"),
            (1_111_111_111, "14050471", "67062674", "99943326"),
            (1_234_567_890, "89005924", "91819424", "93441116"),
            (2_000_000_000, "69279037", "90698825", "38618901"),
            (20_000_000_000, "65353130", "77737706", "47863826"),
        ] {
            let at = secs * 1000;
            assert_eq!(totp(Algorithm::Sha1, &sha1, 30, 8, at).0, a, "SHA1 {secs}");
            assert_eq!(totp(Algorithm::Sha256, &sha256, 30, 8, at).0, b, "SHA256 {secs}");
            assert_eq!(totp(Algorithm::Sha512, &sha512, 30, 8, at).0, c, "SHA512 {secs}");
        }
    }

    /// 到点的那一毫秒就是下一个码，前一毫秒还是这一个
    #[test]
    fn switches_exactly_on_the_boundary() {
        let key = secret("12345678901234567890");
        let at = |ms| totp(Algorithm::Sha1, &key, 30, 6, ms);
        assert_eq!(at(0), ("755224".into(), 30_000));
        assert_eq!(at(29_999), ("755224".into(), 30_000));
        assert_eq!(at(30_000), ("287082".into(), 60_000));
        // 60 秒一换的：同一个计数，时刻翻倍
        assert_eq!(totp(Algorithm::Sha1, &key, 60, 6, 119_999), ("287082".into(), 120_000));
        // 电脑时间在 1970 年以前也不能崩
        assert_eq!(at(-5).0, "755224");
    }

    #[test]
    fn keeps_leading_zeros() {
        let key = secret("12345678901234567890");
        assert_eq!(totp(Algorithm::Sha1, &key, 30, 8, 1_111_111_109_000).0, "07081804");
    }

    #[test]
    fn algorithm_names_are_lenient() {
        for name in ["SHA1", "sha1", "SHA-1", "HmacSHA1"] {
            assert_eq!(Algorithm::parse(name), Some(Algorithm::Sha1), "{name}");
        }
        assert_eq!(Algorithm::parse("HMAC-SHA256"), Some(Algorithm::Sha256));
        assert_eq!(Algorithm::parse("SHA512"), Some(Algorithm::Sha512));
        assert_eq!(Algorithm::parse("MD5"), None);
        assert_eq!(Algorithm::parse(""), None);
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let key = secret("12345678901234567890");
        assert_eq!(format!("{key:?}"), "…");
        assert_eq!(format!("{:?}", Some(&key)), "Some(…)");
    }
}
