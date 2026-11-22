//! 同步用到的密码学。全部用 RustCrypto / dalek 的现成实现，不自己造（规格 09 §3.2）。
//!
//! - 内容加密：XChaCha20-Poly1305，每条随机 24 字节 nonce，放在密文前面
//! - 局域网配对：双方各出一个一次性 X25519 密钥，HKDF 派生出会话密钥和 6 位核对数字
//!   （两边屏幕上的数字一致 = 中间没有人调包）。加入方先只交公钥的哈希（承诺），拿到主机公钥后
//!   才交公钥本体：中间人在看到对方公钥之前就得定下自己的，没法在本地反复换密钥去凑出相同的数字。
//!   旧版本（v1）没有承诺、只有 4 位，主机为了兼容还认
//! - WebDAV：同步密码经 Argon2id 派生出内容密钥，盐和参数放在网盘上（盐不是秘密）

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{EphemeralSecret, PublicKey};

use crate::error::{AppError, AppResult};

pub type SecretKey = [u8; 32];
const NONCE_LEN: usize = 24;

pub fn random_key() -> SecretKey {
    let mut key = [0u8; 32];
    OsRng.fill_bytes(&mut key);
    key
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    OsRng.fill_bytes(&mut out);
    out
}

/// 加密：输出 `nonce(24) ‖ 密文 ‖ tag(16)`。`aad` 不加密但参与校验（用来绑定用途，防止挪用）。
pub fn seal(key: &SecretKey, plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let body = cipher
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad })
        // 只在明文超过 256 GB 时失败；真失败了输出空的，对方解密会报错
        .unwrap_or_default();
    let mut out = Vec::with_capacity(NONCE_LEN + body.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&body);
    out
}

pub fn open(key: &SecretKey, sealed: &[u8], aad: &[u8]) -> AppResult<Vec<u8>> {
    if sealed.len() < NONCE_LEN + 16 {
        return Err(AppError::msg("密文太短"));
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad })
        .map_err(|_| AppError::msg("解密失败：密钥不对或内容被改过"))
}

/// 配对的一方。`transcript` 两边必须一样：版本 ‖ 加入方公钥 ‖ 主机公钥 ‖ 设备码。
pub struct Handshake {
    secret: EphemeralSecret,
    public: PublicKey,
}

pub struct PairSession {
    pub key: SecretKey,
    /// 核对数字（v2 6 位，旧版 v1 4 位）
    pub sas: String,
}

/// 现在的配对协议（先承诺后揭示、6 位核对数字）的核对数字位数
pub const SAS_DIGITS: u32 = 6;
/// 旧版本配对协议的位数，只在主机兼容旧版加入方时用
pub const SAS_DIGITS_V1: u32 = 4;

impl Handshake {
    pub fn new() -> Self {
        let secret = EphemeralSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret);
        Self { secret, public }
    }

    pub fn public(&self) -> [u8; 32] {
        self.public.to_bytes()
    }

    /// `digits` 是核对数字的位数：v2 用 `SAS_DIGITS`，旧版 v1 用 `SAS_DIGITS_V1`
    pub fn finish(self, peer: &[u8], transcript: &[u8], digits: u32) -> AppResult<PairSession> {
        let peer: [u8; 32] = peer
            .try_into()
            .map_err(|_| AppError::msg("对方公钥长度不对"))?;
        let shared = self.secret.diffie_hellman(&PublicKey::from(peer));
        // 低阶点（全零共享密钥）：对方在捣乱
        if !shared.was_contributory() {
            return Err(AppError::msg("对方公钥无效"));
        }
        let hk = Hkdf::<Sha256>::new(Some(transcript), shared.as_bytes());
        let mut key = [0u8; 32];
        hk.expand(b"dato-cor/pair/key", &mut key)
            .map_err(|_| AppError::msg("密钥派生失败"))?;
        let sas = if digits == SAS_DIGITS_V1 {
            // 旧版的算法原样保留，不然和旧版本的加入方对不上
            let mut sas = [0u8; 4];
            hk.expand(b"dato-cor/pair/sas", &mut sas)
                .map_err(|_| AppError::msg("密钥派生失败"))?;
            format!("{:04}", u32::from_be_bytes(sas) % 10_000)
        } else {
            // 取 8 字节再取模，取模带来的偏差可以忽略
            let mut sas = [0u8; 8];
            hk.expand(b"dato-cor/pair/sas", &mut sas)
                .map_err(|_| AppError::msg("密钥派生失败"))?;
            let digits = digits.clamp(4, 9);
            let modulo = 10u64.pow(digits);
            format!(
                "{:0width$}",
                u64::from_be_bytes(sas) % modulo,
                width = digits as usize
            )
        };
        Ok(PairSession { key, sas })
    }
}

/// 现在的配对记录（v2，先承诺后揭示）。和 v1 用不同的前缀，两种协议派生出的密钥不会混用
pub fn pair_transcript(member_pub: &[u8], host_pub: &[u8], code: &str) -> Vec<u8> {
    transcript(b"dato-cor/pair/v2", member_pub, host_pub, code)
}

/// 旧版本的配对记录（v1，没有承诺），主机兼容旧版加入方时用
pub fn pair_transcript_v1(member_pub: &[u8], host_pub: &[u8], code: &str) -> Vec<u8> {
    transcript(b"dato-cor/pair/v1", member_pub, host_pub, code)
}

