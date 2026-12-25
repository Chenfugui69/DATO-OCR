import { describe, expect, it } from 'vitest';

import { fit, isLong, pastedImages, segmentCount } from './images';

// 这些数和 src-tauri/src/ai/images.rs 的单测是同一组：界面上写的"分几段"要和实际发出去的一样
describe('长图的缩放和分段', () => {
  it('普通图认长边，长图认短边', () => {
    expect(fit(5120, 2880)).toEqual([2048, 1152]);
    expect(fit(640, 400)).toEqual([640, 400]);
    expect(fit(1290, 12000)).toEqual([1290, 12000]);
    expect(fit(2880, 30000)).toEqual([1400, 14583]);
    expect(fit(1000, 60000)).toEqual([257, 15440]);
  });

  it('分几段', () => {
    const parts = (w: number, h: number) => segmentCount(...fit(w, h));
    expect(parts(1290, 12000)).toBe(7);
    expect(parts(2880, 30000)).toBe(8);
    expect(parts(800, 2600)).toBe(3);
    expect(parts(6000, 900)).toBe(5);
    expect(parts(5120, 2880)).toBe(1);
    // 长条但不长：整张就看得清
    expect(parts(300, 1200)).toBe(1);
    expect(isLong(300, 1200)).toBe(true);
    expect(segmentCount(undefined, undefined)).toBe(1);
  });
});

describe('粘贴的是图还是文字', () => {
  const file = (name: string, type: string) => ({ name, type }) as File;
  const paste = (text: string, ...files: File[]) => pasteWith('', text, ...files);
  const pasteWith = (html: string, text: string, ...files: File[]) =>
    pastedImages({ files, getData: (type: string) => (type === 'text/html' ? html : text) } as unknown as DataTransfer);

  it('截图、网页上复制的图：没有文字，收图', () => {
    expect(paste('', file('image.png', 'image/png'))).toHaveLength(1);
  });
  it('表格、文档里复制的：同时有文字，让文字照常粘贴', () => {
    expect(paste('姓名\t数量\n甲\t3', file('image.png', 'image/png'))).toHaveLength(0);
  });
  it('复制的是图片文件：文字就是文件名，收图', () => {
    expect(paste('a.png', file('a.png', 'image/png'))).toHaveLength(1);
    expect(paste('a.png\rb.jpg', file('a.png', 'image/png'), file('b.jpg', 'image/jpeg'))).toHaveLength(2);
    expect(paste('C:\\图\\a.png', file('a.png', 'image/png'))).toHaveLength(1);
  });
  it('Safari 里复制的网页图片：文字是图的网址，收图；表格里填着网址的那一格还是文字', () => {
    const url = 'https://example.com/a.png?w=1200';
    expect(pasteWith(`<img src="${url}">`, url, file('image.png', 'image/png'))).toHaveLength(1);
    expect(pasteWith(`<table><tr><td>${url}</td></tr></table>`, url, file('image.png', 'image/png'))).toHaveLength(0);
    expect(paste(`看这个 ${url}`, file('image.png', 'image/png'))).toHaveLength(0);
    expect(paste(url)).toHaveLength(0);
  });
  it('没有图：什么都不收', () => {
    expect(paste('一段话')).toHaveLength(0);
    expect(paste('a.pdf', file('a.pdf', 'application/pdf'))).toHaveLength(0);
  });
});
