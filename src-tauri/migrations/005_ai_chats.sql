-- ════════════════════════ AI 对话历史 ════════════════════════
-- 一段对话一行。id 由页面生成（uuid）：同一段对话每答完一轮就整段重存一次，
-- 页面在第一次保存前就要知道 id，免得两次保存赶在一起时存成两段。
CREATE TABLE ai_chats (
  id            TEXT PRIMARY KEY,
  title         TEXT NOT NULL,
  -- 最后一次提问用的模型 `服务商id/模型名`；载入后接着用它
  model         TEXT,
  -- 在哪里聊的：window（独立窗口）| selection（划词面板）| ocr（识字窗口）
  source        TEXT NOT NULL,
  -- 打开对话时带进来的内容（选中的字 / 识字结果 / 截图），JSON；图片已存成 ai/ 下的文件
  context       TEXT,
  message_count INTEGER NOT NULL DEFAULT 0,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX idx_ai_chats_updated ON ai_chats(updated_at DESC);

CREATE TABLE ai_messages (
  chat_id    TEXT NOT NULL REFERENCES ai_chats(id) ON DELETE CASCADE,
  seq        INTEGER NOT NULL,
  -- user | assistant
  role       TEXT NOT NULL,
  -- 界面上显示的正文
  content    TEXT NOT NULL,
  -- 实际发给模型的正文（第一条提问拼上了带进来的内容）；空 = 和 content 一样
  sent       TEXT,
  -- 模型的思考过程
  reasoning  TEXT,
  -- 这一条带的图，JSON（[{kind:'file', path:'ai/…'}]）
  images     TEXT,
  -- 回答用的模型（显示用的"服务商 · 模型"）
  model      TEXT,
  -- 回答到一半出的错
  error      TEXT,
  -- 快捷提问的模板（重新生成时要用）
  template   TEXT,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (chat_id, seq)
);
