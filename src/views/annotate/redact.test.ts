import { describe, expect, it } from 'vitest';

import { charWeight, findSensitive, luhn, matchRect, redactKindsOf, redactRegions, toHalfWidth, validIdCard, type RedactKind } from './redact';

const kinds = (text: string, only?: RedactKind[]) => findSensitive(text, only).map((m) => [m.kind, m.text]);

describe('手机号', () => {
  it('认出大陆手机号的各种写法', () => {
    expect(kinds('手机：13800138000')).toEqual([['phone', '13800138000']]);
    expect(kinds('电话 138 0013 8000 转人工')).toEqual([['phone', '138 0013 8000']]);
    expect(kinds('Tel: 138-0013-8000')).toEqual([['phone', '138-0013-8000']]);
    expect(kinds('+86 13912345678')).toEqual([['phone', '+86 13912345678']]);
    expect(kinds('+8613912345678')).toEqual([['phone', '+8613912345678']]);
    expect(kinds('(+86)19912345678')).toEqual([['phone', '(+86)19912345678']]);
    expect(kinds('Phone No.: 15012345678')).toEqual([['phone', '15012345678']]);
    // 全角数字（输入法打出来的）
    expect(kinds('联系：１３８００１３８０００')).toEqual([['phone', '１３８００１３８０００']]);
  });

  it('认出带国家码的国际号码', () => {
    expect(kinds('Call +1 (415) 555-2671 now')).toEqual([['phone', '+1 (415) 555-2671']]);
    expect(kinds('+44 20 7946 0958')).toEqual([['phone', '+44 20 7946 0958']]);
  });

  it('不把别的数字当手机号', () => {
    // 更长的数字串里凑巧的 11 位
    expect(kinds('1380013800012')).toEqual([]);
    expect(kinds('流水 913800138000')).toEqual([]);
    // 订单号、编号
    expect(kinds('订单号：13800138000')).toEqual([]);
    expect(kinds('Order No. 13800138000')).toEqual([]);
    expect(kinds('编号 13800138000')).toEqual([]);
    // 号段不对、位数不对
    expect(kinds('12800138000')).toEqual([]);
    expect(kinds('1380013800')).toEqual([]);
    // 金额、小数
    expect(kinds('¥13800138000')).toEqual([]);
    expect(kinds('13800138000.50')).toEqual([]);
    // 日期时间、时区、普通数字
    expect(kinds('2024-11-22 13:45:00 +08:00')).toEqual([]);
    expect(kinds('共 12345 条，第 3 页')).toEqual([]);
    // 分段不是 3-4-4
    expect(kinds('13800 138000')).toEqual([]);
    // 字母挨着的（型号、序列号）
    expect(kinds('SN13800138000')).toEqual([]);
    // 国际格式太短
    expect(kinds('+1 234')).toEqual([]);
  });
});

describe('邮箱', () => {
  it('认出邮箱，含手机号的也整个算邮箱', () => {
    expect(kinds('发到 zhang.san+work@example.com.cn 谢谢')).toEqual([['email', 'zhang.san+work@example.com.cn']]);
    expect(kinds('13800138000@163.com')).toEqual([['email', '13800138000@163.com']]);
    expect(kinds('邮箱：ａｂｃ＠ｑｑ．ｃｏｍ')).toEqual([['email', 'ａｂｃ＠ｑｑ．ｃｏｍ']]);
  });

  it('不是邮箱的不算', () => {
    expect(kinds('@张三 你好')).toEqual([]);
    expect(kinds('user@localhost')).toEqual([]);
    expect(kinds('a@b.c')).toEqual([]);
    // 手机号关掉时邮箱里的数字也不会单独算
    expect(kinds('13800138000@163.com', ['phone'])).toEqual([['phone', '13800138000']]);
  });
});

