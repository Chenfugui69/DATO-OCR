//! 密钥保护：钥匙串里存一把随机主密钥，密钥表里的内容用它做 AES-256-GCM。
//!
//! 和 Windows 的 DPAPI 一样，换用户 / 换机器解不开。钥匙串条目归创建它的程序所有，
//! 别的程序读它时系统会问用户。开发时每次重新编译，可执行文件的签名都会变，
//! 系统会把它当成另一个程序再问一次，点"始终允许"即可；正式签名的包不会反复问。

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use parking_lot::Mutex;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::passwords::get_generic_password;

use crate::error::{AppError, AppResult};

const SERVICE: &str = "com.datocor.app";
const ACCOUNT: &str = "secret-store-key";
/// 密文开头的版本标记
const MAGIC: &[u8] = b"DC1";
const NONCE_LEN: usize = 12;
/// errSecItemNotFound
const ITEM_NOT_FOUND: i32 = -25300;
/// errSecDuplicateItem
const DUPLICATE_ITEM: i32 = -25299;

/// 成功的结果一直缓存。
static MASTER_KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
/// 读 / 写钥匙串失败（多半是用户在弹框里点了拒绝）后的这段时间内不再去问钥匙串，直接报错。
/// 不负缓存的话，一次界面刷新取好几个密钥就连弹好几次框。
/// 过了这段时间还能再试（用户可能改主意了）
static FAILED_AT: Mutex<Option<(std::time::Instant, String)>> = Mutex::new(None);
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

fn master_key() -> AppResult<[u8; 32]> {
    // 测试实例（`CHENOCR_TEST_DATA_DIR`，数据放在别处、用完就扔）不碰用户的钥匙串：
    // 否则一启动（生成 MCP 令牌要存密钥）就弹钥匙串密码框，自动化测试卡在那里等人点
    if std::env::var_os("CHENOCR_TEST_DATA_DIR").is_some() {
        return Ok(*b"chenocr-test-master-key-32bytes!");
    }
    let mut cached = MASTER_KEY.lock();
    if let Some(key) = *cached {
        return Ok(key);
    }
    if let Some((at, msg)) = &*FAILED_AT.lock() {
        if at.elapsed() < RETRY_AFTER {
            return Err(AppError::msg(msg.clone()));
        }
    }
    match read_or_create_key() {
        Ok(key) => {
            *cached = Some(key);
            *FAILED_AT.lock() = None;
            Ok(key)
        }
        Err(msg) => {
            *FAILED_AT.lock() = Some((std::time::Instant::now(), msg.clone()));
            Err(AppError::msg(msg))
        }
    }
}

/// 用户自己要求再试一次：不等 `RETRY_AFTER`，下一次用密钥时马上再问钥匙串
pub fn forget_failure() {
    *FAILED_AT.lock() = None;
}

fn read_or_create_key() -> Result<[u8; 32], String> {
    let read = || match get_generic_password(SERVICE, ACCOUNT) {
        Ok(bytes) => <[u8; 32]>::try_from(bytes.as_slice())
            .map(Some)
            .map_err(|_| "钥匙串里的主密钥长度不对".to_string()),
        Err(err) if err.code() == ITEM_NOT_FOUND => Ok(None),
        Err(err) => Err(format!("读取钥匙串失败：{err}")),
    };
    // 只加，不覆盖：`set_generic_password` 碰上已经有的会改掉它
    let add = |key: &[u8; 32]| {
        match SecKeychain::default().and_then(|k| k.add_generic_password(SERVICE, ACCOUNT, key)) {
            Ok(()) => Ok(true),
            Err(err) if err.code() == DUPLICATE_ITEM => Ok(false),
            Err(err) => Err(format!("写入钥匙串失败：{err}")),
        }
    };
    settle_key(read, add)
}

