// 截图自动打码：从识字结果里找出敏感内容（手机号、邮箱、身份证号、银行卡号、IP、密钥、网址），算出要盖马赛克的矩形。
//
// 纯函数，不碰界面和引擎：输入识字出来的文字块（一行字 + 外接框，可能带逐字框），输出矩形。
// 原则是"宁可少打也别乱打"：每一类都要过格式校验（身份证校验位、银行卡 Luhn、IP 每段 0–255），
// 前后紧挨着数字 / 字母的不算（长串编号里凑巧的一段），前面写着"订单号""编号"这类的数字不当手机号 / 卡号。

import type { Rect } from '@/views/capture/geometry';

import type { PixelSource } from './pixels';

type TextKind = 'phone' | 'email' | 'idCard' | 'bankCard' | 'ipv4' | 'secret' | 'url';
export type RedactKind = TextKind | 'avatar' | 'nickname' | 'preview' | 'message';

/** 设置里的顺序，也是默认全开的那一份 */
export const REDACT_KINDS: RedactKind[] = ['avatar', 'nickname', 'preview', 'phone', 'email', 'idCard', 'bankCard', 'ipv4', 'secret', 'url', 'message'];

/** 识字出来的一块字：整行的外接框；有逐字框时 `chars[i]` 对应 `text` 的第 i 个 UTF-16 码元 */
export interface TextBlock {
  text: string;
  x: number;
  y: number;
  width: number;
  height: number;
  chars?: (Rect | null)[];
}

export interface SensitiveMatch {
  kind: TextKind;
  /** 在 text 里的范围（UTF-16 下标，左闭右开） */
  start: number;
  end: number;
  text: string;
}

export interface RedactRegion {
  kind: RedactKind;
  rect: Rect;
  text: string;
}

// ───────────────────────── 找敏感内容 ─────────────────────────

/** 全角的 ASCII（ＡＢＣ１２３＠）换成半角、全角空格换成普通空格：长度不变，下标还对得上原文 */
export function toHalfWidth(text: string): string {
  let out = '';
  for (let i = 0; i < text.length; i += 1) {
    const c = text.charCodeAt(i);
    if (c >= 0xff01 && c <= 0xff5e) out += String.fromCharCode(c - 0xfee0);
    else if (c === 0x3000) out += ' ';
    else out += text[i];
  }
  return out;
}

const isDigit = (c: string | undefined) => !!c && c >= '0' && c <= '9';
const isAlnum = (c: string | undefined) => !!c && /[0-9A-Za-z]/.test(c);
const digitsOf = (s: string) => s.replace(/\D/g, '');

/**
 * 数字串两头的边界：紧挨着数字、字母、下划线的不算；小数点 / 千分位后面跟数字的（金额、版本号）也不算；
 * 前面是货币符号的是金额
 */
function numericBoundary(text: string, start: number, end: number): boolean {
  const before = text[start - 1];
  const after = text[end];
  if (isAlnum(before) || before === '_' || isAlnum(after) || after === '_') return false;
  if ((before === '.' || before === ',') && isDigit(text[start - 2])) return false;
  if ((after === '.' || after === ',') && isDigit(text[end + 1])) return false;
  if (before && /[¥$￥€£]/.test(before)) return false;
  return true;
}

/**
 * 前面几个字里写着这些的数字是编号，不是手机号 / 卡号（订单号里凑巧是 1 开头的 11 位）。
 * 只看紧挨着前面那一小段：一行里前面隔得远的词不管
 */
