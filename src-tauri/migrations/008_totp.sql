-- 两步验证（src-tauri/src/totp/）。
-- secret 是 platform::protect 的密文，里面带着这一行的 uid，两行的密文对调了解出来也对不上。
-- 服务和账号名存明文：哪天这台电脑打不开密文了，用户要看得到该去哪几个网站重新绑定。
-- 不塞进 secrets 表：那张表的规矩是「解不开就当没存过」，两步验证的密钥解不开时必须明说。
CREATE TABLE totp_accounts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  uid TEXT NOT NULL UNIQUE,
  issuer TEXT NOT NULL DEFAULT '',
  account TEXT NOT NULL DEFAULT '',
  kind TEXT NOT NULL DEFAULT 'totp',        -- totp | hotp
  algorithm TEXT NOT NULL DEFAULT 'SHA1',   -- SHA1 | SHA256 | SHA512
  digits INTEGER NOT NULL DEFAULT 6,
  period INTEGER NOT NULL DEFAULT 30,       -- 秒，只有 totp 用
  counter INTEGER NOT NULL DEFAULT 0,       -- 下一次要用的计数，只有 hotp 用
  secret BLOB NOT NULL,
  hosts TEXT NOT NULL DEFAULT '[]',         -- 用在哪些网站（JSON 数组，小写、punycode）
  apps TEXT NOT NULL DEFAULT '[]',          -- 用在哪些程序（JSON 数组，bundle id / exe 名）
  sort_order INTEGER NOT NULL DEFAULT 0,
  last_used_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER                        -- 在「最近删除」里，30 天后清掉
);
CREATE INDEX idx_totp_order ON totp_accounts(sort_order, id) WHERE deleted_at IS NULL;
