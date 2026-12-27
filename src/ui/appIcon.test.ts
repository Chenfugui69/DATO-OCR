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

  it('保留原版的配色和资源号，白底蓝色与白底灰色可分别选择', () => {
    expect(table.default).toBe('black');
    expect(table.displayOrder).toEqual(['black', 'classic', 'white', 'gray', 'blue', 'orange', 'pink', 'wine']);
    expect([...table.displayOrder].sort()).toEqual([...ids].sort());
    expect(table.variants[0]).toMatchObject({ id: 'blue', vertical: true });
    expect(zhCN.settings.appearance.icons.blue).toBe('浅蓝');
    expect(ids).not.toContain('yellow');
    expect(table.variants[3]).toMatchObject({
      id: 'classic',
      plate: ['#2A2D36', '#0C0D10'],
      mark: ['#E9FF5A', '#2DF5B0'],
    });
    expect(zhCN.settings.appearance.icons.classic).toBe('原版');
    expect(ids).not.toContain('purple');
    expect(table.variants[2]).toMatchObject({ id: 'white', mark: ['#48A9FA', '#1A6DE6'] });
    expect(table.variants[6]?.id).toBe('gray');
    expect(zhCN.settings.appearance.icons.gray).toBe('浅灰');
  });

  it('各款都有独立的明暗底色、渐变点线和浅色托盘配色', () => {
    for (const v of table.variants) {
      expect(new Set(v.plate).size).toBeGreaterThan(1);
      expect(new Set(v.mark).size).toBe(2);
      expect(v.trayLight).toHaveLength(2);
      expect(v.trayDark ?? v.mark).toHaveLength(2);
    }
    expect(table.dotOpacity).toEqual([0.38, 0.58, 0.78]);
    expect(table.smallDotOpacity).toHaveLength(3);
    for (const [i, opacity] of table.dotOpacity.entries()) {
      expect(table.smallDotOpacity[i]).toBeGreaterThan(opacity);
    }
  });
});
