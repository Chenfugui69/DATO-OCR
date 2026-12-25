import { describe, expect, it } from 'vitest';

import type { TotpAccount } from '@/lib/types';

import { daysLeft, halves, initialOf, leftOf, matches, moved, pagesText, reasonsOf, siteOf } from './totpText';

const account = (issuer: string, name: string, hosts: string[] = []): TotpAccount => ({
  id: 1,
  issuer,
  account: name,
  kind: 'totp',
  digits: 6,
  period: 30,
  hosts,
  apps: [],
  locked: false,
  lastUsedAt: null,
  deletedAt: null,
});

describe('验证码的样子', () => {
  it('分成两半，前面的 0 不丢', () => {
    expect(halves('123456')).toEqual(['123', '456']);
    expect(halves('1234567')).toEqual(['1234', '567']);
    expect(halves('00345678')).toEqual(['0034', '5678']);
  });
  it('圆里的字', () => {
    expect(initialOf('gitHub')).toBe('G');
    expect(initialOf(' 公司邮箱')).toBe('公');
    expect(initialOf('🚀x')).toBe('🚀');
    expect(initialOf('')).toBe('?');
  });
});

describe('siteOf', () => {
  it('网址、带 www 的都收成网站名', () => {
    expect(siteOf('github.com')).toBe('github.com');
    expect(siteOf(' https://www.GitHub.com/login?x=1 ')).toBe('github.com');
    expect(siteOf('localhost:3000')).toBe('localhost');
    expect(siteOf('192.168.1.1:8443')).toBe('192.168.1.1');
    expect(siteOf('例子.中国')).toBe('xn--fsqu00a.xn--fiqs8s');
  });
  it('不像网站的不收', () => {
    for (const bad of ['', '  ', 'github', 'git hub.com', 'https://', '.com', 'a.b', 'github.']) expect(siteOf(bad), bad).toBeNull();
  });
});

it('搜索看服务、账号、网站，几个词都要有', () => {
  const a = account('GitHub', 'octocat', ['github.com']);
  for (const hit of ['git', 'OCTO', 'github.com', 'git octo', 'octo  git']) expect(matches(a, hit), hit).toBe(true);
  for (const miss of ['google', 'git google']) expect(matches(a, miss), miss).toBe(false);
});

it('倒计时从整点起算', () => {
  expect(leftOf(30, 0)).toBe(1);
  expect(leftOf(30, 15_000)).toBe(0.5);
  expect(leftOf(30, 45_000)).toBe(0.5);
  expect(leftOf(60, 45_000)).toBe(0.25);
});

it('最近删除还剩几天', () => {
  const now = 1_800_000_000_000;
  expect(daysLeft(now, now)).toBe(30);
  expect(daysLeft(now - 1.5 * 86_400_000, now)).toBe(29);
  expect(daysLeft(now - 40 * 86_400_000, now)).toBe(1);
});

it('少了第几张', () => {
  expect(pagesText([2], '、')).toBe('2');
  expect(pagesText([1, 3], '、')).toBe('1、3');
  expect(pagesText([1, 2], ', ')).toBe('1, 2');
  expect(pagesText([1, 3, 4, 5, 8, 9], ', ')).toBe('1, 3–5, 8, 9');
});

it('没认出来的原因，一样的只说一次', () => {
  expect(reasonsOf([])).toEqual([]);
  expect(reasonsOf([{ name: 'a.png', why: 'noCode' }, { name: 'b.png', why: 'noCode' }, { name: 'c.txt', why: 'notImage' }])).toEqual(['noCode', 'notImage']);
});

it('换位置', () => {
  expect(moved([1, 2, 3], 0, 2)).toEqual([2, 3, 1]);
  expect(moved([1, 2, 3], 2, 1)).toEqual([1, 3, 2]);
});
