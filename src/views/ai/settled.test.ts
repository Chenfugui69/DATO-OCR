import { marked } from 'marked';
import { describe, expect, it } from 'vitest';

import { settledEnd } from './settled';

marked.setOptions({ gfm: true, breaks: true });
const html = (s: string) => (marked.parse(s, { async: false }) as string).replace(/>\s+</g, '><').trim();

const samples = [
  '# 标题\n\n第一段，**加粗**和`代码`。\n第二行\n\n- 一\n- 二\n\n  续行\n- 三\n\n结尾一段。\n',
  '先说结论。\n\n```ts\nconst a = 1;\n\n\nconst b = 2;\n```\n\n然后：\n\n1. 第一步\n2. 第二步\n\n3. 松散的第三步\n\n> 引用\n> 第二行\n\n> 另一段引用\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n收尾。\n',
  'Intro paragraph\n\n    indented code\n\n    more code\nafter\n\n~~~\nfence ``` inside\n\n~~~~\nstill\n~~~\n\nDone *now*\n\n---\n\nTail',
  '* a\n\n* b\n\nlazy\n- c\n\n  - nested\n\n  para in item\n\nout\n',
  'see [x][1]\n\n[1]: https://example.com\n\nmore\n',
  '<pre>\n\nraw\n</pre>\n\nafter\n',
];

describe('settledEnd', () => {
  for (const [n, full] of samples.entries()) {
    it(`sample ${n}: 切开渲染和整段渲染一样，切口只往后走`, () => {
      let last = 0;
      for (let len = 0; len <= full.length; len++) {
        const prefix = full.slice(0, len);
        const end = settledEnd(prefix);
        expect(end).toBeGreaterThanOrEqual(last);
        expect(end).toBeLessThanOrEqual(prefix.length);
        last = end;
        // 定下来的那段，不管后面再来什么，渲染都不变
        if (end > 0) {
          expect(html(full.slice(0, end)) + html(full.slice(end))).toBe(html(full));
          expect(html(prefix.slice(0, end)) + html(prefix.slice(end))).toBe(html(prefix));
        }
      }
    });
  }

  it('有引用式链接定义时不切', () => {
    expect(settledEnd('a\n\n[1]: https://example.com\n\nb\n')).toBe(0);
  });

  it('普通段落在空行后切', () => {
    expect(settledEnd('第一段\n\n第二段\n')).toBe('第一段\n\n'.length);
  });
});
