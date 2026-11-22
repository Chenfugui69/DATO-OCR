//! 密钥保护：钥匙串里存一把随机主密钥，密钥表里的内容用它做 AES-256-GCM。
//!
//! 和 Windows 的 DPAPI 一样，换用户 / 换机器解不开。钥匙串条目归创建它的程序所有，
//! 别的程序读它时系统会问用户。开发时每次重新编译，可执行文件的签名都会变，
//! 系统会把它当成另一个程序再问一次，点"始终允许"即可；正式签名的包不会反复问。

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use parking_lot::Mutex;
use security_framework::passwords::{get_generic_password, set_generic_password};

use crate::error::{AppError, AppResult};

const SERVICE: &str = "com.datocor.app";
const ACCOUNT: &str = "secret-store-key";
/// 密文开头的版本标记
const MAGIC: &[u8] = b"DC1";
const NONCE_LEN: usize = 12;
/// errSecItemNotFound
const ITEM_NOT_FOUND: i32 = -25300;

/// 成功的结果一直缓存。
static MASTER_KEY: Mutex<Option<[u8; 32]>> = Mutex::new(None);
/// 读 / 写钥匙串失败（多半是用户在弹框里点了拒绝）后的这段时间内不再去问钥匙串，直接报错。
/// 调用方常在数据库锁里取密钥：不负缓存的话，一次界面刷新取好几个密钥就连弹好几次框，
/// 每次都把数据库锁一起卡住。过了这段时间还能再试（用户可能改主意了）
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

fn read_or_create_key() -> Result<[u8; 32], String> {
    match get_generic_password(SERVICE, ACCOUNT) {
        Ok(bytes) => <[u8; 32]>::try_from(bytes.as_slice())
            .map_err(|_| "钥匙串里的主密钥长度不对".to_string()),
        Err(err) if err.code() == ITEM_NOT_FOUND => {
            let key: [u8; 32] = Aes256Gcm::generate_key(OsRng).into();
            set_generic_password(SERVICE, ACCOUNT, &key)
                .map_err(|e| format!("写入钥匙串失败：{e}"))?;
            Ok(key)
        }
        Err(err) => Err(format!("读取钥匙串失败：{err}")),
    }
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
}
