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

describe('号码后面、前面紧跟着别的', () => {
  it('卡号后面跟着有效期、安全码、日期、金额，整个卡号照样盖', () => {
    expect(kinds('卡号4111111111111111 12/28 123')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('收款卡 5555555555554444 200元')).toEqual([['bankCard', '5555555555554444']]);
    expect(kinds('4111111111111111 2026-12-26 1200.00')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('INFO pay card=4111111111111111 200 35ms')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('4111111111111111-01')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('4111 1111 1111 1111 12/28')).toEqual([['bankCard', '4111 1111 1111 1111']]);
    // 识字把中间的空格吃掉了，连成一串
    expect(kinds('41111111111111112026-12-26 1200.00')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('411111111111111112/28')).toEqual([['bankCard', '4111111111111111']]);
    expect(kinds('收款卡5555555555554444200元')).toEqual([['bankCard', '5555555555554444']]);
    expect(kinds('62220212345678901282026年12月')).toEqual([['bankCard', '6222021234567890128']]);
    // 过不了校验的、写明是单号的、后面不像日期的都不算
    expect(kinds('41111111111111122026-12-26')).toEqual([]);
    expect(kinds('订单号41111111111111112026-12-26')).toEqual([]);
    expect(kinds('41111111111111119026-12-26')).toEqual([]);
    expect(kinds('4111-1111-1111-1111 2026-12-26')).toEqual([['bankCard', '4111-1111-1111-1111']]);
    expect(kinds('3782 822463 10005 1228')).toEqual([['bankCard', '3782 822463 10005']]);
  });

  it('卡号挨着手机号，两个都要盖全；说不清中间那段是谁的就并成一段', () => {
    expect(kinds('4111 1111 1111 1111 13800138000')).toEqual([['bankCard', '4111 1111 1111 1111'], ['phone', '13800138000']]);
    expect(kinds('卡号 6222 0212 3456 7890 138 0013 8000')).toEqual([['bankCard', '6222 0212 3456 7890 138 0013 8000']]);
  });

  it('逗号隔开的几个号码、CSV 的一行都认；金额、小数还是不算', () => {
    expect(kinds('13800138000，13900139000 都行')).toEqual([['phone', '13800138000'], ['phone', '13900139000']]);
    expect(kinds('手机13800138000，6点后打')).toEqual([['phone', '13800138000']]);
    expect(kinds('身份证11010519491231002X，13800138000')).toEqual([['idCard', '11010519491231002X'], ['phone', '13800138000']]);
    expect(kinds('1,13800138000,4111111111111111,100')).toEqual([['phone', '13800138000'], ['bankCard', '4111111111111111']]);
    for (const text of ['¥13,800,138,000', '共 1,380,013,800 元', '13800138000.5', '1.13800138000']) expect(kinds(text), text).toEqual([]);
  });
});

