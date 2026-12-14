import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import TryTask from '../designer/TryTask';
import { SAMPLE_DOCUMENT_ID } from '../designer/agent-api';
import Home from '../home/Home';
import { NAVIGATOR_ID } from '../home/navigator-api';
import { resetConversation } from '../home/conversation-store';
import { ConversationHistory, historyPlace } from './ConversationHistory';

const local = historyPlace({ kind: 'thisComputer' });
const remote = historyPlace({ kind: 'cluster', pending: { name: 'Team cluster', key: 'team-key' } });
const answer = 'The saved answer.\n\n```navigator-card\n{"kind":"task","agent":"web-reader","task":"Read a page"}\n```';
const saved = [[{ message: 'Earlier question', answer, finishedAt: 1_700_000_000_000 }]];
const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn() };

beforeEach(() => { vi.stubGlobal('isTauri', true); });
afterEach(() => { cleanup(); clearMocks(); vi.unstubAllGlobals(); });

test('Chat shows saved text while the AI is disconnected, with no proposal actions or live command', async () => {
  const ipc = vi.fn(() => saved);
  mockIPC(ipc);
  const user = userEvent.setup();
  render(<Home active revision={0} gate={{ kind: 'noModel' }} archivePlace={local} {...handlers} />);
  expect(screen.getByRole('heading', { name: 'Connect the AI first' })).toBeTruthy();
  expect(ipc).not.toHaveBeenCalled();
  await user.click(screen.getByRole('button', { name: 'Chat history Read-only' }));
  await user.click(await screen.findByRole('button', { name: /^Conversation · / }));
  const archive = screen.getByRole('button', { name: 'Chat history Read-only' }).closest('details')!;
  expect(within(archive).getByText('Earlier question')).toBeTruthy();
  expect(within(archive).getByText(/The saved answer/)).toBeTruthy();
  expect(within(archive).queryByRole('button', { name: /create task|reconnect|run again/i })).toBeNull();
  expect(ipc.mock.calls).toEqual([['conversation_history_read', { documentId: undefined, place: { kind: 'thisComputer' } }]]);
});

test('blocked Try a task can clear only its saved document and remembered place, and reports a failed clear', async () => {
  let fail = true;
  let groups = saved;
  const ipc = vi.fn((command: string) => {
    if (command === 'conversation_history_read') return groups;
    if (command === 'conversation_history_clear') {
      if (fail) throw Error('disk failed');
      groups = [];
      return null;
    }
    return { documentId: SAMPLE_DOCUMENT_ID, state: 'ready', busy: false, canSend: true, versions: [], error: null, denied: null, keptOnCluster: false, readOnly: false };
  });
  mockIPC(ipc);
  const user = userEvent.setup();
  render(<TryTask documentId={SAMPLE_DOCUMENT_ID} agentName="web-reader" blocked="Connect the AI first." archivePlace={remote} />);
  await user.click(screen.getByRole('button', { name: 'Try a task history Read-only' }));
  await user.click(await screen.findByRole('button', { name: 'Clear history' }));
  await user.click(screen.getByRole('button', { name: 'Keep history' }));
  expect(ipc.mock.calls.map(([command]) => command)).not.toContain('conversation_history_clear');
  await user.click(screen.getByRole('button', { name: 'Clear history' }));
  await user.click(screen.getByRole('button', { name: 'Clear saved turns' }));
  expect((await screen.findByRole('alert')).textContent).toBe('Bridge couldn’t confirm that history was cleared.');
  fail = false;
  await user.click(screen.getByRole('button', { name: 'Clear history' }));
  await user.click(screen.getByRole('button', { name: 'Clear saved turns' }));
  expect(await screen.findByText('No saved turns for this place.')).toBeTruthy();
  const scope = { documentId: SAMPLE_DOCUMENT_ID, place: { kind: 'rememberedCluster', key: 'team-key' } };
  expect(ipc).toHaveBeenCalledWith('conversation_history_read', scope);
  expect(ipc).toHaveBeenCalledWith('conversation_history_clear', scope);
  expect(ipc.mock.calls.every(([command]) => ['agent_chat_status', 'conversation_history_read', 'conversation_history_clear'].includes(command))).toBe(true);
});

test('a delayed history read cannot carry another place’s text into the current place', async () => {
  let resolve!: (value: unknown) => void;
  mockIPC((_command, args) => (args as { place: { kind: string } }).place.kind === 'thisComputer' ? new Promise(done => { resolve = done; }) : []);
  const user = userEvent.setup();
  const view = render(<ConversationHistory place={local} />);
  await user.click(screen.getByRole('button', { name: 'Chat history Read-only' }));
  view.rerender(<ConversationHistory place={remote} />);
  await user.click(screen.getByRole('button', { name: 'Chat history Read-only' }));
  expect(await screen.findByText('No saved turns for this place.')).toBeTruthy();
  await act(async () => { resolve(saved); });
  expect(screen.queryByRole('button', { name: /^Conversation · / })).toBeNull();
  expect(screen.getByText('No saved turns for this place.')).toBeTruthy();
});