describe('网址', () => {
  it('协议、常见裸域名、路径、端口、查询参数和片段一起打，保留句尾标点', () => {
    expect(kinds('打开（https://docs.example.com/a(b)?page=2&tab=1#ref），谢谢！')).toEqual([
      ['url', 'https://docs.example.com/a(b)?page=2&tab=1#ref'],
    ]);
    expect(kinds('www.example.test/通知 和 example.com.cn/new.')).toEqual([
      ['url', 'www.example.test/通知'], ['url', 'example.com.cn/new'],
    ]);
    expect(kinds('网址：ｈｔｔｐｓ：／／ｅｘａｍｐｌｅ．ｃｏｍ')).toEqual([['url', 'ｈｔｔｐｓ：／／ｅｘａｍｐｌｅ．ｃｏｍ']]);
    expect(kinds('http://192.0.2.1:8080/docs')).toEqual([['url', 'http://192.0.2.1:8080/docs']]);
    expect(kinds('http://192.0.2.1:8080/docs', ['ipv4'])).toEqual([['ipv4', '192.0.2.1:8080']]);
  });

  it('不把邮箱、文件名、纯 IP、版本号或一般正文当成网址', () => {
    expect(kinds('test@docs.example.com.cn 192.0.2.1 report.txt index.html v1.2.3 示例文档', ['url'])).toEqual([]);
    expect(kinds('test@example.com demo.com.txt example.net2 http://256.1.2.3', ['url'])).toEqual([]);
    expect(kinds('请联系 a@example.com 或访问 example.org。', ['url'])).toEqual([['url', 'example.org']]);
    expect(kinds('请联系 a@example.com 或访问 example.org。', ['email'])).toEqual([['email', 'a@example.com']]);
  });

  it('含有令牌的链接可按网址或令牌分别处理，邻近正文不整行遮盖', () => {
    const token = '9e107d9d372bb6826bd81d3542a419d6';
    const url = 'https://example.com/preview?id=' + token;
    const text = '链接 ' + url + ' 谢谢';
    expect(kinds(text)).toEqual([['url', url]]);
    expect(kinds(text, ['secret'])).toEqual([['secret', token]]);
    const block = { text, x: 0, y: 0, width: 620, height: 16 };
    const rect = redactRegions([block], ['url'])[0]!.rect;
    expect(rect.x).toBeGreaterThan(16);
    expect(rect.x + rect.width).toBeLessThan(block.width - 16);
  });
});

describe('身份证号', () => {
  it('校验位', () => {
    expect(validIdCard('11010519491231002X')).toBe(true);
    expect(validIdCard('110105194912310021')).toBe(false);
    expect(validIdCard('320106199003071234')).toBe(true);
    // 1900 年以前出生的不算
    expect(validIdCard('440524188001010014')).toBe(false);
    // 出生日期不存在（2 月 30 日）
    expect(validIdCard('110105194902300026')).toBe(false);
  });

  it('认出身份证号，不当银行卡号', () => {
    expect(kinds('身份证：11010519491231002X')).toEqual([['idCard', '11010519491231002X']]);
    expect(kinds('id 11010519491231002x')).toEqual([['idCard', '11010519491231002x']]);
    expect(kinds('110105 19491231 002X')).toEqual([['idCard', '110105 19491231 002X']]);
    expect(kinds('320106199003071234')).toEqual([['idCard', '320106199003071234']]);
  });

  it('校验位不对、长度不对的不算', () => {
    expect(kinds('110105194912310021', ['idCard'])).toEqual([]);
    expect(kinds('1101051949123100211', ['idCard'])).toEqual([]);
    expect(kinds('20241122000000000X')).toEqual([]);
  });
});

describe('银行卡号', () => {
  it('Luhn', () => {
    expect(luhn('4111111111111111')).toBe(true);
    expect(luhn('4111111111111112')).toBe(false);
    expect(luhn('6222021234567890128')).toBe(true);
  });

  it('认出连写和分组写的卡号', () => {
    expect(kinds('卡号 4111111111111111')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('4111 1111 1111 1111')).toEqual([['bankCard', '4111 1111 1111 1111']]);
    expect(kinds('5500-0000-0000-0004')).toEqual([['bankCard', '5500-0000-0000-0004']]);
    // 美运 4-6-5
    expect(kinds('3782 822463 10005')).toEqual([['bankCard', '3782 822463 10005']]);
    // 银联 19 位
    expect(kinds('6212 2602 0000 0000 006')).toEqual([['bankCard', '6212 2602 0000 0000 006']]);
    expect(kinds('卡号：6222021234567890128')).toEqual([['bankCard', '6222021234567890128']]);
  });

  it('不过 Luhn、开头不对、是编号的不算', () => {
    expect(kinds('4111111111111112')).toEqual([]);
    // 13 位毫秒时间戳
    expect(kinds('1700000000000')).toEqual([]);
    // 全是 0 也能过 Luhn
    expect(kinds('0000 0000 0000 0000')).toEqual([]);
    // 订单号
    expect(kinds('订单编号：4111111111111111')).toEqual([]);
    // 分隔符不一致
    expect(kinds('4111 1111-1111 1111')).toEqual([]);
    // 12 位
    expect(kinds('4111 1111 1111')).toEqual([]);
    // 日期开头的长订单号
    expect(kinds('20241122103015000012')).toEqual([]);
  });
});