/// 有就用，没有就建一把。`add` 返回 false = 已经有了。两个进程同时第一次用（正式版和测试版一起开）时，
/// 都会先看到「没有」：晚的那个要改用早的那把。各用各的话，早的那个这次加密的东西
/// （可能正好是刚加的两步验证密钥）重启后就再也解不开了
fn settle_key(
    read: impl Fn() -> Result<Option<[u8; 32]>, String>,
    add: impl Fn(&[u8; 32]) -> Result<bool, String>,
) -> Result<[u8; 32], String> {
    if let Some(key) = read()? {
        return Ok(key);
    }
    let key: [u8; 32] = Aes256Gcm::generate_key(OsRng).into();
    if add(&key)? {
        return Ok(key);
    }
    // 说有了、再读又没有：正好这时候被删了。再点一次就会重新建
    read()?.ok_or_else(|| format!("读取钥匙串失败：{ITEM_NOT_FOUND}"))
}

fn seal(key: &[u8; 32], plain: &[u8]) -> AppResult<Vec<u8>> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let sealed = cipher
        .encrypt(&nonce, plain)
        .map_err(|_| AppError::msg("加密失败"))?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + sealed.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open(key: &[u8; 32], sealed: &[u8]) -> AppResult<Vec<u8>> {
    let body = sealed
        .strip_prefix(MAGIC)
        .filter(|b| b.len() > NONCE_LEN)
        .ok_or_else(|| AppError::msg("密文格式不对"))?;
    let (nonce, data) = body.split_at(NONCE_LEN);
    Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
        .decrypt(Nonce::from_slice(nonce), data)
        .map_err(|_| AppError::msg("解密失败"))
}

pub fn protect(plain: &[u8]) -> AppResult<Vec<u8>> {
    seal(&master_key()?, plain)
}

pub fn unprotect(cipher: &[u8]) -> AppResult<Vec<u8>> {
    open(&master_key()?, cipher)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不碰钥匙串（会弹系统对话框），只测加解密本身。
    #[test]
    fn roundtrip() {
        let key = [7u8; 32];
        let sealed = seal(&key, b"sk-test-123").unwrap();
        assert_ne!(sealed, b"sk-test-123");
        assert_eq!(open(&key, &sealed).unwrap(), b"sk-test-123");
        // 每次的随机数不同，同样的明文密文也不同
        assert_ne!(seal(&key, b"sk-test-123").unwrap(), sealed);
        assert!(open(&[8u8; 32], &sealed).is_err());
        assert!(open(&key, b"garbage").is_err());
    }

    /// 0.3.5 存下的密钥（翻译、AI、邮箱、WebDAV）现在还解得开：密文的格式、钥匙串里那一条的名字都不能改，
    /// 改了老用户存过的全部作废。密文是照 0.3.5 的格式另外算出来的，不是这里的 `seal` 写的
    #[test]
    fn secrets_saved_by_released_versions_still_open() {
        assert_eq!((SERVICE, ACCOUNT), ("com.datocor.app", "secret-store-key"));
        let saved = "4443310102030405060708090a0b0c2b3e0c59b3bc0584355dbb8e79944d59b5ff3bb8d14820c924688e50c4303454";
        let saved: Vec<u8> = (0..saved.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&saved[i..i + 2], 16).unwrap())
            .collect();
        let plain = open(b"chenocr-test-master-key-32bytes!", &saved).unwrap();
        assert_eq!(String::from_utf8(plain).unwrap(), "sk-老用户-123");
    }

    /// 两个进程同时第一次用：都看到「没有」，最后用的必须是同一把
    #[test]
    fn everyone_ends_up_with_the_same_key() {
        let chain = Mutex::new(None::<[u8; 32]>);
        let read = || Ok(*chain.lock());
        let add = |key: &[u8; 32]| {
            let mut now = chain.lock();
            Ok(now.is_none() && now.replace(*key).is_none())
        };
        // 看的时候还没有，正要加的时候别人先加了一把
        let first = std::cell::Cell::new(true);
        let late = settle_key(
            || if first.replace(false) { Ok(None) } else { read() },
            |key| {
                if chain.lock().is_none() {
                    settle_key(read, add)?;
                }
                add(key)
            },
        )
        .unwrap();
        assert_eq!(Some(late), *chain.lock());
        assert_eq!(settle_key(read, add).unwrap(), late, "之后一直是它");
        // 不让读、不让写：报错，不自己编一把
        assert!(settle_key(|| Err("拒绝".into()), add).is_err());
        assert!(settle_key(|| Ok(None), |_| Err("拒绝".into())).is_err());
    }
}
