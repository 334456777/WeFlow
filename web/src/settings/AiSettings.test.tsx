import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { Profile } from '../api/setup';
import { AiSetting } from './AiSettings';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });

function serve(answer: (method: string, url: string) => Response | undefined) {
  const calls: { method: string; url: string; body?: unknown }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    calls.push({ method, url, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    return answer(method, url) ?? ok({});
  }));
  return calls;
}

/** 按 `config get` 的方式回答设置 `values`。 */
const settings = (values: Record<string, unknown>) => (url: string) =>
  url.startsWith('/api/config/get') ? ok(values[new URL(url, 'http://x').searchParams.get('key')!] ?? null) : undefined;

const PROFILE: Profile = { name: 'default', current: true, wxid: 'wxid_a', dbPath: 'D:/x', decryptKey: true, imageKeys: true, aiKey: true, complete: true };

describe('AI settings', () => {
  it('saves only the AI settings changed, sends the key without ever reading it, and tests the saved ones', async () => {
    const read = settings({ ai_model_api_base_url: 'https://api.example.com/v1', ai_model_api_model: 'm1', ai_model_api_max_tokens: null, ai_insight_enabled: true });
    const calls = serve((_method, url) => {
      if (url === '/insight/test') return json({ success: false, error: { code: 'runtime_error', message: 'HTTP 401 from the model API' } }, 500);
      return read(url);
    });
    const onSaved = vi.fn();
    render(<AiSetting profile={PROFILE} engine={false} onSaved={onSaved} onServe={() => {}} />);
    await act(async () => {});
    expect(calls.every(c => !c.url.includes('ai_model_api_key'))).toBe(true);
    expect((screen.getByLabelText('API Key') as HTMLInputElement).placeholder).toBe('已设置；留空则不修改');
    expect((screen.getByRole('checkbox', { name: '开启 AI 见解' }) as HTMLInputElement).checked).toBe(true);
    // 两者都打开才自动生成：开关和说明灵感引擎是否在运行的一行在「自动生成」同一组
    const auto = screen.getByRole('heading', { name: '自动生成' }).closest('.settings-group')!;
    expect(Array.from(auto.querySelectorAll('.setting-copy h4'), h => h.textContent)).toEqual(['开启 AI 见解', '灵感引擎']);
    const save = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);

    fireEvent.change(screen.getByLabelText('模型'), { target: { value: 'm2' } });
    fireEvent.change(screen.getByLabelText('API Key'), { target: { value: 'sk-new' } });
    // 有修改时要先保存才能测试
    expect((screen.getByRole('button', { name: '测试连接' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(save);
    await act(async () => {});
    expect(calls.filter(c => c.method === 'PUT').map(c => c.body)).toEqual([
      { key: 'ai_model_api_model', value: 'm2' }, { key: 'ai_model_api_key', value: 'sk-new' },
    ]);
    expect(onSaved).toHaveBeenCalled();
    expect((screen.getByLabelText('API Key') as HTMLInputElement).value).toBe('');

    // 显示服务端自己的话，它说明了哪里失败
    fireEvent.click(screen.getByRole('button', { name: '测试连接' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('HTTP 401 from the model API');
  });

  it('keeps what it saved without the spaces around it, so nothing is left to save (#1156)', async () => {
    const calls = serve((_method, url) => settings({ ai_model_api_model: 'm1' })(url));
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;
    fireEvent.change(screen.getByLabelText('模型'), { target: { value: ' m2 ' } });
    fireEvent.click(button('保存'));
    await act(async () => {});
    expect(calls.filter(c => c.method === 'PUT').map(c => c.body)).toEqual([{ key: 'ai_model_api_model', value: 'm2' }]);
    expect((screen.getByLabelText('模型') as HTMLInputElement).value).toBe('m2');
    expect(button('保存').disabled).toBe(true);
    expect(button('测试连接').disabled).toBe(false);
    expect(button('获取模型列表').disabled).toBe(false);
    expect(document.body.textContent).not.toContain('有未保存的修改。');
  });

  it('shows where a question goes in each format, and saves the format chosen', async () => {
    const calls = serve((_method, url) => settings({ ai_model_api_base_url: '', ai_model_api_model: 'm1' })(url));
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    const openai = screen.getByRole('button', { name: /OpenAI 兼容/ });
    const anthropic = screen.getByRole('button', { name: /Anthropic 兼容/ });
    // 没有设置：用 OpenAI 的格式和它的官方地址
    expect(openai.getAttribute('aria-pressed')).toBe('true');
    expect(document.querySelector('.ai-endpoint')?.textContent).toContain('POST https://api.openai.com/v1/chat/completions');

    fireEvent.click(anthropic);
    expect(anthropic.getAttribute('aria-pressed')).toBe('true');
    expect(document.querySelector('.ai-endpoint')?.textContent).toContain('POST https://api.anthropic.com/v1/messages');
    expect((screen.getByLabelText('模型') as HTMLInputElement).placeholder).toBe('例如 claude-opus-5-5');
    fireEvent.change(screen.getByPlaceholderText('https://api.anthropic.com'), { target: { value: 'https://gw.example.com/v1/' } });
    expect(document.querySelector('.ai-endpoint')?.textContent).toContain('POST https://gw.example.com/v1/messages');

    // 选回设置所代表的格式：没有要保存的
    fireEvent.click(openai);
    fireEvent.change(screen.getByPlaceholderText('https://api.openai.com/v1'), { target: { value: '' } });
    expect((screen.getByRole('button', { name: '保存' }) as HTMLButtonElement).disabled).toBe(true);

    fireEvent.click(anthropic);
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(calls.filter(c => c.method === 'PUT').map(c => c.body)).toEqual([{ key: 'ai_model_api_format', value: 'anthropic' }]);
  });

  it('turns on sending the recent messages, and takes only a positive count', async () => {
    const calls = serve((_method, url) => settings({ ai_model_api_model: 'm1' })(url));
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    const sent = screen.getByRole('checkbox', { name: '发送最近的聊天内容' }) as HTMLInputElement;
    const count = screen.getByLabelText('发送的条数') as HTMLInputElement;
    // 默认关闭：模型看不到聊天，条数没有意义，输入框禁用
    expect(sent.checked).toBe(false);
    expect(count.disabled).toBe(true);
    expect(document.body.textContent).toContain('打开的内容会随提问发给模型服务。');
    expect(document.body.textContent).toContain('几乎总是回答没有可说的（SKIP）');

    fireEvent.click(sent);
    expect(count.disabled).toBe(false);
    const save = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement;
    // `config set` 接受的范围
    for (const bad of ['0', '-3', '2.5', 'abc', '1001']) {
      fireEvent.change(count, { target: { value: bad } });
      expect(save.disabled).toBe(true);
    }
    expect(screen.getByText('要填 1 到 1000 的整数。')).toBeTruthy();
    const tokens = screen.getByPlaceholderText('默认 4096');
    for (const bad of ['0', '2000001']) {
      fireEvent.change(tokens, { target: { value: bad } });
      expect(screen.getByText('要填 1 到 2000000 的整数。')).toBeTruthy();
    }
    fireEvent.change(tokens, { target: { value: '' } });
    fireEvent.change(count, { target: { value: '80' } });
    fireEvent.click(save);
    await act(async () => {});
    expect(calls.filter(c => c.method === 'PUT').map(c => c.body)).toEqual([
      { key: 'ai_insight_allow_context', value: 'true' }, { key: 'ai_insight_context_count', value: '80' },
    ]);
  });

  it('chooses the conversations the insights are written for, and saves the list as an array (#1078)', async () => {
    const people = [{ username: 'wxid_a', displayName: '林沐', wechatId: 'linmu' }, { username: 'wxid_b', displayName: '陈屿', wechatId: '' }];
    const read = settings({ ai_model_api_model: 'm1', ai_insight_filter_list: ['wxid_b', 'wxid_gone'] });
    const calls = serve((_method, url) => (url.startsWith('/api/analytics/exclude-candidates') ? ok(people) : read(url)));
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    const box = (name: string) => screen.getByRole('checkbox', { name }) as HTMLInputElement;
    // 选中的在前；其中候选里已经没有的那个显示用户名
    expect(Array.from(document.querySelectorAll('.insight-session-list .checkbox'), c => c.textContent)).toEqual(['陈屿', 'wxid_gone', '林沐']);
    expect(box('陈屿').checked).toBe(true);
    expect(box('林沐').checked).toBe(false);
    expect(document.body.textContent).toContain('只为选中的 2 个私聊写见解。');
    // 按微信号也能找到
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索私聊' }), { target: { value: 'LINMU' } });
    expect(Array.from(document.querySelectorAll('.insight-session-list .checkbox'), c => c.textContent)).toEqual(['林沐']);
    fireEvent.click(box('林沐'));
    fireEvent.click(screen.getByRole('button', { name: '选中的会话除外' }));
    expect(document.body.textContent).toContain('为选中的 3 个以外的所有私聊写见解。');
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(calls.filter(c => c.method === 'PUT').map(c => c.body)).toEqual([
      { key: 'ai_insight_filter_mode', value: 'blacklist' }, { key: 'ai_insight_filter_list', value: '["wxid_b","wxid_gone","wxid_a"]' },
    ]);
  });

  it('warns that an empty list allows none, and unsets what goes back to the default', async () => {
    const read = settings({ ai_model_api_model: 'm1', ai_insight_filter_mode: 'blacklist', ai_insight_filter_list: ['wxid_a'] });
    const calls = serve((_method, url) => (url.startsWith('/api/analytics/exclude-candidates') ? ok([{ username: 'wxid_a', displayName: '林沐', wechatId: '' }]) : read(url)));
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    expect(screen.getByRole('button', { name: '选中的会话除外' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(screen.getByRole('checkbox', { name: '林沐' }));
    fireEvent.click(screen.getByRole('button', { name: '只处理选中的会话' }));
    expect(document.body.textContent).toContain('还没有选会话：灵感引擎不会写见解，「生成见解」只为在灵感信箱里选中的会话写。');
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(calls.filter(c => c.method === 'DELETE').map(c => c.url)).toEqual([
      '/config/unset?key=ai_insight_filter_mode', '/config/unset?key=ai_insight_filter_list',
    ]);
  });

  it('shows what the test found, and offers the models the service lists', async () => {
    serve((_method, url) => {
      if (url === '/insight/test') return ok({ success: true, message: '连接成功', probe: {
        format: 'openai', endpoint: 'https://api.example.com/v1/chat/completions', model: 'm1-2026', reply: '连接成功', durationMs: 1234, retries: 1,
      } });
      if (url === '/insight/models') return ok({ format: 'openai', endpoint: 'https://api.example.com/v1/models', models: [{ id: 'm1' }, { id: 'm2', displayName: 'Model Two' }] });
      return settings({ ai_model_api_base_url: 'https://api.example.com/v1', ai_model_api_model: 'm1' })(url);
    });
    render(<AiSetting profile={PROFILE} engine={false} onSaved={() => {}} onServe={() => {}} />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '测试连接' }));
    await act(async () => {});
    const found = screen.getByRole('status');
    expect(found.textContent).toContain('已连接');
    expect(found.textContent).toContain('m1-2026');
    expect(found.textContent).toContain('1.2 秒');
    expect(found.textContent).toContain('重试 1 次后成功');
    expect(found.textContent).toContain('https://api.example.com/v1/chat/completions');

    fireEvent.click(screen.getByRole('button', { name: '获取模型列表' }));
    await act(async () => {});
    const list = screen.getByRole('group', { name: '服务提供的模型（2 个）' });
    expect(list.querySelector('[aria-pressed="true"]')?.textContent).toBe('m1');
    fireEvent.click(screen.getByRole('button', { name: /m2/ }));
    expect((screen.getByLabelText('模型') as HTMLInputElement).value).toBe('m2');
    expect(list.querySelector('[aria-pressed="true"]')?.textContent).toContain('Model Two');
  });
});