// 英文词前面要有词边界（Android 结尾的 id 不算）；单独的 No. 不在里面：Phone No. 后面就是手机号
const NOT_PERSONAL =
  /(?:订单|单号|编号|流水|交易号|运单|快递|工号|学号|序列号|批次|版本|型号|代码|验证码|\b(?:order|serial|sn|invoice|ticket|tracking|ref|version|ver|build|id))\s*(?:号|number|num|no)?\.?\s*[:：#]?\s*$/i;

function labeledAsNumber(text: string, start: number): boolean {
  return NOT_PERSONAL.test(text.slice(Math.max(0, start - 12), start));
}

/** 身份证号：前 17 位加权求和对 11 取余，查表得校验位；出生日期要像样 */
export function validIdCard(id: string): boolean {
  if (!/^[1-9]\d{16}[\dXx]$/.test(id)) return false;
  const year = Number(id.slice(6, 10));
  const month = Number(id.slice(10, 12));
  const day = Number(id.slice(12, 14));
  if (year < 1900 || year > 2100 || month < 1 || month > 12 || day < 1) return false;
  const days = new Date(year, month, 0).getDate();
  if (day > days) return false;
  const weights = [7, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
  let sum = 0;
  for (let i = 0; i < 17; i += 1) sum += Number(id[i]) * weights[i]!;
  return '10X98765432'[sum % 11] === id[17]!.toUpperCase();
}

/** Luhn 校验（银行卡号最后一位） */
export function luhn(digits: string): boolean {
  if (!/^\d+$/.test(digits)) return false;
  let sum = 0;
  for (let i = 0; i < digits.length; i += 1) {
    let d = Number(digits[digits.length - 1 - i]);
    if (i % 2 === 1) {
      d *= 2;
      if (d > 9) d -= 9;
    }
    sum += d;
  }
  return sum % 10 === 0;
}

/**
 * 银行卡号的开头：Visa 4、万事达 51–55 / 2221–2720、美运 34 / 37、银联 62、JCB 35、大来 30 / 36 / 38、
 * Discover 6011 / 65、Maestro 50 / 56–69。0、1、7、8、9 开头的不是卡号（13 位毫秒时间戳都是 1 开头）
 */
function cardPrefix(d: string): boolean {
  if (d[0] === '4') return true;
  const two = Number(d.slice(0, 2));
  const four = Number(d.slice(0, 4));
  if (two >= 51 && two <= 55) return true;
  if (four >= 2221 && four <= 2720) return true;
  if ([34, 37, 62, 35, 30, 36, 38, 65, 50].includes(two)) return true;
  if (two >= 56 && two <= 69) return true;
  return false;
}

function validCard(digits: string): boolean {
  if (digits.length < 13 || digits.length > 19) return false;
  // 全是同一个数字（0000 0000 0000 0000）也能过 Luhn
  if (/^(\d)\1+$/.test(digits)) return false;
  return cardPrefix(digits) && luhn(digits);
}

function validIpv4(ip: string): boolean {
  const parts = ip.split('.');
  return parts.length === 4 && parts.every((p) => /^\d{1,3}$/.test(p) && Number(p) <= 255 && (p.length === 1 || p[0] !== '0'));
}

/** 一段字符里大写、小写、数字都有：像随机生成的串，不像单词或路径 */
function mixed(s: string): boolean {
  return /[A-Z]/.test(s) && /[a-z]/.test(s) && /\d/.test(s);
}

type Finder = (text: string) => SensitiveMatch[];

function scan(text: string, re: RegExp, kind: TextKind, accept: (m: RegExpExecArray, start: number, end: number) => [number, number] | null): SensitiveMatch[] {
  const out: SensitiveMatch[] = [];
  re.lastIndex = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    const start = m.index;
    const end = start + m[0].length;
    const got = accept(m, start, end);
    if (got) out.push({ kind, start: got[0], end: got[1], text: text.slice(got[0], got[1]) });
    // 不接受的从下一个字接着找（可能是更长串里的一段）
    re.lastIndex = got ? got[1] : start + 1;
  }
  return out;
}

const EMAIL = /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,24}/g;
const findEmail: Finder = (text) =>
  scan(text, EMAIL, 'email', (_m, start, end) => {
    // 用户名两头的点、连字符不算进去（"联系：.abc@x.com"）
    let s = start;
    while (s < end && /[._%+-]/.test(text[s]!)) s += 1;
    if (text[s] === '@') return null;
    // 顶级域名后面紧跟着数字（a@b.com123）：不是一个完整的地址
    if (isAlnum(text[end])) return null;
    return [s, end];
  });

