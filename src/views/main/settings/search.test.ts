import { describe, expect, it } from 'vitest';

import { matchGroup, wordsOf } from './search';

const row = (text: string, ...boxes: number[]) => ({ text, boxes });

describe('matchGroup', () => {
  it('只留对得上的行，不看大小写', () => {
    const r = matchGroup({ head: '截图 框选' }, [row('屏幕压暗'), row('取色格式 HEX')], 0, wordsOf('hex'));
    expect(r).toEqual({ items: [false, true], boxes: [], any: true });
  });

  it('只在提示文字里的也算：搜索时说明写在行里，和标题一起给进来', () => {
    const r = matchGroup({ head: '截图 框选' }, [row('边缘吸附 按住 ⌥ 临时关闭'), row('右键')], 0, wordsOf('临时关闭'));
    expect(r.items).toEqual([true, false]);
  });

  it('两栏里的行：容器里有一行留下就留着，一行都没有就一起藏', () => {
    const items = [row('屏幕压暗', 0), row('显示放大镜', 0), row('贴边', 1), row('弹出动画', 1)];
    const r = matchGroup({ head: '截图' }, items, 2, wordsOf('放大镜'));
    expect(r.items).toEqual([false, true, false, false]);
    expect(r.boxes).toEqual([true, false]);
  });

  it('只有组的说明对上：说明留下，空的灰底藏掉', () => {
    // 行在灰底（0）里，组的说明写在灰底外面
    const r = matchGroup({ head: '录制 视频' }, [row('分辨率', 0), row('GIF、APNG 是动图，没有声音')], 1, wordsOf('没有声音'));
    expect(r).toEqual({ items: [false, true], boxes: [false], any: true });
  });

  it('套了两层的（折叠里的两栏）：两层都跟着里面的行走', () => {
    const r = matchGroup({ head: '翻译 朗读' }, [row('语速'), row('日语声音', 0, 1)], 2, wordsOf('日语'));
    expect(r.items).toEqual([false, true]);
    expect(r.boxes).toEqual([true, true]);
  });

  it('组标题、分类名对上了，整组都留', () => {
    const r = matchGroup({ head: '通用 网络' }, [row('代理', 0), row('完全离线模式')], 1, wordsOf('网络'));
    expect(r).toEqual({ items: [true, true], boxes: [true], any: true });
  });

  it('几个词可以一半在标题里、一半在行里', () => {
    const items = [row('弹出动画'), row('毛玻璃')];
    expect(matchGroup({ head: '剪贴板 面板' }, items, 0, wordsOf('剪贴板 动画')).items).toEqual([true, false]);
    expect(matchGroup({ head: '剪贴板 面板' }, items, 0, wordsOf('剪贴板 声音')).any).toBe(false);
  });

  it('连着组标题搜：行里只写「颜色」，搜「选区框颜色」也找得到', () => {
    const r = matchGroup({ head: '截图 选区框', title: '选区框' }, [row('颜色'), row('粗细')], 0, wordsOf('选区框颜色'));
    expect(r.items).toEqual([true, false]);
  });

  it('一组里什么都没有（状态还没查回来）不算命中', () => {
    expect(matchGroup({ head: '通用 系统权限' }, [], 0, wordsOf('权限')).any).toBe(false);
  });
});

describe('wordsOf', () => {
  it('按空格拆开，空的不要', () => {
    expect(wordsOf('  剪贴板  AI ')).toEqual(['剪贴板', 'ai']);
    expect(wordsOf('   ')).toEqual([]);
  });
});