describe('识字吃掉了号码里的空格', () => {
  it('一排四位数的表格不是卡号，凑巧有四个过得了校验也不算；写明了卡号的、后面跟着别的号码的照样认', () => {
    for (const row of ['6252 4782 2227 2517 4151 4428 3875 8277', '7166 6252 4782 2227 2517 4151', '6252-4782-2227-2517-4151-4428-3875']) expect(kinds(row), row).toEqual([]);
    expect(kinds('4111 1111 1111 1111 1228')).toEqual([['bankCard', '4111 1111 1111 1111']]);
    expect(kinds('4111 1111 1111 1111 5555 5555 5555 4444')).toEqual([['bankCard', '4111 1111 1111 1111'], ['bankCard', '5555 5555 5555 4444']]);
    expect(kinds('138 0013 8000 4111 1111 1111 1111 1228').map((m) => m[1])).toEqual(['138 0013 8000', '4111 1111 1111 1111']);
    expect(kinds('卡号 6252 4782 2227 2517 4151 4428 3875')[0]![0]).toBe('bankCard');
    // 一格一块，接起来看也一样；整排只有四格的还是卡号
    const cells = (row: string) => row.split(' ').map((text, i) => ({ text, x: 20 + i * 48, y: 20, width: 38, height: 17 }));
    expect(redactRegions(cells('6252 4782 2227 2517 4151 4428 3875 8277'))).toEqual([]);
    expect(redactRegions(cells('4782 2227 2517 4151')).length).toBe(4);
  });

  it('三四四、四位一组少一个空格也认', () => {
    for (const text of ['138 2221 9140', '138 22219140', '1382221 9140']) expect(kinds(text)).toEqual([['phone', text]]);
    for (const text of ['6222 0282 4860 4621', '6222 0282 48604621', '4111 1111 11111111', '4111 11111111 1111']) expect(kinds(text)).toEqual([['bankCard', text]]);
  });

  it('放宽以后不能乱认', () => {
    for (const text of ['订单 138 22219140123', '尺寸 100 20003000', '2026 12262359', '单号 1382221 91401', '版本 4111 1111', '13800 138000', '138-2221 9140']) expect(kinds(text), text).toEqual([]);
    // 挨着的两列 8 位数字，凑巧过了校验也不是一张卡
    expect(kinds('41111111 11111111')).toEqual([]);
  });

  it('前面写明是卡号的，识错一位、过不了校验也要盖', () => {
    expect(kinds('卡号 4111 1111 1111 1711')).toEqual([['bankCard', '4111 1111 1111 1711']]);
    expect(kinds('4111 1111 1111 1711')).toEqual([]);
    expect(kinds('卡号 0000 0000 0000 0000')).toEqual([]);
  });

  it('密钥开头的 s 被认成大写', () => {
    for (const key of ['Sk-proj-Ab3dEf6hIj9kLm2nOp5q', 'SK-proj-Ab3dEf6hIj9kLm2nOp5q']) expect(kinds(`密钥 ${key}`)).toEqual([['secret', key]]);
    // 货号也是 SK- 打头
    for (const text of ['SK-20261226-000123-BLACK', 'SK-ULTRA-SERIES-2026-PRO', 'sk-learn-is-a-python-library']) expect(kinds(text), text).toEqual([]);
  });
});

