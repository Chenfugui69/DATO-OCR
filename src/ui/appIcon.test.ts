import { describe, expect, it } from 'vitest';

import table from '../../src-tauri/icons/variants/variants.json';

import enUS from '@/i18n/en-US';
import jaJP from '@/i18n/ja-JP';
import koKR from '@/i18n/ko-KR';
import zhCN from '@/i18n/zh-CN';
import zhTW from '@/i18n/zh-TW';
import { APP_ICONS } from '@/lib/types';

const ids = table.variants.map((v) => v.id);

describe('软件图标的配色', () => {
  // Rust 那边（settings.rs、brand_ids.rs）有另一条测试和同一份 variants.json 对
  it('和设置里认得的值一致', () => {
    expect(APP_ICONS).toEqual(['default', ...ids]);
    expect(ids).toContain(table.default);
  });

  it('五种语言都有名字', () => {
    for (const dict of [zhCN, zhTW, enUS, jaJP, koKR]) {
      expect(Object.keys(dict.settings.appearance.icons)).toEqual(ids);
    }
  });
});