// 没写协议或 www. 时，只认常见域名后缀。左边界避开邮箱，右边界避开文件名和未写完的域名。
// 路径、查询参数和片段一并遮住，解析完全在本地进行。
const LINK = /(?:^|[^\w.@-])((?:https?:\/\/(?:[a-z0-9-]+(?:\.[a-z0-9-]+)*|\[[\da-f:.]+\])|www\.(?:[a-z0-9-]+\.)+[a-z]{2,24}|(?:[a-z0-9-]+\.)+(?:com|cn|org|net|edu|gov|co|io|me|cc|ai|dev|info|xyz|hk|tw|jp|uk))(?::\d{1,5})?(?![\w@-]|\.[\w-])(?:[/?#][\w./~%?&=+#:@!$()*\u3400-\u9fff-]*)?)/gi;
const findUrl: Finder = (text) =>
  scan(text, LINK, 'url', (m, _start, end) => {
    const raw = m[1]!;
    const start = end - raw.length;
    // 句尾的标点和外层括号留给正文，链接自身的成对括号保留。
    const url = raw.replace(/[.!?]+$/, '');
    end = start + url.length;
    let extra = (url.match(/\)/g)?.length ?? 0) - (url.match(/\(/g)?.length ?? 0);
    while (extra-- > 0 && text[end - 1] === ')') end--;
    try {
      const host = new URL(/^https?:/i.test(url) ? url : 'https://' + url).hostname;
      if (host.split('.').some((part) => !part || part.startsWith('-') || part.endsWith('-'))) return null;
      return [start, end];
    } catch {
      return null;
    }
  });

// 中国大陆手机号：可带 +86 / 0086 / (+86) / "86 "，号段 13–19，可用空格或连字符分成 3-4-4
const CN_PHONE = /(?:(?:\+|00)86[- ]?|86[- ]|\(\+?86\)[- ]?)?1[3-9]\d[- ]?\d{4}[- ]?\d{4}/g;
// 国际格式：必须以 + 开头带国家码，连国家码一共 8–15 位数字（E.164 最长 15 位），可用空格、连字符、括号分段
const INTL_PHONE = /\+[1-9]\d{0,2}[- ]?(?:\(\d{1,4}\)[- ]?)?\d{1,4}(?:[- ]?\d{2,4}){1,4}/g;

const findPhone: Finder = (text) => {
  const cn = scan(text, CN_PHONE, 'phone', (m, start, end) => {
    // 分段时只认 3-4-4：13800 138000 这种分法不是手机号
    const body = m[0].replace(/^(?:\+|00)?86[- ]?|^\(\+?86\)[- ]?/, '');
    if (/[- ]/.test(body) && !/^\d{3}([- ])\d{4}\1\d{4}$/.test(body)) return null;
    if (!numericBoundary(text, start, end)) return null;
    // +86 前面也不能再是加号 / 数字
    if (text[start] !== '+' && text[start - 1] === '+') return null;
    if (labeledAsNumber(text, start)) return null;
    return [start, end];
  });
  const intl = scan(text, INTL_PHONE, 'phone', (m, start, end) => {
    const n = digitsOf(m[0]).length;
    if (n < 8 || n > 15) return null;
    if (!numericBoundary(text, start, end)) return null;
    // 时区（+08:00）、算式（+1234 + 5678）之类：后面紧跟冒号 / 运算符的不算
    if (/[:+=*/]/.test(text[end] ?? '')) return null;
    return [start, end];
  });
  return [...cn, ...intl];
};

const ID_CARD = /[1-9]\d{5} ?(?:18|19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01]) ?\d{3}[\dXx]/g;
const findIdCard: Finder = (text) =>
  scan(text, ID_CARD, 'idCard', (m, start, end) => {
    if (!numericBoundary(text, start, end)) return null;
    return validIdCard(m[0].replace(/ /g, '')) ? [start, end] : null;
  });

// 连着写的 13–19 位，或者按 4 位一组（最后一组 1–4 位）、美运 4-6-5 / 大来 4-6-4 分开写的
const CARD = /\d{4}(?:[- ]\d{4}){2,3}(?:[- ]\d{1,4})?|\d{4}[- ]\d{6}[- ]\d{4,5}|\d{13,19}/g;
const findBankCard: Finder = (text) =>
  scan(text, CARD, 'bankCard', (m, start, end) => {
    if (!numericBoundary(text, start, end)) return null;
    // 分组用的分隔符要一致（"6222 0212-3456 7890" 多半是两样东西挨在一起）
    const seps = new Set(m[0].replace(/\d/g, ''));
    if (seps.size > 1) return null;
    if (labeledAsNumber(text, start)) return null;
    return validCard(digitsOf(m[0])) ? [start, end] : null;
  });

const IPV4 = /\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5}|\/\d{1,2})?/g;
const findIpv4: Finder = (text) =>
  scan(text, IPV4, 'ipv4', (m, start, end) => {
    const ip = m[0].replace(/[:/]\d+$/, '');
    if (!validIpv4(ip)) return null;
    const before = text[start - 1];
    const after = text[end];
    // 1.2.3.4.5 这样更长的点分串、v1.2.3.4 这样的版本号都不是 IP
    if (isAlnum(before) || before === '.' || isAlnum(after)) return null;
    if (after === '.' && isDigit(text[end + 1])) return null;
    if (/(?:版本|\bversion|\bver\.?|\bv)\s*$/i.test(text.slice(Math.max(0, start - 10), start))) return null;
    return [start, end];
  });