describe('折成几行、认成两块', () => {
  const line = (text: string, y: number, width: number, x = 100, height = 34) => ({ text, x, y, width, height });
  const find = (blocks: ReturnType<typeof line>[], bubbles?: { x: number; y: number; width: number; height: number }[]) => redactRegions(blocks, undefined, { minPad: 4, bubbles });

  it('有明确开头的网址、密钥、邮箱，两行都盖，每行一块', () => {
    const cases: [string, ReturnType<typeof line>[]][] = [
      ['secret', [line('密钥 sk-proj-Ab3dEf6hIj9k', 100, 460), line('Lm2nOp5qRs7tUv8wXy9z 别外传', 144, 460)]],
      ['url', [line('https://example.com/files/2026/', 100, 420), line('plan?id=88&token=abc', 144, 330)]],
      ['email', [line('邮箱 amu.sample@', 100, 260), line('example.com', 144, 180)]],
      ['email', [line('邮箱 amu.sample@example.', 100, 360), line('com', 144, 50)]],
    ];
    for (const [kind, blocks] of cases) {
      const out = find(blocks);
      expect(out.map((r) => r.kind), kind).toEqual([kind, kind]);
      // 第二行从行首盖起，第一行盖到行尾
      expect(out[1]!.rect.x).toBeLessThanOrEqual(100);
      expect(out[0]!.rect.x + out[0]!.rect.width).toBeGreaterThanOrEqual(100 + blocks[0]!.width);
    }
  });

  it('折成四行的长令牌接到底，后面的正文留着', () => {
    const out = find([line('eyJhbGciOiJIUzI1NiJ9.eyJ', 100, 400), line('zdWIiOiIxMjM0NTY3ODkwIn0', 144, 400), line('.dozjgNryP4J3jVmNHl0w5N_', 188, 400), line('XgL0n3I9PlFUP0THsR8U 收好', 232, 390)]);
    expect(out).toHaveLength(4);
    expect(out[3]!.rect.x + out[3]!.rect.width).toBeLessThan(100 + 380);
  });

  it('同一行认成左右两块的卡号接起来', () => {
    expect(find([line('4111 1111', 100, 160), line('1111 1111', 100, 160, 280)]).map((r) => r.kind)).toEqual(['bankCard', 'bankCard']);
    // 隔得远的是表格里的两列
    expect(find([line('4111 1111', 100, 160), line('1111 1111', 100, 160, 360)])).toEqual([]);
  });

  it('等宽字体里一行号码认成三块、上下好几行对齐：每行都盖，不会因为又接上下一行的数字就不认', () => {
    const rows = ['138 0013 8000', '139 0013 9000', '137 0013 7000'];
    const blocks = rows.flatMap((row, i) => row.split(' ').map((text, j) => ({ text, x: [40, 76, 124][j]!, y: 40 + i * 22, width: text.length * 9, height: 16 })));
    const out = redactRegions(blocks, ['phone']);
    for (const b of blocks) expect(out.some(({ rect: r }) => r.x <= b.x && r.y <= b.y && r.x + r.width >= b.x + b.width && r.y + r.height >= b.y + b.height), b.text + b.y).toBe(true);
    expect(out).toHaveLength(9);
  });

  it('纯数字只在同一个气泡里才接：表格里一列 8 位数字、日志里一列十六进制都不算', () => {
    const phone = [line('打这个 1380013', 100, 240), line('8000 找王工', 144, 190)];
    expect(find(phone)).toEqual([]);
    expect(find(phone, [{ x: 80, y: 80, width: 300, height: 120 }]).map((r) => r.kind)).toEqual(['phone', 'phone']);
    expect(find(phone, [{ x: 80, y: 80, width: 300, height: 50 }, { x: 80, y: 135, width: 300, height: 50 }])).toEqual([]);

    let seed = 7;
    const next = (n: number) => {
      seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
      return seed % n;
    };
    const column = (chars: string, n: number) => Array.from({ length: 600 }, (_, i) => line(Array.from({ length: n }, () => chars[next(chars.length)]).join(''), 100 + i * 48, n * 20));
    for (const rows of [column('0123456789', 8), column('0123456789', 6), column('0123456789abcdef', 16), column('0123456789', 5)]) {
      for (let i = 0; i < rows.length; i += 40) expect(find(rows.slice(i, i + 40))).toEqual([]);
    }
  });

  it('网址写到行尾、下一行是另一句英文，不往下盖', () => {
    const out = find([line('See https://example.com/post', 100, 480), line('and then click the button below', 144, 500)]);
    expect(out).toHaveLength(1);
    expect(out[0]!.rect.y).toBeLessThan(120);
  });

  it('一列邮箱、一列网址各算各的，不重复叠加', () => {
    const emails = find([line('alice@example.com', 100, 300), line('bob@example.com', 144, 270)]);
    expect(emails.map((r) => r.text)).toEqual(['alice@example.com', 'bob@example.com']);
    expect(find([line('https://example.com/a', 100, 380), line('https://example.org/b', 144, 380)])).toHaveLength(2);
    expect(find(Array.from({ length: 12 }, (_, i) => line(`https://example.com/docs/chapter-${i + 10}`, 100 + i * 44, 620)))).toHaveLength(12);
  });

  it('上下两行各是一样东西，接起来凑巧又像一样：各自都要整段盖住', () => {
    const bubble = [{ x: 80, y: 80, width: 500, height: 120 }];
    const cases: [string, string, string, typeof bubble | undefined][] = [
      ['电话 138 0013 8000', 'lily@example.com', '138 0013 8000', bubble],
      ['卡 4111 1111 1111 1111', 'lily@example.com', '4111 1111 1111 1111', bubble],
      ['+1 415 555 2671', 'lily@example.com', '+1 415 555 2671', bubble],
      ['138 0013 8000', 'https://example.com/about', '138 0013 8000', undefined],
      ['138 0013 8000', 'sk-proj-Ab3dEf6hIj9kLm2nOp5q', '138 0013 8000', undefined],
      ['4111 1111 1111 1111', 'https://example.com/pay', '4111 1111 1111 1111', undefined],
    ];
    for (const [a, b, spaced, bubbles] of cases) {
      for (const [first, second] of [[a, b], [b, a]] as const) {
        const blocks = [line(first, 100, 440), line(second, 144, 420)];
        const out = find(blocks, bubbles);
        // 一行一块，带空格的号码从头盖到尾
        expect(out, first).toHaveLength(2);
        expect(out.map((r) => r.text), `${first} / ${second}`).toContain(spaced);
        for (const r of out) {
          const own = blocks.find((x) => Math.abs(x.y - r.rect.y) < 20)!, start = own.text.indexOf(r.text);
          const full = matchRect(own, start, start + r.text.length, { minPad: 4 });
          expect(r.rect.x).toBeLessThanOrEqual(full.x);
          expect(r.rect.x + r.rect.width).toBeGreaterThanOrEqual(full.x + full.width - 1);
        }
      }
    }
  });

  it('再多行也是一行一块，接到底为止', () => {
    const long = Array.from({ length: 24 }, (_, i) => line('AbC1dEf2'.repeat(5), 100 + i * 44, 800));
    expect(find(long, [{ x: 80, y: 80, width: 900, height: 1200 }])).toHaveLength(24);
    // 网页上九行的网址：后面几行自己没有开头
    const url = `https://example.com/track?id=${Array.from({ length: 30 }, (_, i) => `q${i}x7Ab`).join('')}`.match(/.{1,24}/g)!;
    expect(url.length).toBeGreaterThan(7);
    expect(find(url.map((text, i) => line(text, 100 + i * 44, 480)))).toHaveLength(url.length);
  });

  it('上一行已经完整、下一行另起了别的，不往下盖；没写完的照样接', () => {
    const web = (...texts: string[]) => find(texts.map((text, i) => line(text, 100 + i * 44, 700 - i))).map((r) => r.text);
    const key = 'sk-proj-Ab3dEf6hIj9kLm2nOp5q';
    expect(web(`OPENAI_API_KEY=${key}`, 'ANTHROPIC_API_KEY=sk-ant-Zx9wVu8tSr7qPo6nMl5k', 'DATABASE_NAME=demo')).toEqual([key, 'sk-ant-Zx9wVu8tSr7qPo6nMl5k']);
    for (const next of ['port: 8080', 'Installation', '2026-12-26', '3. Deploy']) expect(web('https://example.com/docs/start', next), next).toEqual(['https://example.com/docs/start']);
    expect(web('https://example.com/docs/getting-', 'started')).toHaveLength(2);
    expect(web('https://example.com/login?redirect', 'token=abc123')).toHaveLength(2);
    // 前两行是密钥，第三行是另一句话：前两行都要盖
    expect(web(key, 'Rs7tUv8wXy9z', 'and then use it')).toEqual([key, 'Rs7tUv8wXy9z']);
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

  it('只有字母数字带真实位置时，按那几段量：末位不露半截，前面的汉字不多盖', () => {
    // 「服务器是 192.168.10.24，端口」：一段数字一个框，标点和汉字没有框
    const text = '服务器是 192.168.10.24，端口';
    const chars = Array<{ x: number; y: number; width: number; height: number } | null>(text.length).fill(null);
    for (const [start, len, x, width] of [[5, 3, 150, 40], [9, 3, 196, 40], [13, 2, 242, 26], [16, 2, 274, 27]] as const) chars.fill({ x, y: 20, width, height: 24 }, start, start + len);
    const [r] = redactRegions([{ text, x: 40, y: 20, width: 330, height: 24, chars }], ['ipv4'], { minPad: 4 });
    expect(r!.rect.x).toBe(146);
    expect(r!.rect.x + r!.rect.width).toBe(305);
    // 末尾的斜杠没有框，按字宽补上
    const url = 'https://example.com/a/';
    const parts = Array<{ x: number; y: number; width: number; height: number } | null>(url.length).fill(null);
    for (const m of url.matchAll(/[a-z]+/g)) parts.fill({ x: m.index * 10, y: 0, width: m[0].length * 10, height: 20 }, m.index, m.index + m[0].length);
    const [link] = redactRegions([{ text: url, x: 0, y: 0, width: 220, height: 20, chars: parts }], ['url'], { minPad: 0 });
    expect(link!.rect.x + link!.rect.width).toBeGreaterThanOrEqual(216);
    // 全角数字没有框：退回按字宽估
    expect(redactRegions([{ text: '１３８００１３８０００', x: 0, y: 0, width: 220, height: 20, chars: Array(11).fill(null) }], ['phone'])).toHaveLength(1);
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
