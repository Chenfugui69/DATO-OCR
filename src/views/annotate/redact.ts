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

/**
 * 识字出来的一块字：整行的外接框。有逐字框时 `chars[i]` 对应 `text` 的第 i 个 UTF-16 码元；
 * macOS 只给字母、数字，一段连着的几个字共用一个框，汉字和标点是 null
 */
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
 * 数字串两头的边界：紧挨着数字、字母、下划线的不算；小数点后面跟数字的（金额、版本号）也不算；
 * 前面是货币符号的是金额。逗号不管：要找的号码都有十几位，不会是千分位里的一段，「两个号码，」和 CSV 却到处都是
 */
function numericBoundary(text: string, start: number, end: number): boolean {
  const before = text[start - 1];
  const after = text[end];
  if (isAlnum(before) || before === '_' || isAlnum(after) || after === '_') return false;
  if (before === '.' && isDigit(text[start - 2])) return false;
  if (after === '.' && isDigit(text[end + 1])) return false;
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

/** 前面明说了是卡号的：识字把几个 1 认成 7，校验位就对不上了，可这一串还是要盖 */
const CARD_LABEL = /(?:卡号|卡號|银行卡|銀行卡|信用卡|储蓄卡|card\s*(?:no|number|num)?\.?)\s*[:：]?\s*$/i;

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
  // 没有 @ 的长串，从每个字起都要扫到头才知道不是，先看一眼
  !text.includes('@') ? [] : scan(text, EMAIL, 'email', (_m, start, end) => {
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
    // 分段时只认 3-4-4：13800 138000 这种分法不是手机号。识字常吃掉其中一个空格（138 22219140），少一处也算
    const body = m[0].replace(/^(?:\+|00)?86[- ]?|^\(\+?86\)[- ]?/, '');
    if (new Set(body.replace(/\d/g, '')).size > 1 || !/^\d{3}[- ]?\d{4}[- ]?\d{4}$/.test(body)) return null;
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

const saysCard = (text: string, start: number) => CARD_LABEL.test(text.slice(Math.max(0, start - 16), start));

/**
 * 一排四位数的表格（销量、库存、时刻表）：每四个都单独试一次，总有凑巧过校验的。同一种分隔符连着六组以上、
 * 前面又没写「卡号」的，只有从头起每四组都过校验才算卡号。`start`：试出来的卡号从哪开始
 */
function amongColumns(text: string, start: number, sep: string): boolean {
  if (saysCard(text, start)) return false;
  const before = text.slice(0, start).match(new RegExp(`(?:^|\\D)((?:\\d{4}${sep}?)*)$`))?.[1] ?? '';
  const after = text.slice(start).match(new RegExp(`^\\d{4}(?:${sep}?\\d{4})*(?!\\d)`))?.[0] ?? '';
  // 前面是「138 」：头两组是手机号的后两截
  const phone = /(?:^|\D)1[3-9]\d[- ]$/.test(text.slice(0, start - before.length)) ? 8 : 0;
  const digits = digitsOf(before + after).slice(phone), at = digitsOf(before).length - phone;
  if (digits.length <= 20) return false;
  if (at % 16) return true;
  for (let i = 0; i + 16 <= digits.length; i += 16) if (!validCard(digits.slice(i, i + 16))) return true;
  return false;
}

// 连着写的 13–19 位；4 位一组，正好四组的、最后还有一组 1–4 位的；美运 4-6-5 / 大来 4-6-4 分开写的。
// 每种写法各找一遍，重叠的后面会并起来：卡号后面常跟着有效期、安全码、金额、手机号，混在一起找会被它们带偏
const CARDS = [/\d{13,19}(?!\d)/g, /\d{4}(?:[- ]?\d{4}){3}/g, /\d{4}(?:[- ]?\d{4}){2,3}(?:[- ]?\d{1,4})?/g, /\d{4}[- ]\d{6}[- ]\d{4,5}/g];
// 识字会吃掉卡号后面的空格，和日期、有效期、金额连成一串：…11112026-12-26、…111112/28、…4444200元
const CARD_GLUED = /\d{14,26}(?=[-/.年]| ?元)/g;
const AFTER_CARD = /^(?:20\d{2}[-/.年](?:0?[1-9]|1[0-2])(?!\d)|(?:0[1-9]|1[0-2])\/\d{2}(?!\d)|[1-9]\d{0,6}(?:\.\d{1,2})? ?元)/;
const findGluedCard: Finder = (text) =>
  scan(text, CARD_GLUED, 'bankCard', (m, start, end) => {
    if (!numericBoundary(text.slice(0, end), start, end) || labeledAsNumber(text, start)) return null;
    const length = [16, 19, 18, 17, 15, 14, 13].find((n) => validCard(m[0].slice(0, n)) && m[0].length > n && AFTER_CARD.test(text.slice(start + n)));
    return length ? [start, start + length] : null;
  });

const findBankCard: Finder = (text) => [
  ...findGluedCard(text),
  ...CARDS.flatMap((re) => scan(text, re, 'bankCard', (m, start, end) => {
    if (!numericBoundary(text, start, end)) return null;
    // 分组用的分隔符要一致（"6222 0212-3456 7890" 多半是两样东西挨在一起）
    const seps = m[0].replace(/\d/g, '');
    if (new Set(seps).size > 1) return null;
    // 识字会吃掉一个空格（6222 0282 48604621）。少了两个以上的多半是挨着的两列数字，不是一张卡
    if (seps && !/^\d{4}[- ]\d{6}[- ]\d{4,5}$/.test(m[0]) && seps.length < Math.ceil(digitsOf(m[0]).length / 4) - 2) return null;
    if (labeledAsNumber(text, start)) return null;
    const digits = digitsOf(m[0]);
    const said = digits.length >= 15 && digits.length <= 19 && !/^(\d)\1+$/.test(digits) && saysCard(text, start);
    return said || (validCard(digits) && !(seps && amongColumns(text, start, seps[0]!))) ? [start, end] : null;
  })),
];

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
// 前缀按原样大小写认；只有 sk- 例外，识字常把打头的 s 认成大写
const SECRET_PREFIXED =
  /(?:[Ss][Kk]-(?:proj-|ant-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16}|xox[abposr]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|glpat-[A-Za-z0-9_-]{20,}|[rs]k_(?:live|test)_[A-Za-z0-9]{16,}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})/g;
/** 密钥开头长什么样：折行时第一截可能还不够长，只看开头 */
const SECRET_START = /(?:[Ss][Kk]-|gh[pousr]_|github_pat_|AKIA|ASIA|xox[abposr]-|AIza|glpat-|[rs]k_(?:live|test)_|eyJ)/;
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
  // 前缀后面要有数字：sk-learn-is-a-library 这种普通词不算。全大写的 SK- 也常是货号，后面大小写、数字都有才算
  const prefixed = scan(text, SECRET_PREFIXED, 'secret', (m, start, end) => (isAlnum(text[start - 1]) || !/\d/.test(m[0]) || (m[0].startsWith('SK') && !mixed(m[0].slice(3))) ? null : [start, end]));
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

/** 范围一样时谁优先：邮箱里的数字不单独算手机号，身份证号不当银行卡号 */
const PRIORITY: TextKind[] = ['email', 'url', 'secret', 'idCard', 'bankCard', 'phone', 'ipv4'];

/** 每一类各找各的，可能重叠；范围一样的按 PRIORITY 排 */
function matches(text: string, kinds: readonly RedactKind[]): SensitiveMatch[] {
  const norm = toHalfWidth(text);
  return PRIORITY.filter((kind) => kinds.includes(kind)).flatMap((kind) => FINDERS[kind](norm));
}

/** 一行字里的敏感内容，按位置排好，互不重叠（见 mergeSpans） */
export function findSensitive(text: string, kinds: readonly RedactKind[] = REDACT_KINDS): SensitiveMatch[] {
  // 返回原文里的那一段（全角的还是全角）
  return mergeSpans(matches(text, kinds)).map((m) => ({ ...m, text: text.slice(m.start, m.end) }));
}

/**
 * 重叠的几段并成一段，听长的那段的类别。同一个地方只盖一层，谁也不会因为和别人沾一点边就被丢掉：
 * 「卡号 6222 0212 3456 7890 138 0013 8000」里，中间的 138 两边都算得上
 */
function mergeSpans(list: readonly { kind: TextKind; start: number; end: number }[]) {
  const out: { kind: TextKind; start: number; end: number }[] = [];
  for (const { kind, start, end } of [...list].sort((a, b) => a.start - b.start || b.end - a.end)) {
    const last = out.at(-1);
    if (!last || start >= last.end) {
      out.push({ kind, start, end });
      continue;
    }
    if (end - start > last.end - last.start) last.kind = kind;
    last.end = Math.max(last.end, end);
  }
  return out;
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

/** 首尾没有框的字（网址末尾的斜杠、密钥开头的横线）按字宽往外补：只取有框的那几个会露出半个符号 */
function boxedRange(block: TextBlock, start: number, end: number, pad: number): Rect | null {
  const has = (i: number) => {
    const r = block.chars?.[i];
    return r && r.width >= 0 && r.height >= 0 ? r : null;
  };
  let first = start, last = end - 1;
  while (first < end && !has(first)) first++;
  while (last > first && !has(last)) last--;
  if (first >= end) return null;
  let x0 = Infinity, y0 = block.y, x1 = -Infinity, y1 = block.y + block.height;
  for (let i = first; i <= last; i++) {
    const r = has(i);
    if (!r) continue;
    x0 = Math.min(x0, r.x);
    y0 = Math.min(y0, r.y);
    x1 = Math.max(x1, r.x + r.width);
    y1 = Math.max(y1, r.y + r.height);
  }
  const missing = (a: number, b: number) => Array.from(block.text.slice(a, b)).reduce((sum, ch) => sum + charWeight(ch), 0) * block.height;
  x0 = Math.max(Math.min(x0, block.x), x0 - missing(start, first));
  x1 = Math.min(Math.max(x1, block.x + block.width), x1 + missing(last + 1, end));
  const p = Math.max(pad, (y1 - y0) * 0.12);
  return { x: x0 - p, y: y0 - p, width: x1 - x0 + p * 2, height: y1 - y0 + p * 2 };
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
  const boxed = boxedRange(block, start, end, opts.minPad ?? 2);
  if (boxed) return boxed;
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

// 网址、密钥、邮箱里会出现的字：接缝两头都得是它们，才可能是一样东西被断成两截
const TOKEN = /[\w./~%?&=+#:@-]/;
/** 最多接几行：一个长令牌在窄气泡里能折成四五行 */
const MAX_JOIN = 6;
const NUMBERS: RedactKind[] = ['phone', 'idCard', 'bankCard', 'ipv4'];

interface Piece {
  block: TextBlock;
  /** 这一块在拼好的整段里从哪开始，前面去掉了几个空格，一共多少个字 */
  from: number;
  skip: number;
  length: number;
  /** 和上一块是左右并排（识字把一行认成了两块），不是折行 */
  beside: boolean;
}

/** `b` 可能是 `a` 的后半截：右边紧挨着的一块，或者上一行写满了、左边对齐的下一行 */
function follows(a: TextBlock, b: TextBlock): 'beside' | 'below' | null {
  const low = Math.min(a.height, b.height), high = Math.max(a.height, b.height);
  // 全是小写字母的一行，识字给的框只有别的行一半高
  if (low <= 0 || high > low * 2.6) return null;
  if (!TOKEN.test(a.text.trimEnd().at(-1) ?? '') || !TOKEN.test(b.text.trimStart()[0] ?? '')) return null;
  // 又是一条网址打头：一列网址，各算各的
  if (/^\s*(?:https?:\/\/|www\.)/i.test(b.text)) return null;
  const dy = b.y + b.height / 2 - a.y - a.height / 2;
  const gap = b.x - a.x - a.width;
  if (Math.abs(dy) < low * 0.5) return gap > -low * 0.5 && gap < low ? 'beside' : null;
  if (dy <= high * 0.55 || dy >= high * 2 || Math.abs(a.x - b.x) >= high * 0.8) return null;
  return a.x + a.width >= b.x + b.width - high * 1.5 ? 'below' : null;
}

/** 「名字=值」「名字: 值」打头。base64 末尾补的等号后面什么都没有，不算 */
const ASSIGNMENT = /^\s*(?:[A-Z][A-Z0-9_]*|[A-Za-z]+(?:[_.-][A-Za-z]+)*)\s*(?:=(?!=|\s*$)|:)/;

/** 上一行已经是完整的一条（`sofar`），下一行又另起了别的，不是它的后半截 */
function startsAnew(kind: TextKind, sofar: string, line: string): boolean {
  if (!FINDERS[kind](toHalfWidth(sofar)).some((m) => m.start === 0 && m.end === sofar.length)) return false;
  // 另一句英文：第一个词后面还跟着词
  if (/^\s*[A-Za-z]+[,.;:!?]?\s+[A-Za-z]/.test(line)) return true;
  // 停在连接的符号上，明摆着没写完
  if (/[-/_.?&=%+#]$/.test(sofar)) return false;
  // 编号、日期打头
  if (/^\s*(?:\d{1,2}[.)]\s|\d{4}[-/.]\d{1,2}[-/.]\d{1,2}(?!\d))/.test(line)) return true;
  // 网址的参数也写成「名字=值」，问号后面的不算
  if (ASSIGNMENT.test(line) && !(kind === 'url' && sofar.includes('?'))) return true;
  // 整行就一个普通单词。网址里小写的单词很常见，只看大写开头的
  return (kind === 'url' ? /^\s*[A-Z](?:[a-z]{4,}|[A-Z]{4,})\s*$/ : /^\s*(?:[A-Z]?[a-z]{4,}|[A-Z]{5,})\s*$/).test(line);
}

/**
 * 断开的一段从头数起，几块能信：有明确开头的（网址的 https://、密钥的前缀、第一截里就有 @ 的邮箱）在哪都行，
 * 到另起一样东西的那一行为止；纯数字、没有开头的长串只在同一个气泡里才接——表格里上下两行 8 位数字接起来
 * 就能凑出一个卡号，日志里两行十六进制接起来就像密钥
 */
function trusted(kind: TextKind, text: string, start: number, pieces: Piece[], bubbles: readonly Rect[]): number {
  const inside = (r: Rect, b: TextBlock) => b.x + b.width / 2 >= r.x && b.x + b.width / 2 < r.x + r.width && b.y + b.height / 2 >= r.y && b.y + b.height / 2 < r.y + r.height;
  const until = (stop: (p: Piece) => boolean) => {
    const i = pieces.findIndex(stop);
    return i < 0 ? pieces.length : i;
  };
  const together = Math.max(0, ...bubbles.map((r) => until((p) => !inside(r, p.block))));
  const head = text.slice(start, pieces[0]!.length);
  const clear = kind === 'url' ? /^(?:https?:\/\/|www\.)/i.test(head) : kind === 'email' ? head.includes('@') : kind === 'secret' && new RegExp('^' + SECRET_START.source).test(head);
  return Math.max(together, until((p) => p.from > 0 && !p.beside && (!clear || startsAnew(kind, text.slice(start, p.from), p.block.text))));
}

/** 折成几行、认成左右两块的号码和网址：接起来再找一遍，只收跨过接缝的。每一块各出一个矩形 */
function joinedMatches(blocks: readonly TextBlock[], kinds: readonly RedactKind[], bubbles: readonly Rect[]) {
  const out: { kind: TextKind; parts: { block: TextBlock; start: number; end: number }[] }[] = [];
  const sorted = blocks.filter((b) => b.text.trim() && b.width > 0 && b.height > 0).sort((a, b) => a.y - b.y);
  const next = sorted.map((a, i) => {
    let below: TextBlock | null = null, beside: TextBlock | null = null;
    // 并排的一块可能略高一点点，从前面几块开始看
    for (let j = Math.max(0, i - 8); j < sorted.length; j++) {
      const b = sorted[j]!;
      if (b.y > a.y + a.height * 5.2) break;
      if (b === a) continue;
      const kind = follows(a, b);
      if (kind === 'beside' && (!beside || b.x < beside.x)) beside = b;
      if (kind === 'below' && (!below || b.y < below.y)) below = b;
    }
    return { below, beside };
  });
  const index = new Map(sorted.map((b, i) => [b, i]));
  const before = new Map(sorted.flatMap((b, i) => (next[i]!.beside ? [[next[i]!.beside!, b] as const] : [])));
  /** 和 `first` 左右挨着的一整排接起来，以及 `first` 从哪开始：一格一块的表格要看整排才知道是不是一列列数字 */
  const wholeRow = (first: TextBlock) => {
    const row = [first];
    for (let b = before.get(first); b && !row.includes(b); b = before.get(b)) row.unshift(b);
    for (let b = next[index.get(first)!]!.beside; b && !row.includes(b); b = next[index.get(b)!]!.beside) row.push(b);
    return { text: row.map((b) => b.text.trim()).join(' '), at: row.slice(0, row.indexOf(first)).reduce((n, b) => n + b.text.trim().length + 1, 0) };
  };
  // 整行都在一段中间的，从它开头接出来的还是同一样东西，不用再找
  const middle = new Set<TextBlock>();
  // 接满了还没完的：最后那一行 → 这样东西的头两截（令牌的第一个点常在第二行）。后面几行拿它打头接着认
  const unfinished = new Map<TextBlock, Piece[]>();
  for (const first of sorted) {
    if (middle.has(first)) continue;
    let text = '';
    const pieces: Piece[] = [];
    const add = (block: TextBlock, beside: boolean, start = block.text.length - block.text.trimStart().length) => {
      const body = block.text.slice(start).trimEnd();
      pieces.push({ block, from: text.length, skip: start, length: body.length, beside });
      text += body;
    };
    for (const p of unfinished.get(first) ?? []) add(p.block, p.beside, p.skip);
    add(first, false);
    for (let at = first; pieces.length < MAX_JOIN;) {
      const { beside, below } = next[index.get(at)!]!;
      const b = beside ?? below;
      if (!b || pieces.some((p) => p.block === b)) break;
      // 并排的两块之间真有一个空格那么宽就补上：「4111 1111」「1111 1111」接起来还是四位一组
      if (beside && b.x - at.x - at.width > at.height * 0.25) text += ' ';
      add(b, !!beside);
      at = b;
    }
    if (pieces.length < 2) continue;
    const seam = pieces[0]!.length;
    const search = (count: number, only: readonly RedactKind[]) => {
      const last = pieces[count - 1]!;
      for (const m of matches(text.slice(0, last.from + last.length), only)) {
        // 从第一块里开始、跨过接缝的才算新的；从后面几块开始的，轮到那一块当头时再说
        if (m.start >= seam || m.end <= pieces[1]!.from) continue;
        const used = pieces.filter((p) => p.from < m.end);
        if (m.kind === 'bankCard' && used.every((p) => p === pieces[0] || p.beside)) {
          const row = wholeRow(first);
          if (amongColumns(toHalfWidth(row.text), row.at + m.start, m.text.match(/[- ]/)?.[0] ?? ' ')) continue;
        }
        const sure = trusted(m.kind, text, m.start, used, bubbles);
        if (sure < used.length) {
          // 前两行是一个密钥，第三行是另一句话：丢掉第三行再认一遍，不能整段都不要
          if (sure > 1) search(sure, [m.kind]);
          continue;
        }
        for (const p of used.slice(1, -1)) middle.add(p.block);
        if (used.length === MAX_JOIN && m.end === text.length) unfinished.set(used.at(-1)!.block, [{ ...pieces[0]!, skip: pieces[0]!.skip + m.start }, pieces[1]!]);
        out.push({
          kind: m.kind,
          parts: used.map((p) => ({ block: p.block, start: p.skip + Math.max(0, m.start - p.from), end: p.skip + Math.min(p.length, m.end - p.from) })),
        });
      }
    };
    search(pieces.length, kinds);
    // 号码长度是定死的，接过头就认不出了：「138」「0013」「8000」三块后面又接上了下一行的「8000」。短一点的也各找一遍
    const numbers = kinds.filter((k) => NUMBERS.includes(k));
    for (let count = 2; count < pieces.length; count++) search(count, numbers);
  }
  return out;
}

/** 识字结果 → 要打码的矩形（整数像素、裁在 `clip` 里）。`bubbles`：已经找到的聊天气泡，判断折行用 */
export function redactRegions(blocks: readonly TextBlock[], kinds: readonly RedactKind[] = REDACT_KINDS, opts: RectOptions & { clip?: Rect | null; bubbles?: readonly Rect[] } = {}): RedactRegion[] {
  const out: RedactRegion[] = [];
  const joined = new Map<TextBlock, { kind: TextKind; start: number; end: number }[]>();
  for (const { kind, parts } of joinedMatches(blocks, kinds, opts.bubbles ?? [])) {
    for (const p of parts) joined.set(p.block, [...(joined.get(p.block) ?? []), { kind, start: p.start, end: p.end }]);
  }
  for (const b of blocks) {
    if (!b.text || b.width <= 0 || b.height <= 0) continue;
    for (const span of mergeSpans([...(joined.get(b) ?? []), ...matches(b.text, kinds)])) {
      const m = { ...span, text: b.text.slice(span.start, span.end) };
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
