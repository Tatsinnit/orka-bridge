import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import type { ChatCommand, ChatResult, ChatSnapshot } from './chat-api';
import { useTurn } from './use-turn';

const first = '10000000-0000-4000-8000-000000000001';
const second = '10000000-0000-4000-8000-000000000002';
const idle = (documentId: string): ChatSnapshot => ({ documentId, state: 'ready', busy: false, canSend: true, versions: [{ turns: [] }], error: null, denied: null, keptOnCluster: false, readOnly: false });
afterEach(() => { cleanup(); });

test('a block that arrives while a new conversation is on its way stops the send that follows it', async () => {
  let release!: (value: ChatResult) => void;
  const calls: ChatCommand[] = [];
  const call = vi.fn(async (command: ChatCommand, documentId: string): Promise<ChatResult> => {
    calls.push(command);
    if (command === 'agent_chat_new') return new Promise(resolve => { release = resolve; });
    return { ok: true, snapshot: idle(documentId) };
  });
  const view = renderHook(({ blocked }) => useTurn(first, blocked, { call }), { initialProps: { blocked: undefined as string | undefined } });
  await waitFor(() => expect(view.result.current.snapshot).toBeDefined());
  // As Try a task and Create task do: a new conversation, then the message, from one closure.
  const { act: run } = view.result.current;
  let sent: Promise<boolean | undefined> | undefined;
  await act(async () => { sent = run('agent_chat_new').then(ok => ok ? run('agent_chat_send', 'Read the page.') : ok); });
  // An unsaved instructions edit blocks the agent before the reset replies.
  view.rerender({ blocked: 'Save your edit first.' });
  await act(async () => { release({ ok: true, snapshot: idle(first) }); await sent; });
  expect(await sent).toBeUndefined();
  expect(calls).not.toContain('agent_chat_send');
});

test('another agent forgets a command still on its way, so its own reads and commands run', async () => {
  let release!: (value: ChatResult) => void;
  const calls: [ChatCommand, string][] = [];
  const call = vi.fn(async (command: ChatCommand, documentId: string): Promise<ChatResult> => {
    calls.push([command, documentId]);
    if (command === 'agent_chat_new' && documentId === first) return new Promise(resolve => { release = resolve; });
    return { ok: true, snapshot: idle(documentId) };
  });
  const view = renderHook(({ id }) => useTurn(id, undefined, { call }), { initialProps: { id: first } });
  await waitFor(() => expect(view.result.current.snapshot?.documentId).toBe(first));
  await act(async () => { void view.result.current.act('agent_chat_new'); });
  expect(view.result.current.command).toBe('agent_chat_new');
  // The same hook now follows another agent, as an edited task card does.
  view.rerender({ id: second });
  await waitFor(() => expect(view.result.current.snapshot?.documentId).toBe(second));
  expect(view.result.current.command).toBeUndefined();
  // The first agent's late reply changes nothing here.
  await act(async () => { release({ ok: true, snapshot: idle(first) }); });
  expect(view.result.current.snapshot?.documentId).toBe(second);
  let created: boolean | undefined;
  await act(async () => { created = await view.result.current.act('agent_chat_new'); });
  expect(created).toBe(true);
  expect(calls).toContainEqual(['agent_chat_new', second]);
});

test('a lost send reply is answered by a later send count, even when it ended before any read saw it work', async () => {
  let attempts = 3; let error: ChatSnapshot['error'] = null;
  const call = vi.fn(async (command: ChatCommand, documentId: string): Promise<ChatResult> => {
    if (command === 'agent_chat_send') {
      // Native admits it and its preflight refuses it at once; the reply never arrives.
      attempts += 1; error = 'model';
      return { ok: false, uncertain: true, message: 'Task information could not be confirmed.' };
    }
    return { ok: true, snapshot: { ...idle(documentId), attempts, error } };
  });
  const view = renderHook(() => useTurn(first, undefined, { call }));
  await waitFor(() => expect(view.result.current.snapshot?.attempts).toBe(3));
  await act(async () => { await view.result.current.act('agent_chat_send', 'Read the page.'); });
  // The next read is ready, with no turn and nothing busy, but the count moved: the send was answered.
  await waitFor(() => expect(view.result.current.failed?.message).toBe('Read the page.'), { timeout: 2000 });
  expect(view.result.current.failed?.reason).toBe('Connect the AI in Clusters and check the model in your agent file.');
  expect(view.result.current.awaitingTurn).toBe(false);
});

test('a lost send reply with the count unchanged stays pending: the send may not have arrived yet', async () => {
  const call = vi.fn(async (command: ChatCommand, documentId: string): Promise<ChatResult> => command === 'agent_chat_send'
    ? { ok: false, uncertain: true, message: 'Task information could not be confirmed.' }
    : { ok: true, snapshot: { ...idle(documentId), attempts: 3 } });
  const view = renderHook(() => useTurn(first, undefined, { call }));
  await waitFor(() => expect(view.result.current.snapshot).toBeDefined());
  await act(async () => { await view.result.current.act('agent_chat_send', 'Read the page.'); });
  await new Promise(resolve => setTimeout(resolve, 1200));
  expect(view.result.current.failed).toBeUndefined();
  expect(view.result.current.awaitingTurn).toBe(true);
});
