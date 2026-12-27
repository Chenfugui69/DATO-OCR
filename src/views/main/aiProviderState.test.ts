import { describe, expect, it } from 'vitest';

import { AppError } from '@/lib/ipc';
import type { AiProvider, Settings } from '@/lib/types';

import { brandOf } from './aiPresets';
import { aiState, clearGoneModels, defaultTarget, isStockName, isUntouched, modelLabel, nameFromUrl, uniqueName } from './aiProviderState';

const service = (id: string, patch: Partial<AiProvider> = {}): AiProvider => ({
  id,
  name: id,
  kind: 'openai',
  baseUrl: 'https://api.example.com/v1',
  models: ['m1'],
  enabled: true,
  ...patch,
});

describe('一行右边写什么', () => {
  it('缺什么写什么，按填的顺序', () => {
    expect(aiState(service('a', { baseUrl: '', models: [] }), false)).toEqual({ key: 'noUrl', todo: true });
    expect(aiState(service('a', { models: [] }), false)).toEqual({ key: 'noKey', todo: true });
    expect(aiState(service('a', { models: [] }), true)).toEqual({ key: 'noModel', todo: true });
    expect(aiState(service('a'), true)).toEqual({ key: 'ready', todo: false });
  });

  it('停用的只写停用', () => {
    expect(aiState(service('a', { enabled: false, baseUrl: '', models: [] }), false)).toEqual({ key: 'off', todo: false });
  });

  it('存没存过密钥还没查回来时不下结论；地址没填不用等', () => {
    expect(aiState(service('a'), undefined)).toEqual({ key: 'unknown', todo: false });
    expect(aiState(service('a', { baseUrl: '' }), undefined).key).toBe('noUrl');
  });

  it('本机和局域网的服务不用密钥', () => {
    for (const baseUrl of ['http://localhost:11434/v1', 'http://192.168.1.8:1234/v1', 'http://studio.local:1234/v1']) {
      expect(aiState(service('a', { baseUrl }), false).key).toBe('ready');
      expect(aiState(service('a', { baseUrl }), undefined).key).toBe('ready');
    }
  });

  it('Antigravity 看装没装、登没登录', () => {
    const agy = service('a', { kind: 'antigravity', baseUrl: '', models: ['default'] });
    expect(aiState(agy, false).key).toBe('agyChecking');
    // 没查成就别再写「正在检查」：离线模式下根本不会去查
    expect(aiState(agy, false, undefined, new AppError('offline', '已开启完全离线模式'))).toEqual({ key: 'agyOffline', todo: false });
    expect(aiState(agy, false, undefined, new Error('x')).key).toBe('agyFailed');
    expect(aiState(agy, false, { installed: false, version: null, loggedIn: false })).toEqual({ key: 'agyMissing', todo: true });
    expect(aiState(agy, false, { installed: true, version: '1', loggedIn: false })).toEqual({ key: 'agySignedOut', todo: true });
    const ready = { installed: true, version: '1', loggedIn: true };
    expect(aiState(agy, false, ready)).toEqual({ key: 'agyReady', todo: false });
    expect(aiState({ ...agy, models: [] }, false, ready).key).toBe('noModel');
  });
});

// 和后端 ai::resolve 是同一条规则，两边要一起改
describe('哪个是默认', () => {
  const target = (providers: AiProvider[], defaultModel = '') => {
    const t = defaultTarget({ providers, defaultModel });
    return t && `${t.provider.id}/${t.model}`;
  };

  it('选过的还在就是它，模型名里带斜杠也认', () => {
    expect(target([service('a'), service('b')], 'b/m1')).toBe('b/m1');
    expect(target([service('a'), service('b', { models: ['openai/gpt-5'] })], 'b/openai/gpt-5')).toBe('b/openai/gpt-5');
  });

  it('选过的没了、停用了，换第一个开着又有模型的', () => {
    const rest = [service('a', { models: [] }), service('b', { enabled: false }), service('c', { models: ['x', 'y'] })];
    expect(target(rest)).toBe('c/x');
    expect(target(rest, 'b/m1')).toBe('c/x');
    expect(target(rest, 'c/gone')).toBe('c/x');
    expect(target(rest, 'nobody/m1')).toBe('c/x');
  });

  it('一个能用的都没有', () => {
    expect(target([])).toBeNull();
    expect(target([service('a', { enabled: false })], 'a/m1')).toBeNull();
  });
});