const idleChat = { state: 'ready', busy: false, canSend: true, error: null, denied: null, keptOnCluster: false, readOnly: false };
const completed = { message: 'New question', answer: 'New reply', finishedAt: 1_700_000_001_000 };
const liveTurn = { ...completed, phase: 'Succeeded', tools: [], contextRetained: true, terminationUnconfirmed: false, stopUnconfirmed: false, startedAt: completed.finishedAt - 500 };

test('open Chat history refreshes when an uncertain send is first observed already settled', async () => {
  resetConversation();
  let sent = false;
  const ipc = vi.fn((command: string) => {
    if (command === 'agents_list') return [];
    if (command === 'conversation_history_read') return sent ? [...saved, [completed]] : saved;
    if (command === 'navigator_send') { sent = true; throw Error('reply lost'); }
    return { chat: { ...idleChat, documentId: NAVIGATOR_ID, versions: sent ? [{ turns: [liveTurn] }] : [] }, thinksWith: null, workspaceTooOld: false };
  });
  mockIPC(ipc);
  const user = userEvent.setup();
  render(<Home active revision={0} gate={{ kind: 'ready' }} archivePlace={local} {...handlers} />);
  const summary = screen.getByRole('button', { name: 'Chat history Read-only' });
  await user.click(summary);
  await screen.findByRole('button', { name: /^Conversation · / });
  await user.type(screen.getByRole('textbox', { name: 'Message' }), completed.message);
  const send = screen.getByRole('button', { name: 'Send' });
  await waitFor(() => expect(send.matches(':disabled')).toBe(false));
  await user.click(send);
  expect(await screen.findByText('New reply')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Chat history Read-only' })).toBe(summary);
  await waitFor(() => expect(screen.getAllByRole('button', { name: /^Conversation · / })).toHaveLength(2));
  await user.click(screen.getAllByRole('button', { name: /^Conversation · / })[1]);
  expect(within(summary.closest('details')!).getByText('New reply')).toBeTruthy();
});

test('Chat keeps a pending clear mounted and follows the live composer, not expanded history', async () => {
  resetConversation();
  let rejectClear!: (reason: Error) => void;
  mockIPC(command => {
    if (command === 'agents_list') return [];
    if (command === 'conversation_history_read') return saved;
    if (command === 'conversation_history_clear') return new Promise((_resolve, reject) => { rejectClear = reject; });
    return { chat: { ...idleChat, documentId: NAVIGATOR_ID, versions: command === 'navigator_send' ? [{ turns: [liveTurn] }] : [] }, thinksWith: null, workspaceTooOld: false };
  });
  const user = userEvent.setup();
  render(<main className="page-content"><Home active revision={0} gate={{ kind: 'ready' }} archivePlace={local} {...handlers} /></main>);
  const page = screen.getByRole('main');
  const summary = screen.getByRole('button', { name: 'Chat history Read-only' });
  Object.defineProperties(page, { scrollHeight: { value: 2000 }, clientHeight: { value: 400 } });
  const rect = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const liveEnd = this.previousElementSibling?.classList.contains('nav-composer-dock');
    return new DOMRect(0, liveEnd ? 600 - page.scrollTop : 0, 0, 0);
  });
  try {
    await user.click(summary);
    await user.click(await screen.findByRole('button', { name: /^Conversation · / }));
    await user.click(screen.getByRole('button', { name: 'Clear history' }));
    await user.click(screen.getByRole('button', { name: 'Clear saved turns' }));
    await user.type(screen.getByRole('textbox', { name: 'Message' }), completed.message);
    const send = screen.getByRole('button', { name: 'Send' });
    await waitFor(() => expect(send.matches(':disabled')).toBe(false));
    await user.click(send);
    expect(await screen.findByText('New reply')).toBeTruthy();
    expect(page.scrollTop).toBe(200);
    expect(within(summary.closest('details')!).getByText('Earlier question')).toBeTruthy();
    await act(async () => { rejectClear(Error('disk failed')); });
    expect(screen.getByRole('alert').textContent).toBe('Bridge couldn’t confirm that history was cleared.');
  } finally { rect.mockRestore(); }
});

test('the save warning is separate from the read-only disclosure and does not invite a resend', () => {
  render(<ConversationHistory place={local} saveFailed />);
  expect(screen.getByRole('alert').textContent).toBe('Bridge couldn’t confirm that a settled turn was saved to history.');
  expect(screen.getAllByRole('button').map(button => button.textContent)).toEqual(['Chat history Read-only']);
});