// 常见服务的密钥 / 令牌前缀（OpenAI / Anthropic、GitHub、AWS、Slack、Google、GitLab、Stripe），以及 JWT
const SECRET_PREFIXED =
  /(?:sk-(?:proj-|ant-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16}|xox[abposr]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|glpat-[A-Za-z0-9_-]{20,}|[rs]k_(?:live|test)_[A-Za-z0-9]{16,}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})/g;
// 没有前缀的长串：32 位以上的十六进制（要有字母也有数字），或 32 位以上的 base64（大小写和数字都有）
const SECRET_LONG = /[A-Za-z0-9+/_-]{32,}={0,2}/g;

/**
 * 同一类字符（大写 / 小写 / 数字 / 符号）连着出现的平均长度：随机串一两个字就换一类，
 * 驼峰的长标识符（AbstractSingletonProxyFactoryBean2023）一个词就是好几个小写连着
 */
function meanRun(s: string): number {
  const cls = (c: string) => (c >= 'A' && c <= 'Z' ? 0 : c >= 'a' && c <= 'z' ? 1 : c >= '0' && c <= '9' ? 2 : 3);
  let runs = 1;
  for (let i = 1; i < s.length; i += 1) if (cls(s[i]!) !== cls(s[i - 1]!)) runs += 1;
  return s.length / runs;
}

const findSecret: Finder = (text) => {
  // 前缀后面要有数字：sk-learn-is-a-library 这种普通词不算
  const prefixed = scan(text, SECRET_PREFIXED, 'secret', (m, start, end) => (isAlnum(text[start - 1]) || !/\d/.test(m[0]) ? null : [start, end]));
  const long = scan(text, SECRET_LONG, 'secret', (m, start, end) => {
    if (isAlnum(text[start - 1]) || isAlnum(text[end])) return null;
    const s = m[0].replace(/=+$/, '');
    const hex = /^[0-9a-fA-F]+$/.test(s) && /[a-fA-F]/.test(s) && /\d/.test(s);
    // 路径、带连字符的长单词、驼峰标识符：大小写数字不会都有，或者一类字连着一长串
    const b64 = mixed(s) && (s.match(/\d/g)?.length ?? 0) >= 2 && meanRun(s) <= 2.5;
    return hex || b64 ? [start, end] : null;
  });
  return [...prefixed, ...long];
};

const FINDERS: Record<TextKind, Finder> = {
  email: findEmail,
  url: findUrl,
  secret: findSecret,
  idCard: findIdCard,
  bankCard: findBankCard,
  phone: findPhone,
  ipv4: findIpv4,
};

/** 重叠时谁优先（同样长时）：邮箱里的数字不单独算手机号，身份证号不当银行卡号 */
const PRIORITY: TextKind[] = ['email', 'url', 'secret', 'idCard', 'bankCard', 'phone', 'ipv4'];

/** 一行字里的敏感内容，按位置排好，互不重叠（重叠的留长的，一样长按 PRIORITY） */
export function findSensitive(text: string, kinds: readonly RedactKind[] = REDACT_KINDS): SensitiveMatch[] {
  const norm = toHalfWidth(text);
  const all: SensitiveMatch[] = [];
  for (const kind of PRIORITY) if (kinds.includes(kind)) all.push(...FINDERS[kind](norm));
  all.sort((a, b) => b.end - b.start - (a.end - a.start) || PRIORITY.indexOf(a.kind) - PRIORITY.indexOf(b.kind) || a.start - b.start);
  const kept: SensitiveMatch[] = [];
  for (const m of all) if (!kept.some((k) => m.start < k.end && k.start < m.end)) kept.push(m);
  // 返回原文里的那一段（全角的还是全角）
  return kept.sort((a, b) => a.start - b.start).map((m) => ({ ...m, text: text.slice(m.start, m.end) }));
}

