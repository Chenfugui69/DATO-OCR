import { describe, expect, it } from 'vitest';

import { isLocalAiUrl, normalizeAiBaseUrl } from './aiUrl';

describe('normalizeAiBaseUrl', () => {
  it('补上缺的版本号', () => {
    expect(normalizeAiBaseUrl('https://apijing.com', 'openai')).toBe('https://apijing.com/v1');
    expect(normalizeAiBaseUrl('https://apijing.com/', 'openai')).toBe('https://apijing.com/v1');
    expect(normalizeAiBaseUrl('https://openrouter.ai/api', 'openai')).toBe('https://openrouter.ai/api/v1');
  });

  it('已经填到版本号的不动', () => {
    expect(normalizeAiBaseUrl('https://api.openai.com/v1', 'openai')).toBe('https://api.openai.com/v1');
    expect(normalizeAiBaseUrl('https://open.bigmodel.cn/api/paas/v4', 'openai')).toBe('https://open.bigmodel.cn/api/paas/v4');
    expect(normalizeAiBaseUrl('https://dashscope.aliyuncs.com/compatible-mode/v1/', 'openai')).toBe(
      'https://dashscope.aliyuncs.com/compatible-mode/v1',
    );
    expect(normalizeAiBaseUrl('https://generativelanguage.googleapis.com/v1beta/openai', 'openai')).toBe(
      'https://generativelanguage.googleapis.com/v1beta/openai',
    );
  });

  it('整个接口地址贴进来时去掉多的那截', () => {
    expect(normalizeAiBaseUrl('https://api.deepseek.com/v1/chat/completions', 'openai')).toBe('https://api.deepseek.com/v1');
    expect(normalizeAiBaseUrl('https://api.deepseek.com/chat/completions', 'openai')).toBe('https://api.deepseek.com/v1');
  });

  it('补协议头', () => {
    expect(normalizeAiBaseUrl('api.moonshot.cn', 'openai')).toBe('https://api.moonshot.cn/v1');
    expect(normalizeAiBaseUrl('localhost:11434', 'openai')).toBe('http://localhost:11434/v1');
    expect(normalizeAiBaseUrl('172.20.1.5:8000', 'openai')).toBe('http://172.20.1.5:8000/v1');
    expect(normalizeAiBaseUrl('[::1]:8000/v1', 'openai')).toBe('http://[::1]:8000/v1');
  });

  it('Anthropic 填到域名为止', () => {
    expect(normalizeAiBaseUrl('https://api.anthropic.com/v1/messages', 'anthropic')).toBe('https://api.anthropic.com');
    expect(normalizeAiBaseUrl('https://api.anthropic.com/', 'anthropic')).toBe('https://api.anthropic.com');
    expect(normalizeAiBaseUrl('https://proxy.example.com/anthropic/v1', 'anthropic')).toBe('https://proxy.example.com/anthropic');
  });

  it('空的保持空', () => {
    expect(normalizeAiBaseUrl('  ', 'openai')).toBe('');
  });
});

describe('isLocalAiUrl', () => {
  it('本机、局域网', () => {
    for (const url of ['http://localhost:11434/v1', 'LOCALHOST', '127.0.0.1:8080', 'http://0.0.0.0:1', 'http://10.1.2.3', '192.168.1.2:1234', '172.16.0.1', 'http://mac.local:1234', 'http://[::1]:1', 'http://[fd00::1]/v1']) {
      expect(isLocalAiUrl(url), url).toBe(true);
    }
  });

  it('外面的，和只是长得像的', () => {
    for (const url of ['https://api.openai.com/v1', '172.32.0.1', '11.0.0.1', 'https://localhost.example.com', 'https://127.example.com', '10.example.com', 'http://0.0.0.0.example.com', '']) {
      expect(isLocalAiUrl(url), url).toBe(false);
    }
  });
});
