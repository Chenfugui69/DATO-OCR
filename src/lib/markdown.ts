// AI 回答的 Markdown 渲染。模型输出不可信，渲染结果一律过 DOMPurify。

import DOMPurify from 'dompurify';
import { marked } from 'marked';

marked.setOptions({ gfm: true, breaks: true });

/**
 * 回答里用不上、却能拿来捣乱的标签：表单控件能抢焦点 / 冒充按钮，map / area 能把整张图变成可点的链接区，
 * 音视频会自己出声，iframe / object / embed / base / link / meta 能嵌别的页面、改相对地址、跳走。
 */
const FORBID_TAGS = [
  'style', 'form', 'input', 'button', 'select', 'option', 'textarea', 'label', 'fieldset', 'map', 'area',
  'video', 'audio', 'source', 'track', 'picture', 'iframe', 'frame', 'frameset', 'object', 'embed',
  'base', 'link', 'meta', 'dialog', 'template', 'slot',
];

/**
 * style 能把一个元素铺满窗口盖住真按钮；class 能借用应用自己的样式（固定定位的浮层之类）达到同样效果——
 * 渲染出来的 Markdown 不靠 class（marked 只给代码块加 language-xx，样式表没用到）；usemap 配合 map 做点击热区；
 * id / name 会顶掉 window 上的同名全局（DOM clobbering）。
 */
const FORBID_ATTR = ['style', 'class', 'usemap', 'name', 'id'];

/** 链接、图片地址只认 http / https / mailto；图片的 data: 由 DOMPurify 另外放行（只限 img 这类标签） */
const ALLOWED_URI_REGEXP = /^(?:https?|mailto):/i;

export function renderMarkdown(source: string): string {
  const html = marked.parse(source, { async: false });
  return DOMPurify.sanitize(html, { USE_PROFILES: { html: true }, FORBID_TAGS, FORBID_ATTR, ALLOWED_URI_REGEXP });
}

/** 回答里的链接能不能交给系统浏览器打开：只认 http / https / mailto，别的（javascript:、file:、自定义协议）一律不开 */
export function isSafeLink(href: string): boolean {
  try {
    return ['http:', 'https:', 'mailto:'].includes(new URL(href).protocol);
  } catch {
    return false;
  }
}
