-- 剪贴板：密码管理器"隐藏"内容 + 常用片段。只加列（都带默认值），已有记录照旧是普通历史。
--
-- concealed：复制时应用打了"别记录"标记（1Password、钥匙串、KeePass…），设置是"隐藏保护"时照样记下，
-- 但打码显示、不同步、不给 MCP / 智能推荐、不进全文索引，过一阵自动删掉（见 clipboard::sweep_concealed）。
ALTER TABLE clipboard_items ADD COLUMN concealed INTEGER NOT NULL DEFAULT 0;
-- snippet：常用片段（用户自己建、或从历史"存为片段"复制出来的一份文字）。不出现在历史列表里，
-- 不参与去重冒泡，保留天数 / 条数 / 存储清理都不动它。snippet_title 是显示的标题，snippet_order 是用户排的顺序。
ALTER TABLE clipboard_items ADD COLUMN snippet INTEGER NOT NULL DEFAULT 0;
ALTER TABLE clipboard_items ADD COLUMN snippet_title TEXT;
ALTER TABLE clipboard_items ADD COLUMN snippet_order INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_clip_snippet   ON clipboard_items(snippet_order, id) WHERE snippet = 1;
CREATE INDEX idx_clip_concealed ON clipboard_items(last_used_at) WHERE concealed = 1;