fn transcript(label: &[u8], member_pub: &[u8], host_pub: &[u8], code: &str) -> Vec<u8> {
    let mut t = label.to_vec();
    t.extend_from_slice(member_pub);
    t.extend_from_slice(host_pub);
    t.extend_from_slice(code.as_bytes());
    t
}

/// 加入方对自己公钥的承诺：SHA-256(前缀 ‖ 公钥)
pub fn pair_commitment(member_pub: &[u8]) -> [u8; 32] {
    // 写全路径：作用域里还有 chacha20poly1305 的 `KeyInit::new`
    let mut h = <Sha256 as Digest>::new();
    h.update(b"dato-cor/pair/commit");
    h.update(member_pub);
    h.finalize().into()
}

/// Argon2id 参数，跟着盐一起存在网盘上，以后调参数旧数据还能解。
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KdfParams {
    /// 内存，KiB
    pub m: u32,
    pub t: u32,
    pub p: u32,
}

impl Default for KdfParams {
    /// 64 MB、3 轮、4 线程（规格 09 §3.2），一般电脑上半秒左右
    fn default() -> Self {
        Self {
            m: 64 * 1024,
            t: 3,
            p: 4,
        }
    }
}

/// 参数的上限：参数是从网盘上的 group.json 读来的，谁能写网盘谁就能填个几百 GB 内存、上亿轮，
/// 一派生就把内存吃光（release 里分配失败直接退出）或者卡死在后台。默认值离这些上限都很远
const KDF_MAX_M_KIB: u32 = 1024 * 1024; // 1 GiB
const KDF_MAX_T: u32 = 10;
const KDF_MAX_P: u32 = 16;

pub fn password_key(password: &str, salt: &[u8], params: KdfParams) -> AppResult<SecretKey> {
    if params.m > KDF_MAX_M_KIB || params.t > KDF_MAX_T || params.p > KDF_MAX_P {
        return Err(AppError::msg(
            "网盘上的 group.json 里 Argon2 参数大得不正常，可能被改过",
        ));
    }
    let params = Params::new(params.m, params.t, params.p, Some(32))
        .map_err(|e| AppError::msg(format!("Argon2 参数无效：{e}")))?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| AppError::msg(format!("同步密码派生失败：{e}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_roundtrip_and_tamper() {
        let key = random_key();
        let sealed = seal(&key, b"hello", b"record");
        assert_eq!(open(&key, &sealed, b"record").unwrap(), b"hello");
        // 换了用途、换了密钥、改了一个字节都解不开
        assert!(open(&key, &sealed, b"other").is_err());
        assert!(open(&random_key(), &sealed, b"record").is_err());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open(&key, &bad, b"record").is_err());
    }

    #[test]
    fn both_sides_agree_on_key_and_sas() {
        let member = Handshake::new();
        let host = Handshake::new();
        let (mp, hp) = (member.public(), host.public());
        let t = pair_transcript(&mp, &hp, "12345678");
        let a = member.finish(&hp, &t, SAS_DIGITS).unwrap();
        let b = host.finish(&mp, &t, SAS_DIGITS).unwrap();
        assert_eq!(a.key, b.key);
        assert_eq!(a.sas, b.sas);
        assert_eq!(a.sas.len(), 6);
        assert!(a.sas.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn v1_still_gives_four_digits() {
        let member = Handshake::new();
        let host = Handshake::new();
        let (mp, hp) = (member.public(), host.public());
        let t = pair_transcript_v1(&mp, &hp, "12345678");
        let a = member.finish(&hp, &t, SAS_DIGITS_V1).unwrap();
        let b = host.finish(&mp, &t, SAS_DIGITS_V1).unwrap();
        assert_eq!(a.sas, b.sas);
        assert_eq!(a.sas.len(), 4);
    }

    #[test]
    fn commitment_binds_the_key() {
        let a = Handshake::new().public();
        let b = Handshake::new().public();
        assert_eq!(pair_commitment(&a), pair_commitment(&a));
        assert_ne!(pair_commitment(&a), pair_commitment(&b));
    }

    #[test]
    fn different_code_gives_different_key() {
        let member = Handshake::new();
        let host = Handshake::new();
        let (mp, hp) = (member.public(), host.public());
        let a = member
            .finish(&hp, &pair_transcript(&mp, &hp, "11111111"), SAS_DIGITS)
            .unwrap();
        let b = host
            .finish(&mp, &pair_transcript(&mp, &hp, "22222222"), SAS_DIGITS)
            .unwrap();
        assert_ne!(a.key, b.key);
    }

    #[test]
    fn low_order_point_is_rejected() {
        assert!(Handshake::new()
            .finish(&[0u8; 32], b"t", SAS_DIGITS)
            .is_err());
    }

    #[test]
    fn password_key_is_deterministic() {
        let fast = KdfParams { m: 256, t: 1, p: 1 };
        let a = password_key("同步密码", b"saltsaltsalt", fast).unwrap();
        let b = password_key("同步密码", b"saltsaltsalt", fast).unwrap();
        let c = password_key("同步密码!", b"saltsaltsalt", fast).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
