import { describe, expect, it } from 'vitest';

import { switchedProvider } from './switchedProvider';

const providers = [
  { id: 'deepl', name: 'DeepL' },
  { id: 'youdao', name: '有道翻译' },
];

describe('截图翻译换了源', () => {
  it('指定的那个没翻出来、换了别的：两边的名字都给', () => {
    expect(switchedProvider('deepl', 'youdao', providers)).toEqual({ wanted: 'DeepL', used: '有道翻译' });
  });

  it('就是指定的那个翻的、没指定、一个字都没翻：不说话', () => {
    expect(switchedProvider('deepl', 'deepl', providers)).toBeNull();
    expect(switchedProvider('auto', 'youdao', providers)).toBeNull();
    expect(switchedProvider(undefined, 'youdao', providers)).toBeNull();
    expect(switchedProvider('deepl', '', providers)).toBeNull();
  });

  it('指定的已经删掉了，或者名字没问到：照样说换了', () => {
    expect(switchedProvider('x1', 'youdao', providers)).toEqual({ wanted: null, used: '有道翻译' });
    expect(switchedProvider('deepl', 'youdao', [])).toEqual({ wanted: null, used: 'youdao' });
  });
});
