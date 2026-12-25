import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

import { SECTIONS, sectionOf } from './sections';

const here = dirname(fileURLToPath(import.meta.url));

describe('sectionOf', () => {
  it('分类名、组名、以前的老名字都认', () => {
    for (const s of SECTIONS) expect(sectionOf(s)).toBe(s);
    const old = {
      permissions: 'general',
      network: 'general',
      mcp: 'ai',
      about: 'update',
      popup: 'selection',
      speech: 'translate',
      glossary: 'translate',
      'translate-history': 'translate',
      'ai-chat': 'ai',
      'ai-prompts': 'ai',
      'ai-look': 'ai',
      'record-video': 'record',
      'capture-redact': 'capture',
      'capture-upload': 'capture',
    };
    for (const [id, section] of Object.entries(old)) expect(sectionOf(id)).toBe(section);
  });

  it('不认识的是 null', () => {
    expect(sectionOf('toString')).toBeNull();
    expect(sectionOf('')).toBeNull();
    expect(sectionOf(null)).toBeNull();
  });

  // 漏登记的话那一组照样显示，只是从别处跳不过去，平时很难发现
  it('界面上的每一组都登记了', () => {
    const files = [here, join(here, '..')].flatMap((dir) =>
      readdirSync(dir)
        .filter((name) => name.endsWith('.tsx') && !name.startsWith('._') && name !== 'SyncPage.tsx')
        .map((name) => join(dir, name)),
    );
    const ids = files.flatMap((file) => [...readFileSync(file, 'utf8').matchAll(/<Group\b[^>]*?\bid="([^"]+)"/g)].map((m) => m[1]!));
    expect(ids.length).toBeGreaterThan(20);
    expect(ids.filter((id) => !sectionOf(id))).toEqual([]);
  });
});