describe('删掉之后跟着清', () => {
  const settings = (providers: AiProvider[], spec: string) =>
    ({ ai: { providers, defaultModel: spec, visionModel: spec, }, clipboard: { smartModel: spec } }) as unknown as Settings;
  const specs = (d: Settings) => [d.ai.defaultModel, d.ai.visionModel, d.clipboard.smartModel];

  it('服务没了：三处都清空', () => {
    const d = settings([service('b')], 'a/m1');
    clearGoneModels(d, 'a');
    expect(specs(d)).toEqual(['', '', '']);
  });

  it('只去掉了一个模型：指着别的模型的不动', () => {
    const gone = settings([service('a', { models: ['m2'] })], 'a/m1');
    clearGoneModels(gone, 'a');
    expect(specs(gone)).toEqual(['', '', '']);
    const kept = settings([service('a', { models: ['x/m2'] })], 'a/x/m2');
    clearGoneModels(kept, 'a');
    expect(specs(kept)).toEqual(['a/x/m2', 'a/x/m2', 'a/x/m2']);
  });

  it('别的服务的、停用的不动；id 是前缀的不会误清', () => {
    const other = settings([service('ab')], 'ab/m1');
    clearGoneModels(other, 'a');
    expect(specs(other)).toEqual(['ab/m1', 'ab/m1', 'ab/m1']);
    const off = settings([service('a', { enabled: false })], 'a/m1');
    clearGoneModels(off, 'a');
    expect(specs(off)).toEqual(['a/m1', 'a/m1', 'a/m1']);
  });
});

describe('自动起名', () => {
  it('同一个预设再加：加序号', () => {
    expect(uniqueName('OpenAI', [])).toBe('OpenAI');
    expect(uniqueName('OpenAI', ['OpenAI'])).toBe('OpenAI 2');
    expect(uniqueName('OpenAI', ['OpenAI', 'OpenAI 2'])).toBe('OpenAI 3');
  });

  it('只替换没改过的名字', () => {
    expect(isStockName('自定义服务', '自定义服务')).toBe(true);
    expect(isStockName('自定义服务 2', '自定义服务')).toBe(true);
    expect(isStockName('自定义服务 公司', '自定义服务')).toBe(false);
    expect(isStockName('公司', '自定义服务')).toBe(false);
  });

  it('用域名当名字', () => {
    expect(nameFromUrl('https://api.apijing.com/v1')).toBe('apijing.com');
    expect(nameFromUrl('https://ai.corp.cn/v1')).toBe('ai.corp.cn');
    expect(nameFromUrl('http://localhost:1234/v1')).toBe('localhost:1234');
    expect(nameFromUrl('')).toBe('');
  });

  it('什么都没填才算没动过', () => {
    const empty = service('a', { baseUrl: '', models: [] });
    expect(isUntouched(empty, empty, false)).toBe(true);
    expect(isUntouched(empty, empty, true)).toBe(false);
    expect(isUntouched({ ...empty, models: ['m'] }, empty, false)).toBe(false);
    expect(isUntouched({ ...empty, baseUrl: 'https://a.com/v1' }, empty, false)).toBe(false);
    expect(isUntouched({ ...empty, name: '公司' }, empty, false)).toBe(false);
    expect(isUntouched({ ...empty, kind: 'anthropic' }, empty, false)).toBe(false);
    const agy = { ...empty, kind: 'antigravity' as const };
    expect(isUntouched(agy, agy, false)).toBe(false);
  });

  it('下拉里的模型名：Antigravity 的 default 只写服务', () => {
    expect(modelLabel(service('OpenRouter'), 'openai/gpt-5')).toBe('OpenRouter · openai/gpt-5');
    expect(modelLabel(service('Antigravity', { kind: 'antigravity' }), 'default')).toBe('Antigravity');
    expect(modelLabel(service('Antigravity', { kind: 'antigravity' }), 'gemini-3-pro')).toBe('Antigravity · gemini-3-pro');
  });
});

describe('认是哪一家', () => {
  const brand = (baseUrl: string, kind: AiProvider['kind'] = 'openai') => brandOf({ baseUrl, kind });

  it('看域名，国内国外两套都认', () => {
    expect(brand('https://api.openai.com/v1')).toBe('openai');
    expect(brand('https://api.moonshot.ai/v1')).toBe('kimi');
    expect(brand('https://dashscope-intl.aliyuncs.com/compatible-mode/v1')).toBe('qwen');
    expect(brand('http://localhost:11434/v1')).toBe('ollama');
    expect(brand('', 'antigravity')).toBe('antigravity');
  });

  it('中转站、别的本机服务、长得像的域名都不认', () => {
    expect(brand('https://openai.proxy.example/v1')).toBeNull();
    expect(brand('https://notopenai.com/v1')).toBeNull();
    expect(brand('http://localhost:1234/v1')).toBeNull();
    expect(brand('')).toBeNull();
  });
});
