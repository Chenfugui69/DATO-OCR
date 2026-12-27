import { describe, expect, it } from 'vitest';

import { isFilePicture, needsFilePicture, pictureCaption } from './filePicture';

const file = {
  type: 'files' as const,
  files: ['C:\\Temp\\微信图片.JpEg'],
  concealed: false,
  thumbPath: null,
};

describe('剪贴板图片文件预览', () => {
  it('单个图片文件缺缩略图时才补图，缓存后不再读取原文件', () => {
    expect(needsFilePicture(file)).toBe(true);
    expect(isFilePicture(file)).toBe(false);
    for (const thumbPath of ['clipboard/one.thumb.jpg', 'clipboard/two.gif']) {
      const saved = { ...file, thumbPath };
      expect(needsFilePicture(saved)).toBe(false);
      expect(isFilePicture(saved)).toBe(true);
    }
  });

  it('空记录、混合文件、非图片和网络路径不读取原文件', () => {
    for (const files of [
      [], ['one.png', 'note.txt'], ['a.png', 'b.png'], ['image.jpg.lnk'],
      ['\\\\server\\share\\x.jpg'], ['//server/share/x.png'], ['\\\\?\\C:\\img.png'],
      ['C:\\..\\outside.jpg'], ['C:\\img.png:stream.jpg'], ['.\\temp.jpg'], ['C:temp.jpg'],
    ]) {
      expect(needsFilePicture({ ...file, files })).toBe(false);
    }
  });

  it('访达里文件名带斜杠的，路径里存成冒号，照样是本机的图', () => {
    for (const path of ['/Users/x/Pictures/2026:12:10 活动.png', '/tmp/a:b:c:d.JPG']) {
      expect(needsFilePicture({ ...file, files: [path] })).toBe(true);
    }
    for (const path of ['/Users/x/../y/a.png', 'C:\\a:b:c.png']) {
      expect(needsFilePicture({ ...file, files: [path] })).toBe(false);
    }
  });

  it('微信的无后缀文件、临时文件和缓存文件可以按需补图', () => {
    for (const name of ['wx_0138', 'wx_0138.tmp', 'wx_0138.DAT', 'wx_0138.cache']) {
      const entry = { ...file, files: ['C:\\Temp\\' + name] };
      expect(needsFilePicture(entry)).toBe(false);
      expect(needsFilePicture({ ...entry, sourceApp: 'Weixin.exe' })).toBe(true);
      expect(needsFilePicture({ ...entry, sourceApp: '微信' })).toBe(true);
      expect(isFilePicture({ ...entry, thumbPath: 'clipboard/chat.thumb.jpg' })).toBe(true);
    }
    expect(needsFilePicture({ ...file, files: ['D:\\xwechat_files\\test\\cache\\xyz'] })).toBe(true);
    expect(needsFilePicture({ ...file, files: ['D:\\xwechat_files\\test\\note.txt'], sourceApp: '微信' })).toBe(false);
    expect(needsFilePicture({ ...file, remote: true })).toBe(false);
  });

  it('隐藏内容不请求或展示预览', () => {
    expect(needsFilePicture({ ...file, concealed: true })).toBe(false);
    expect(isFilePicture({ ...file, concealed: true, thumbPath: 'clipboard/one.jpg' })).toBe(false);
  });
});

describe('图片文件卡片的简短标签', () => {
  const picture = {
    ...file, width: 1080, height: 2340, sourceApp: 'Weixin.exe', thumbPath: 'clipboard/abc.thumb.jpg',
  };

  it('自动文件名用格式和原图尺寸代替，悬停保留原名，不改路径或粘贴记录', () => {
    for (const name of [
      'a123456789abcdef9876543210abcdef.jpg',
      '0123abc4-d567-8901-2345-6789abcdef01 (2).JPG',
      '微信图片_20261030093021.jpg',
      'mmexport1701001210234.jpg',
    ]) {
      const path = 'C:\\Temp\\' + name;
      const entry = { ...picture, files: [path] };
      expect(pictureCaption(entry, '图片')).toEqual({ name, label: 'JPG · 1080 × 2340' });
      expect(entry.files).toEqual([path]);
    }
  });

  it('缺少信息时不拿缓存缩略图的后缀或大小充当原图格式和尺寸', () => {
    const temp = { ...picture, files: ['D:\\Temp\\maybe.dat'] };
    expect(pictureCaption(temp, '图片')?.label).toBe('1080 × 2340');
    const pending = { ...temp, thumbPath: null, width: null, height: null };
    expect(pictureCaption(pending, '图片')?.label).toBe('图片');
    const files = ['D:\\Temp\\0123456789abcdef.png'];
    expect(pictureCaption({ ...pending, files }, '图片')?.label).toBe('PNG');
  });

  it('保留可读名称，多文件和隐藏记录不给悬停提示', () => {
    const name = '产品设计讨论-最终效果导出图.2026.12.10.png';
    const entry = { ...picture, files: ['/tmp/' + name] };
    expect(pictureCaption(entry, '图片')).toEqual({ name, label: name });
    expect(pictureCaption({ ...entry, concealed: true }, '图片')).toBeNull();
    expect(pictureCaption({ ...entry, files: ['/tmp/x.jpg', '/tmp/y.jpg'] }, '图片')).toBeNull();
  });
});
