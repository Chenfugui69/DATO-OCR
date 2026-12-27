import { describe, expect, it } from 'vitest';

import { chatMasks, type ChatLayout } from './chatRedact';
import { redactRegions } from './redact';
import { CHAT_KINDS, DEFAULT_PROFILES, FIELD_KINDS, profileKinds, replaceKinds } from './redactProfiles';

const avatar = { x: 5, y: 5, width: 35, height: 35 };
const name = { x: 50, y: 5, width: 50, height: 12 };
const preview = { x: 5, y: 68, width: 150, height: 16 };
const bubble = { x: 50, y: 25, width: 460, height: 38 };
const layout: ChatLayout = {
  scale: 1, rows: [], panels: [],
  clients: [{ x: 0, y: 0, width: 640, height: 100 }],
  headers: [], avatars: [avatar], nicknames: [name], previews: [preview], messages: [bubble], patches: [avatar, name, preview, bubble], hint: true,
};
const text = '请保留这句 https://example.org/path 以及后半句';
const line = { x: 60, y: 33, width: 440, height: 15, text };

describe('自动打码档位', () => {
  it('各档默认遮挡会话列表摘要，低中档默认保留聊天正文和其中的网址', () => {
    for (const level of ['low', 'medium', 'high'] as const) {
      expect(profileKinds(undefined, level)).toContain('preview');
    }
    for (const level of ['low', 'medium'] as const) {
      const kinds = profileKinds(undefined, level);
      expect(chatMasks(layout, [line], 1, kinds)).toEqual([avatar, name, preview]);
      expect(redactRegions([line], kinds)).toEqual([]);
    }
    expect(chatMasks(layout, [line], 1, profileKinds(undefined, 'high'))).toEqual([avatar, name, preview, bubble]);
  });

  it('只勾选网址时保留聊天前后文，不影响别的档位', () => {
    const off = replaceKinds(DEFAULT_PROFILES.medium, CHAT_KINDS, []);
    const medium = replaceKinds(off, FIELD_KINDS, ['url']);
    const profiles = { ...DEFAULT_PROFILES, medium };
    const kinds = profileKinds(profiles, 'medium');
    expect(chatMasks(layout, [line], 1, kinds)).toEqual([]);
    const regions = redactRegions([line], kinds);
    expect(regions).toHaveLength(1);
    expect(regions[0]?.text).toBe('https://example.org/path');
    expect(regions[0]?.rect.width).toBeLessThan(line.width);
    expect(profileKinds(profiles, 'low')).toEqual(['avatar', 'nickname', 'preview']);
    expect(profileKinds(profiles, 'high')).toContain('message');
  });

  it('会话列表摘要与对话正文可分别开关，不影响单独勾选的敏感字段', () => {
    const kinds = ['nickname', 'preview', 'secret', 'message'];
    expect(replaceKinds(kinds, CHAT_KINDS, ['preview'])).toEqual(['preview', 'secret']);
    expect(replaceKinds(kinds, CHAT_KINDS, ['message'])).toEqual(['secret', 'message']);
  });

  it('只开密钥时不打普通消息，全部关闭时保留空列表', () => {
    const profiles = { low: [], medium: ['secret'], high: ['message'] };
    const kinds = profileKinds(profiles, 'medium');
    expect(profileKinds(profiles, 'low')).toEqual([]);
    const block = { ...line, text: '演示用标识 ' + '0123456789abcdef'.repeat(2) + ' 请保留此消息' };
    expect(chatMasks(layout, [block], 1, kinds)).toEqual([]);
    expect(redactRegions([block], kinds).map((r) => r.kind)).toEqual(['secret']);
    expect(replaceKinds(kinds, CHAT_KINDS, ['avatar'])).toEqual(['avatar', 'secret']);
  });

  it('网址两边有真实留白时保留相邻正文，读取失败时仍按原保护范围遮挡', () => {
    const block = { x: 242, y: 292, width: 284, height: 26, text: '资料在https://example.com查看' };
    const source = {
      width: 640, height: 360,
      pixels: ({ x, width, height }: { x: number; width: number; height: number }) =>
        Uint32Array.from({ length: width * height }, (_, i) => {
          const px = x + i % width;
          const blank = (px >= 300 && px < 307) || (px >= 483 && px < 490);
          return blank || i < width * 4 ? 0xffffffff : 0xff000000;
        }),
    };
    const [url] = redactRegions([block], ['url'], { pixels: source });
    expect(url?.rect.x).toBe(301);
    expect(url!.rect.x + url!.rect.width).toBe(489);
    const failed = { ...source, pixels: () => { throw new Error('unavailable'); } };
    expect(redactRegions([block], ['url'], { pixels: failed })).toEqual(redactRegions([block], ['url']));
  });
});
