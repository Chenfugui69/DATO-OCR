-- 翻译记录 + 术语表
--
-- 翻译记录只存用户明确发起、看到了结果的翻译（划词翻译、输入翻译）；截图原位翻译是按块批量的，不存。
-- 同一段原文 + 目标语言 + 翻译源只留一条，再翻一次只更新时间和译文（source_hash 是原文的 SHA-256，
-- 原文可能有两万字，直接在原文上建唯一索引太大）。

CREATE TABLE translate_history (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  source_text  TEXT NOT NULL,
  source_hash  TEXT NOT NULL,
  result_text  TEXT NOT NULL,
  from_lang    TEXT NOT NULL,
  to_lang      TEXT NOT NULL,
  provider     TEXT NOT NULL,
  origin       TEXT NOT NULL,              -- selection | input
  truncated    INTEGER NOT NULL DEFAULT 0, -- 原文太长，只存了前面一截
  favorite     INTEGER NOT NULL DEFAULT 0,
  created_at   INTEGER NOT NULL,
  updated_at   INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_tr_hist_dedupe ON translate_history(source_hash, to_lang, provider);
CREATE INDEX idx_tr_hist_updated ON translate_history(updated_at DESC, id DESC);
CREATE INDEX idx_tr_hist_fav ON translate_history(updated_at DESC) WHERE favorite = 1;

CREATE VIRTUAL TABLE translate_history_fts USING fts5(
  tokens,
  content = '',
  contentless_delete = 1,
  tokenize = 'unicode61 remove_diacritics 2'
);

-- 术语表：原词 → 固定译法。lang 是目标语言（空 = 翻成什么语言都用）；target 为空 = 保持原词不翻
CREATE TABLE translate_glossary (
  id             INTEGER PRIMARY KEY AUTOINCREMENT,
  source         TEXT NOT NULL,
  target         TEXT NOT NULL DEFAULT '',
  lang           TEXT NOT NULL DEFAULT '',
  case_sensitive INTEGER NOT NULL DEFAULT 0,
  enabled        INTEGER NOT NULL DEFAULT 1,
  created_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_glossary_term ON translate_glossary(source, lang);