// ───────────────────────── 算位置 ─────────────────────────

/**
 * 一个字大约占多宽（以字高为 1）：中文、全角符号一个字宽，数字和多数字母半个多一点，i l . , 这类窄字更窄，
 * m w 和大写字母宽一些。只是估个比例，用来在整行的框里切出命中的那一段
 */
export function charWeight(ch: string): number {
  const c = ch.charCodeAt(0);
  // 代理对的两半（emoji 之类）各算半个，合起来一个字宽
  if (c >= 0xd800 && c <= 0xdfff) return 0.5;
  if (c >= 0x2e80 || (c >= 0x1100 && c <= 0x11ff)) return c >= 0xff61 && c <= 0xffdc ? 0.55 : 1;
  if (ch === ' ') return 0.3;
  // 数字不算窄字：常见界面字体（苹方、SF、微软雅黑、Segoe UI）的数字默认等宽，把 1 当窄字会把号码的起点估靠右，
  // 以 1 开头的手机号左边漏出半个 1
  if (/[il.,:;'|!`]/.test(ch)) return 0.3;
  if (/[fjrtI()[\]{}\-/\\]/.test(ch)) return 0.4;
  if (/[mwMW@%]/.test(ch)) return 0.85;
  if (/[A-Z]/.test(ch)) return 0.65;
  return 0.56;
}

export interface RectOptions {
  /** 用于校正只有整行外框的行内网址。 */
  pixels?: Pick<PixelSource, 'pixels' | 'width' | 'height'> | null;
  /** 左右各往外扩多少（以行高为单位），默认 0.4：横向位置是按字宽估的，中英混排时能差出半个数字，多盖一点 */
  padX?: number;
  /** 上下各往外扩多少（以行高为单位），默认 0.1 */
  padY?: number;
  /** 至少扩多少像素 */
  minPad?: number;
}

/**
 * RapidOCR 会把链接两旁的空格吃掉。按整行字宽估算再外扩会挡住相邻正文。
 * 只认字形之间足够宽、两边确实有字的竖向留白。找不到时保留原保护范围。
 */
function inlineUrlRect(b: TextBlock, m: SensitiveMatch, opts: RectOptions, fallback: Rect): Rect {
  const src = opts.pixels;
  if (!src || b.chars?.length || b.height < 10 || b.height > 256 || (!m.start && m.end === b.text.length)) return fallback;
  const estimated = matchRect(b, m.start, m.end, { minPad: 0, padX: 0, padY: 0 });
  const y = Math.max(0, Math.floor(b.y)), height = Math.min(src.height, Math.ceil(b.y + b.height)) - y;
  if (height < 10) return fallback;
  const snap = (edge: number, left: boolean, original: number) => {
    const radius = Math.ceil(height * 0.52);
    const x = Math.max(0, Math.floor(edge) - radius);
    const width = Math.min(src.width, Math.ceil(edge) + radius) - x;
    if (width < 5) return original;
    const data = src.pixels({ x, y, width, height });
    let firstInk = -1, best = 0, result = original;
    for (let col = 0; col < width; col++) {
      let lo = 255, hi = 0;
      for (let row = 0; row < height; row++) {
        const p = data[row * width + col]!;
        const lum = ((p & 255) + 2 * ((p >>> 8) & 255) + ((p >>> 16) & 255)) / 4;
        lo = Math.min(lo, lum);
        hi = Math.max(hi, lum);
      }
      if (hi - lo < 28) continue;
      const gap = col - firstInk - 1;
      const middle = x + col - gap / 2;
      if (firstInk >= 0 && gap >= Math.max(3, height * 0.17) && gap > best && Math.abs(middle - edge) <= height * 0.28) {
        // 遮到空隙靠正文一侧，给链接首尾保留抗锯齿余量。
        result = left ? x + firstInk + 2 : x + col - 1;
        best = gap;
      }
      firstInk = col;
    }
    return result;
  };
  try {
    const left = m.start ? snap(estimated.x, true, fallback.x) : fallback.x;
    const right = m.end < b.text.length
      ? snap(estimated.x + estimated.width, false, fallback.x + fallback.width)
      : fallback.x + fallback.width;
    if (right - left < estimated.width * 0.94) return fallback;
    return { ...fallback, x: left, width: right - left };
  } catch {
    return fallback;
  }
}

/** 命中的那一段在框里的位置：有逐字框用逐字框，没有就按字宽比例估 */
export function matchRect(block: TextBlock, start: number, end: number, opts: RectOptions = {}): Rect {
  const h = block.height;
  const padX = Math.max(opts.minPad ?? 2, h * (opts.padX ?? 0.4));
  const padY = Math.max(opts.minPad ?? 2, h * (opts.padY ?? 0.1));
  const boxes = block.chars?.slice(start, end).filter((r): r is Rect => !!r && r.width >= 0 && r.height >= 0);
  if (block.chars && boxes && boxes.length) {
    const x0 = Math.min(...boxes.map((r) => r.x));
    const y0 = Math.min(...boxes.map((r) => r.y));
    const x1 = Math.max(...boxes.map((r) => r.x + r.width));
    const y1 = Math.max(...boxes.map((r) => r.y + r.height));
    const p = Math.max(opts.minPad ?? 2, (y1 - y0) * 0.12);
    return { x: x0 - p, y: y0 - p, width: x1 - x0 + p * 2, height: y1 - y0 + p * 2 };
  }
  const weights = Array.from({ length: block.text.length }, (_, i) => charWeight(block.text[i]!));
  const total = weights.reduce((s, w) => s + w, 0) || 1;
  const before = weights.slice(0, start).reduce((s, w) => s + w, 0);
  const inside = weights.slice(start, end).reduce((s, w) => s + w, 0);
  // 链接或密钥再长也保留旁边的正文。只在行首或行尾剩余空白、标点时贴边。
  const whole = inside / total > 0.85 && !/[\p{L}\p{N}]/u.test(block.text.slice(0, start) + block.text.slice(end));
  const x0 = whole ? block.x : block.x + (block.width * before) / total;
  const x1 = whole ? block.x + block.width : block.x + (block.width * (before + inside)) / total;
  const left = Math.max(block.x - padX, x0 - padX);
  const right = Math.min(block.x + block.width + padX, x1 + padX);
  return { x: left, y: block.y - padY, width: right - left, height: h + padY * 2 };
}

/** 把矩形裁到 `clip` 里（选区外的不要），裁没了返回 null */
function clipRect(r: Rect, clip: Rect | null | undefined): Rect | null {
  if (!clip) return r;
  const x = Math.max(r.x, clip.x);
  const y = Math.max(r.y, clip.y);
  const right = Math.min(r.x + r.width, clip.x + clip.width);
  const bottom = Math.min(r.y + r.height, clip.y + clip.height);
  return right - x >= 1 && bottom - y >= 1 ? { x, y, width: right - x, height: bottom - y } : null;
}

/** 识字结果 → 要打码的矩形（整数像素、裁在 `clip` 里） */
export function redactRegions(blocks: readonly TextBlock[], kinds: readonly RedactKind[] = REDACT_KINDS, opts: RectOptions & { clip?: Rect | null } = {}): RedactRegion[] {
  const out: RedactRegion[] = [];
  for (const b of blocks) {
    if (!b.text || b.width <= 0 || b.height <= 0) continue;
    for (const m of findSensitive(b.text, kinds)) {
      const box = matchRect(b, m.start, m.end, opts);
      const r = clipRect(m.kind === 'url' ? inlineUrlRect(b, m, opts, box) : box, opts.clip);
      if (!r) continue;
      const x = Math.floor(r.x);
      const y = Math.floor(r.y);
      out.push({ kind: m.kind, text: m.text, rect: { x, y, width: Math.ceil(r.x + r.width) - x, height: Math.ceil(r.y + r.height) - y } });
    }
  }
  return out;
}

/** 设置里存的类别（字符串）→ 认识的那几类；没给就是全开 */
export function redactKindsOf(list: readonly string[] | null | undefined): RedactKind[] {
  if (!list) return [...REDACT_KINDS];
  const legacy = list.includes('chat');
  return REDACT_KINDS.filter((k) => list.includes(k) || (legacy && (k === 'avatar' || k === 'nickname' || k === 'preview' || k === 'message')));
}
