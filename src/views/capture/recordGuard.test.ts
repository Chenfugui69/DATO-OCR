import { describe, expect, it } from 'vitest';

import { cameraForRecord, ignoreClick, recordKey, RecordWrites, rightClickAction, SWITCH_GUARD_MS } from './recordGuard';

describe('ignoreClick', () => {
  it('双击的第二下落在刚换出来的按钮上：不算', () => {
    expect(ignoreClick(1, 1000, 850)).toBe(true);
    expect(ignoreClick(2, 1000, 1000)).toBe(true);
  });

  it('过了那一小会儿照常', () => {
    expect(ignoreClick(1, 1000 + SWITCH_GUARD_MS, 1000)).toBe(false);
    // 还没换过界面
    expect(ignoreClick(1, 10, -Infinity)).toBe(false);
  });

  it('键盘触发的点击不拦', () => {
    expect(ignoreClick(0, 1000, 999)).toBe(false);
  });
});

describe('rightClickAction', () => {
  const at = { live: false, recordPrep: false, selected: true, collage: false };

  it('正在录制、长截图：选了什么都不理', () => {
    for (const mode of ['none', 'exit', 'cancelSelection'] as const) {
      expect(rightClickAction(mode, { ...at, live: true })).toBe('nothing');
    }
  });

  it('录制准备：两种都是关掉录制框，不退回框选', () => {
    expect(rightClickAction('exit', { ...at, recordPrep: true })).toBe('closeRecord');
    expect(rightClickAction('cancelSelection', { ...at, recordPrep: true })).toBe('closeRecord');
    expect(rightClickAction('none', { ...at, recordPrep: true })).toBe('nothing');
  });

  it('普通截图照设置来', () => {
    expect(rightClickAction('none', at)).toBe('nothing');
    expect(rightClickAction('exit', at)).toBe('exit');
    expect(rightClickAction('cancelSelection', at)).toBe('clearSelection');
    // 选区已经取消了，再按一次才退出
    expect(rightClickAction('cancelSelection', { ...at, selected: false })).toBe('exit');
  });

  it('拼图时先退出拼图，不会一下全没了；设成什么都不做就还是什么都不做', () => {
    expect(rightClickAction('exit', { ...at, collage: true })).toBe('leaveCollage');
    expect(rightClickAction('cancelSelection', { ...at, collage: true })).toBe('leaveCollage');
    expect(rightClickAction('none', { ...at, collage: true })).toBe('nothing');
  });
});

describe('recordKey', () => {
  it('录制准备：开始；正在倒数：取消', () => {
    expect(recordKey({ recordPrep: true, recordGo: false, countdown: null })).toBe('start');
    expect(recordKey({ recordPrep: true, recordGo: false, countdown: 3 })).toBe('cancelCountdown');
  });

  it('已经开始、画面还没换过来：不再来一次', () => {
    expect(recordKey({ recordPrep: true, recordGo: true, countdown: null })).toBe('starting');
  });

  it('普通截图、正在录：不归页面管', () => {
    expect(recordKey({ recordPrep: false, recordGo: false, countdown: null })).toBe('nothing');
  });
});

describe('RecordWrites', () => {
  it('开始录制会等前面的设置写完，等待期间的改动也算', async () => {
    const writes = new RecordWrites();
    let first!: () => void;
    let last!: () => void;
    writes.track(new Promise<void>((resolve) => { first = resolve; }));
    let started = false;
    const ready = writes.beforeStart()().then((ok) => { started = ok; });
    writes.track(new Promise<void>((resolve) => { last = resolve; }));
    first();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(started).toBe(false);
    last();
    await ready;
    expect(started).toBe(true);
  });

  it('倒数时保存失败，其他设置写成功也不能开录；下次可以重试', async () => {
    const writes = new RecordWrites();
    const countdown = writes.beforeStart();
    writes.track(Promise.reject(new Error('save failed')));
    writes.track(Promise.resolve());
    await Promise.resolve();
    expect(await countdown()).toBe(false);
    expect(await writes.beforeStart()()).toBe(true);
  });
});

describe('cameraForRecord', () => {
  it('检测过没有画面：设置里开着也不录', () => {
    expect(cameraForRecord('off', false, true)).toBe(false);
    expect(cameraForRecord('off', true, true)).toBe(false);
  });

  it('刚点开、还在检测就点了开始：要录', () => {
    expect(cameraForRecord('checking', true, false)).toBe(true);
  });

  it('其余按录制栏上显示的', () => {
    // 进准备时自动检测（不是用户刚点的）：设置里开着才会检测
    expect(cameraForRecord('checking', false, true)).toBe(true);
    expect(cameraForRecord('ready', false, true)).toBe(true);
    // 刚关掉
    expect(cameraForRecord('idle', false, false)).toBe(false);
    // 设置还没读到：让后端自己看
    expect(cameraForRecord('idle', false, undefined)).toBeUndefined();
  });
});
