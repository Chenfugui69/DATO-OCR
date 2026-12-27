import { describe, expect, it } from 'vitest';

import { DEFAULT_GROUPS } from '@/lib/types';

import { groupIcon, groupLabel, itemIcon } from './Toolbar';

const t = (key: string) => key;
const mine = { id: 'g1', name: '', items: ['highlight', 'counter', 'qr'] };

describe('按钮组的名字和图标', () => {
  it('藏掉第一个，换成下一个没藏的', () => {
    expect(groupLabel(mine, t)).toBe('tools.highlight');
    expect(groupLabel(mine, t, ['highlight'])).toBe('tools.counter');
    expect(groupIcon(mine, ['highlight'])).toBe(itemIcon('counter'));
    expect(groupLabel(mine, t, ['highlight', 'counter'])).toBe('actions.qr');
  });

  it('全藏了、组空了都不报错', () => {
    expect(groupLabel(mine, t, mine.items)).toBe('tools.highlight');
    expect(groupIcon(mine, mine.items)).toBe(itemIcon('highlight'));
    expect(() => groupIcon({ id: 'g2', name: '', items: [] })).not.toThrow();
  });

  it('用户起过名字的不变', () => {
    expect(groupLabel({ ...mine, name: ' 常用 ' }, t, ['highlight'])).toBe('常用');
    expect(groupLabel({ ...DEFAULT_GROUPS[1]!, name: '画图' }, t)).toBe('画图');
  });

  it('默认的两组有自己的名字，不借荧光笔的', () => {
    const [recognize, markers] = DEFAULT_GROUPS;
    expect(groupLabel(recognize!, t)).toBe('actions.recognize');
    expect(groupLabel(markers!, t, ['highlight'])).toBe('tools.markers');
    expect(groupIcon(markers!)).not.toBe(itemIcon('highlight'));
  });
});