describe('IPv4', () => {
  it('认出 IP（可带端口 / 掩码）', () => {
    expect(kinds('服务器 192.168.1.10')).toEqual([['ipv4', '192.168.1.10']]);
    expect(kinds('listen 10.0.0.1:8080;')).toEqual([['ipv4', '10.0.0.1:8080']]);
    expect(kinds('route 172.16.0.0/12')).toEqual([['ipv4', '172.16.0.0/12']]);
    expect(kinds('IP：8.8.8.8。')).toEqual([['ipv4', '8.8.8.8']]);
  });

  it('不像 IP 的不算', () => {
    expect(kinds('256.1.1.1')).toEqual([]);
    expect(kinds('版本 1.2.3.4')).toEqual([]);
    expect(kinds('v1.2.3.4')).toEqual([]);
    expect(kinds('1.2.3.4.5')).toEqual([]);
    expect(kinds('01.02.03.04')).toEqual([]);
    expect(kinds('2024.11.22')).toEqual([]);
    expect(kinds('3.14')).toEqual([]);
  });
});

describe('密钥 / 令牌', () => {
  it('认出带前缀的', () => {
    expect(kinds('OPENAI_API_KEY=sk-proj-Ab3dEf6hIj9kLm2nOp5q')).toEqual([['secret', 'sk-proj-Ab3dEf6hIj9kLm2nOp5q']]);
    expect(kinds('token ghp_1a2B3c4D5e6F7g8H9i0J1k2L3m4N5o6P7q8R')).toEqual([['secret', 'ghp_1a2B3c4D5e6F7g8H9i0J1k2L3m4N5o6P7q8R']]);
    expect(kinds('aws_access_key_id = AKIAIOSFODNN7EXAMPLE')).toEqual([['secret', 'AKIAIOSFODNN7EXAMPLE']]);
    expect(kinds('Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U')).toEqual([
      ['secret', 'eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U'],
    ]);
  });

  it('认出没有前缀的长串', () => {
    expect(kinds('md5 9e107d9d372bb6826bd81d3542a419d6')).toEqual([['secret', '9e107d9d372bb6826bd81d3542a419d6']]);
    expect(kinds('key: Zm9vYmFyQmF6UXV4MTIzNDU2Nzg5MGFiY2RlZg==')).toEqual([['secret', 'Zm9vYmFyQmF6UXV4MTIzNDU2Nzg5MGFiY2RlZg==']]);
  });

  it('普通长词、路径、驼峰标识符、短串不算', () => {
    expect(kinds('pip install sk-learn-is-a-python-library')).toEqual([]);
    expect(kinds('/usr/local/share/applications/very/long/path')).toEqual([]);
    expect(kinds('AbstractSingletonProxyFactoryBeanFactory2023')).toEqual([]);
    expect(kinds('this-is-a-very-long-article-title-slug')).toEqual([]);
    expect(kinds('9e107d9d372bb682')).toEqual([]);
    // 只有数字的 32 位：不是十六进制密钥
    expect(kinds('12345678901234567890123456789012', ['secret'])).toEqual([]);
  });
});

describe('一行里好几样', () => {
  it('按位置排好，互不重叠', () => {
    const text = '张三 13800138000 zhangsan@example.com 192.168.0.1';
    expect(kinds(text)).toEqual([
      ['phone', '13800138000'],
      ['email', 'zhangsan@example.com'],
      ['ipv4', '192.168.0.1'],
    ]);
  });

  it('只找勾选了的', () => {
    const text = '13800138000 a@b.com';
    expect(kinds(text, ['email'])).toEqual([['email', 'a@b.com']]);
    expect(kinds(text, [])).toEqual([]);
  });
});

describe('位置', () => {
  it('全角半角宽度不一样', () => {
    expect(charWeight('中')).toBe(1);
    expect(charWeight('１')).toBe(1);
    expect(charWeight('i')).toBeLessThan(0.5);
    // 数字等宽（界面字体的默认数字是等宽的）
    expect(charWeight('1')).toBe(charWeight('8'));
    expect(charWeight('8')).toBeGreaterThan(0.5);
    expect(charWeight('8')).toBeLessThan(1);
  });

  it('按字宽比例在整行里切出命中的一段，再往外扩一点', () => {
    // "电话" 两个全角 + 11 个半角数字
    const block = { text: '电话13800138000', x: 100, y: 50, width: 2 * 20 + 11 * 11.2, height: 20 };
    const r = matchRect(block, 2, 13, { padX: 0, padY: 0, minPad: 0 });
    // 前面两个汉字各算一个字宽，数字按各自的宽度
    const digits = Array.from('13800138000').reduce((s, c) => s + charWeight(c), 0);
    expect(r.x).toBeCloseTo(100 + (block.width * 2) / (2 + digits), 3);
    expect(r.x).toBeGreaterThan(130);
    expect(r.x + r.width).toBeCloseTo(100 + block.width, 0);
    expect(r.y).toBe(50);
    expect(r.height).toBe(20);
    const padded = matchRect(block, 2, 13);
    expect(padded.x).toBeLessThan(r.x);
    expect(padded.y).toBeLessThan(50);
    // 左右各扩 0.4 个行高：位置是估的，差半个数字也还盖得住。但不超出整行框太多
    expect(r.x - padded.x).toBeCloseTo(8, 3);
    expect(padded.x + padded.width).toBeLessThanOrEqual(100 + block.width + 8.001);
  });

  it('差不多整行都是的就盖整行', () => {
    const block = { text: '13800138000', x: 10, y: 10, width: 120, height: 16 };
    const r = matchRect(block, 0, 11, { padX: 0, padY: 0, minPad: 0 });
    expect(r).toEqual({ x: 10, y: 10, width: 120, height: 16 });
  });

  it('有逐字框就用逐字框', () => {
    const text = 'a13800138000';
    const chars = Array.from(text, (_, i) => ({ x: i * 10, y: 0, width: 9, height: 14 }));
    const r = matchRect({ text, x: 0, y: 0, width: 120, height: 14, chars }, 1, 12, { minPad: 0 });
    expect(r.x).toBeLessThan(10);
    expect(r.x).toBeGreaterThan(5);
    expect(r.x + r.width).toBeGreaterThan(119);
  });

  it('识字结果 → 整数像素的矩形，裁在选区里', () => {
    const blocks = [
      { text: '姓名：张三', x: 0, y: 0, width: 100, height: 20 },
      { text: '手机：13800138000', x: 0, y: 30, width: 160, height: 20 },
      { text: 'mail a@example.com', x: 0, y: 60, width: 150, height: 20 },
    ];
    const out = redactRegions(blocks, undefined, { clip: { x: 0, y: 0, width: 155, height: 200 } });
    expect(out.map((r) => r.kind)).toEqual(['phone', 'email']);
    for (const r of out) {
      expect(Number.isInteger(r.rect.x) && Number.isInteger(r.rect.width)).toBe(true);
      expect(r.rect.x).toBeGreaterThanOrEqual(0);
      expect(r.rect.x + r.rect.width).toBeLessThanOrEqual(155);
    }
    // 手机号在冒号后面：左边不会盖到"手机"
    expect(out[0]!.rect.x).toBeGreaterThan(30);
    expect(redactRegions(blocks, ['idCard'])).toEqual([]);
  });

  it('设置里的类别', () => {
    expect(redactKindsOf(undefined)).toEqual(['avatar', 'nickname', 'preview', 'phone', 'email', 'idCard', 'bankCard', 'ipv4', 'secret', 'url', 'message']);
    expect(redactKindsOf(['chat'])).toEqual(['avatar', 'nickname', 'preview', 'message']);
    expect(redactKindsOf(['message', 'email', 'chat', 'avatar'])).toEqual(['avatar', 'nickname', 'preview', 'email', 'message']);
    expect(redactKindsOf(['nickname', 'url'])).toEqual(['nickname', 'url']);
    expect(redactKindsOf([])).toEqual([]);
    expect(findSensitive('明天见 13800138000', ['avatar', 'nickname', 'message'])).toEqual([]);
    expect(redactKindsOf(['email', 'bogus', 'phone'])).toEqual(['phone', 'email']);
  });

  it('全角转半角不改长度', () => {
    const s = 'ＡＢＣ　１２３＠';
    expect(toHalfWidth(s)).toBe('ABC 123@');
    expect(toHalfWidth(s)).toHaveLength(s.length);
  });
});
