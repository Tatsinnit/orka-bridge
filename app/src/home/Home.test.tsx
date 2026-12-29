import { readFileSync } from 'node:fs';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { SAMPLE_DOCUMENT_ID } from '../designer/agent-api';
import { conversationState, resetConversation, updateConversation } from './conversation-store';
import Home, { type NavigatorGate } from './Home';
import { NAVIGATOR_ID } from './navigator-api';
import tests from '../../src-tauri/example-agent/web-reader.agent.test.md?raw';

type Turn = { message: string; answer: string | null; phase: string; tools: { name: string; callId: string; phase: string }[]; contextRetained: boolean; terminationUnconfirmed: boolean; stopUnconfirmed: boolean; startedAt: number; finishedAt: number | null; historySaveFailed?: boolean };
const turn = (message: string, answer: string | null, extra: Partial<Turn> = {}): Turn => ({ message, answer, phase: answer === null ? 'Running' : 'Succeeded', tools: [], contextRetained: false,
  terminationUnconfirmed: false, stopUnconfirmed: false, startedAt: 1_700_000_000_000, finishedAt: null, ...extra });
const card = (value: unknown) => '```navigator-card\n' + JSON.stringify(value) + '\n```';
const webReader = '---\nname: web-reader\ndescription: Answers from the web page named in the request\nmodel: gpt-5.6-terra\nkmx:\n  schemaVersion: 1\n  runtime: orka\n  tools: []\n---\nRead pages.';

// `refuse`: navigator_send throws this native error. `settle`: it is accepted, then ends with this error and no turn.
let nav: { turns: Turn[]; busy: boolean; state: string; error: string | null; cluster?: boolean; tooOld?: boolean; refuse?: string; settle?: string; denied?: string | null; model?: string };
let task: { turns: Turn[]; busy: boolean };
const calls: { command: string; args: Record<string, unknown> }[] = [];
const navSnapshot = () => ({ chat: { documentId: NAVIGATOR_ID, state: nav.state, busy: nav.busy, canSend: !nav.busy, versions: [{ turns: nav.turns }], error: nav.error, denied: nav.denied ?? null, keptOnCluster: false, readOnly: false }, thinksWith: nav.cluster ? { kind: 'cluster', model: 'fixture-model' } : { kind: 'copilot', model: nav.model ?? 'gpt-5.6-terra' }, workspaceTooOld: !!nav.tooOld });
beforeEach(() => {
  resetConversation(); calls.length = 0;
  nav = { turns: [], busy: false, state: 'ready', error: null }; task = { turns: [], busy: false };
  vi.stubGlobal('isTauri', true);
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    switch (command) {
      case 'agents_list': return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
      case 'agent_open': return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
      case 'navigator_status': case 'navigator_reconnect': return navSnapshot();
      case 'navigator_send': {
        if (nav.refuse) throw nav.refuse;
        nav.cluster = 'targetId' in args;
        if (nav.settle) {
          const error = nav.settle; nav.busy = true; nav.state = 'preparing';
          const reply = navSnapshot();
          setTimeout(() => { nav.busy = false; nav.state = 'ready'; nav.error = error; nav.denied = error === 'permission' ? 'createAgents' : null; }, 0);
          return reply;
        }
        nav.turns.push(turn(String(args.message), null)); nav.busy = true; nav.state = 'working'; return navSnapshot();
      }
      case 'navigator_stop': nav.turns.at(-1)!.terminationUnconfirmed = true; nav.busy = false; nav.state = 'ready'; return navSnapshot();
      case 'navigator_new': return navSnapshot();
      case 'agent_chat_status': case 'agent_chat_new': return { documentId: args.documentId, state: task.busy ? 'working' : 'ready', busy: task.busy, canSend: !task.busy, versions: [{ turns: task.turns }], error: null, denied: null, keptOnCluster: false, readOnly: false };
      case 'agent_chat_send':
        task.turns.push(turn(String(args.message), null, { phase: 'Pending', startedAt: Date.now() })); task.busy = true;
        return { documentId: args.documentId, state: 'working', busy: true, canSend: false, versions: [{ turns: task.turns }], error: null, denied: null, keptOnCluster: false, readOnly: false };
      default: throw Error(`unexpected ${command}`);
    }
  });
});
afterEach(() => { cleanup(); clearMocks(); vi.unstubAllGlobals(); });

const ready: NavigatorGate = { kind: 'ready' };
function home(gate: NavigatorGate = ready, extra: { blockedFor?: (id: string) => string | undefined; draft?: { id: number; text: string } } = {}) {
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn(), onManageClusters: vi.fn() };
  render(<main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} {...extra} /></main>);
  return handlers;
}

test('an empty conversation offers the message box and starters, and sends to the Navigator', async () => {
  const user = userEvent.setup(); home();
  expect(screen.getByRole('main', { name: 'What do you want done?' })).toBeTruthy();
  expect(screen.getByText('The Navigator explains Orka and sets things up with you. Nothing is created until you confirm a card.')).toBeTruthy();
  expect(await screen.findByText('gpt-5.6-terra', { exact: false })).toBeTruthy();
  const starters = screen.getByRole('group', { name: 'Or start with' });
  expect(within(starters).getAllByRole('button').map(button => button.textContent)).toEqual(['Create a task', 'Summarize releases', 'Set up an agent', 'How tests work', 'Explain Orka to me']);
  // Every starter is something the Navigator can do here; it can't set up a repository monitor or write a charter yet.
  expect(starters.textContent).not.toMatch(/Watch a repo|charter/);
  await user.type(screen.getByRole('textbox', { name: 'Message' }), 'What is a Session?');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args).toEqual({ message: 'What is a Session?' }));
  expect(await screen.findByText('Thinking…')).toBeTruthy();
  // The page keeps its name once the headline gives way to the conversation.
  expect(screen.getByRole('main', { name: 'What do you want done?' })).toBeTruthy();
  // While it thinks, Send becomes Stop.
  await user.click(screen.getByRole('button', { name: 'Stop' }));
  expect(calls.some(call => call.command === 'navigator_stop')).toBe(true);
  expect(await screen.findByText('Stopped. Nothing was created or changed.')).toBeTruthy();
});

test('a starter fills and focuses the composer without sending, then explicit Send uses the editable text', async () => {
  const user = userEvent.setup(); home();
  const starter = await screen.findByRole('button', { name: 'Explain Orka to me' });
  await waitFor(() => expect(starter.matches(':disabled')).toBe(false));
  const before = calls.filter(call => call.command === 'navigator_send');
  await user.click(starter);
  const field = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Message' });
  expect(field.value).toBe('I’m new to Orka. What is a Task, and how is it different from an agent?');
  expect(document.activeElement).toBe(field);
  expect(calls.filter(call => call.command === 'navigator_send')).toEqual(before);
  await user.type(field, ' Please keep it short.');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args).toEqual({
    message: 'I’m new to Orka. What is a Task, and how is it different from an agent? Please keep it short.',
  }));
});

test('holding Enter on a starter only fills the composer; a fresh Enter sends it', async () => {
  const user = userEvent.setup(); home();
  const starter = await screen.findByRole('button', { name: 'Explain Orka to me' });
  await waitFor(() => expect(starter.matches(':disabled')).toBe(false));
  starter.focus();
  await user.keyboard('{Enter>}');
  const field = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Message' });
  const message = 'I’m new to Orka. What is a Task, and how is it different from an agent?';
  expect(document.activeElement).toBe(field);
  // The held key repeats in the field it moved to: it neither sends nor adds a line.
  expect(fireEvent.keyDown(field, { key: 'Enter', repeat: true })).toBe(false);
  expect(field.value).toBe(message);
  expect(calls.some(call => call.command === 'navigator_send')).toBe(false);
  await user.keyboard('{/Enter}{Enter}');
  await waitFor(() => expect(calls.filter(call => call.command === 'navigator_send').map(call => call.args)).toEqual([{ message }]));
});

test('a reply that failed says nothing changed and can be asked again', async () => {
  nav.turns = [turn('Hello', null, { phase: 'Failed' })];
  const user = userEvent.setup(); const { onOpenPage } = home();
  const failed = await screen.findByRole('article', { name: 'The Navigator couldn’t answer' });
  expect(within(failed).getByText('The model did not respond. Nothing was created or changed.')).toBeTruthy();
  await user.click(within(failed).getByRole('button', { name: 'Check the AI connection' }));
  expect(onOpenPage).toHaveBeenCalledWith('Clusters');
  await user.click(within(failed).getByRole('button', { name: 'Try again' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args.message).toBe('Hello'));
});

test('a proposed task runs on the chosen saved agent only after Create task', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  const user = userEvent.setup(); home();
  const proposed = await screen.findByRole('article', { name: 'Proposed task' });
  expect(within(proposed).getByText('Not created')).toBeTruthy();
  expect(await within(proposed).findByText('the agent’s test: Copies the checksum from the page')).toBeTruthy();
  expect(within(proposed).getByText('Answers from the web page named in the request', { exact: false })).toBeTruthy();
  expect(calls.some(call => call.command === 'agent_chat_send')).toBe(false);
  await waitFor(() => expect(within(proposed).getByRole('button', { name: 'Create task' }).matches(':disabled')).toBe(false));
  await user.click(within(proposed).getByRole('button', { name: 'Create task' }));
  await waitFor(() => expect(calls.filter(call => ['agent_chat_new', 'agent_chat_send'].includes(call.command)).map(call => [call.command, call.args])).toEqual([
    ['agent_chat_new', { documentId: SAMPLE_DOCUMENT_ID }], ['agent_chat_send', { documentId: SAMPLE_DOCUMENT_ID, message: question }],
  ]));
  const running = await screen.findByRole('article', { name: 'Task web-reader: Running' });
  expect(within(running).getByRole('list', { name: 'Phases' }).textContent).toContain('Finalizing');
  expect(screen.getByText('Created. It is running on this computer.')).toBeTruthy();
});

test('Designer\'s reason an agent can\'t take a task holds the card', async () => {
  nav.turns = [turn('Q', card({ kind: 'task', agent: 'web-reader', task: 'Read it' }))];
  home(ready, { blockedFor: id => id === SAMPLE_DOCUMENT_ID ? 'Wait for your changes in Designer to save.' : undefined });
  const proposed = await screen.findByRole('article', { name: 'Proposed task' });
  expect(within(proposed).getByText('Wait for your changes in Designer to save.')).toBeTruthy();
  expect(within(proposed).getByRole('button', { name: 'Create task' }).matches(':disabled')).toBe(true);
});

test('two saved agents with the proposed name run neither until Edit chooses one, by its location', async () => {
  const other = '2b2b93c4-375c-4815-9717-39852a96e413';
  const question = 'Read https://example.com';
  nav.turns = [turn(question, `Here.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: '/bridge/web-reader.agent.md', available: true }, { id: other, name: 'web-reader', path: '/team/web-reader.agent.md', available: true }];
    if (command === 'agent_open') return { documentId: args.documentId, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    if (command === 'agent_chat_status' || command === 'agent_chat_new') return { documentId: args.documentId, state: 'ready', busy: false, canSend: true, versions: [{ turns: [] }], error: null, denied: null, keptOnCluster: false, readOnly: false };
    if (command === 'agent_chat_send') return { documentId: args.documentId, state: 'working', busy: true, canSend: false, versions: [{ turns: [turn(question, null, { phase: 'Pending', startedAt: Date.now() })] }], error: null, denied: null, keptOnCluster: false, readOnly: false };
    throw Error(`unexpected ${command}`);
  });
  const user = userEvent.setup(); home();
  const proposed = await screen.findByRole('article', { name: 'Proposed task' });
  expect(await within(proposed).findByText('More than one saved agent is named web-reader. Choose one with Edit.')).toBeTruthy();
  expect(within(proposed).getByRole('button', { name: 'Create task' }).matches(':disabled')).toBe(true);
  await user.click(within(proposed).getByRole('button', { name: 'Edit' }));
  const editing = await screen.findByRole('article', { name: 'Proposed task' });
  const picker = within(editing).getByRole('combobox', { name: 'Agent' });
  expect([...(picker as HTMLSelectElement).options].map(option => option.textContent)).toEqual(['Choose an agent', 'web-reader (/bridge/web-reader.agent.md)', 'web-reader (/team/web-reader.agent.md)']);
  await user.selectOptions(picker, other);
  await user.click(within(editing).getByRole('button', { name: 'Save changes' }));
  const chosen = await screen.findByRole('article', { name: 'Proposed task' });
  expect(within(chosen).getByText('(/team/web-reader.agent.md)', { exact: false })).toBeTruthy();
  const create = within(chosen).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  await waitFor(() => expect(calls.filter(call => ['agent_chat_new', 'agent_chat_send'].includes(call.command)).map(call => call.args.documentId)).toEqual([other, other]));
});

test('a saved agent with no instructions holds the card, whichever agent Designer has open', async () => {
  const question = 'Read https://example.com';
  nav.turns = [turn(question, `Here.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_open') return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader.replace('Read pages.', ''), tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    if (command === 'agent_chat_status') return { documentId: args.documentId, state: 'ready', busy: false, canSend: true, versions: [{ turns: [] }], error: null, denied: null, keptOnCluster: false, readOnly: false };
    throw Error(`unexpected ${command}`);
  });
  home(ready, { blockedFor: () => undefined });
  const proposed = await screen.findByRole('article', { name: 'Proposed task' });
  expect(await within(proposed).findByText('Write instructions in Agent view before trying a task.')).toBeTruthy();
  expect(within(proposed).getByRole('button', { name: 'Create task' }).matches(':disabled')).toBe(true);
});

test('Edit changes the proposal before anything is created', async () => {
  nav.turns = [turn('Q', card({ kind: 'task', agent: 'web-reader', task: 'Old task' }))];
  const user = userEvent.setup(); home();
  await user.click(await screen.findByRole('button', { name: 'Edit' }));
  const editing = screen.getByRole('article', { name: 'Proposed task' });
  expect(within(editing).getByText('Editing')).toBeTruthy();
  const field = within(editing).getByRole('textbox', { name: 'Task' });
  await user.clear(field); await user.type(field, 'New task');
  await user.click(within(editing).getByRole('button', { name: 'Save changes' }));
  expect(await screen.findByText('New task')).toBeTruthy();
  expect(calls.some(call => call.command === 'agent_chat_send')).toBe(false);
});

test('only the newest proposal can act; an older one stays Not created', async () => {
  nav.turns = [turn('A', card({ kind: 'task', agent: 'web-reader', task: 'First' })), turn('B', card({ kind: 'task', agent: 'web-reader', task: 'Second' }), { startedAt: 1_700_000_001_000 })];
  home();
  const cards = await screen.findAllByRole('article', { name: 'Proposed task' });
  expect(cards).toHaveLength(2);
  expect(within(cards[0]).queryByRole('button', { name: 'Create task' })).toBeNull();
  expect(within(cards[1]).getByRole('button', { name: 'Create task' })).toBeTruthy();
});

test('a block that fails validation is shown as text and offers nothing', async () => {
  nav.turns = [turn('Q', 'Here.\n\n```navigator-card\n{"kind":"monitor","repo":"x"}\n```')];
  home();
  expect(await screen.findByText('{"kind":"monitor","repo":"x"}', { exact: false })).toBeTruthy();
  expect(screen.queryByRole('article')).toBeNull();
});

test('an agent card writes an ordinary agent file on the Navigator’s model only after Create agent', async () => {
  const draft = { kind: 'agent', name: 'issue-summary', description: 'Summarises new issues', instructions: 'Read each issue.', tools: ['web_fetch'] };
  nav.turns = [turn('Q', `A first draft.\n\n${card(draft)}`)];
  // The connected AI offers the model the Navigator thinks with, not Bridge's built-in default.
  nav.model = 'gpt-6.1-terra';
  let created = '';
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command === 'navigator_status') return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_create') return '1b2b93c4-375c-4815-9717-39852a96e412';
    if (command === 'agent_open') return { documentId: '1b2b93c4-375c-4815-9717-39852a96e412', name: 'issue-summary', agent: '---\nname: issue-summary\ndescription: ""\nmodel: gpt-5.6-terra\nkmx:\n  schemaVersion: 1\n  runtime: orka\n  tools: []\n---\n', tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    if (command === 'agent_save') { created = String(args.content); return { documentId: args.documentId, name: 'issue-summary', agent: created, tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'c'.repeat(64), tests: 'b'.repeat(64) } }; }
    throw Error(`unexpected ${command}`);
  });
  const user = userEvent.setup(); const { onAgentCreated, onOpenAgent } = home();
  const proposed = await screen.findByRole('article', { name: 'Proposed agent' });
  const thinks = 'gpt-6.1-terra, the model the Navigator thinks with. You can change it in Designer.';
  await waitFor(() => expect(within(proposed).getByText('Thinks with').nextElementSibling?.textContent).toBe(thinks));
  expect(calls.some(call => call.command === 'agent_create')).toBe(false);
  await user.click(within(proposed).getByRole('button', { name: 'Create agent' }));
  const done = await screen.findByRole('article', { name: 'Agent issue-summary: Created' });
  expect(calls.find(call => call.command === 'agent_create')?.args).toEqual({ name: 'issue-summary', model: 'gpt-6.1-terra' });
  expect(within(done).getByText('Thinks with').nextElementSibling?.textContent).toBe(thinks);
  expect(created).toContain('description: "Summarises new issues"');
  expect(created).toContain('Read each issue.');
  expect(created).toContain('web_fetch');
  expect(onAgentCreated).toHaveBeenCalled();
  await user.click(within(done).getByRole('button', { name: 'Open in Designer' }));
  expect(onOpenAgent).toHaveBeenCalledWith('1b2b93c4-375c-4815-9717-39852a96e412');
});

test('an agent card naming a saved agent offers that agent, to open or to give a task, instead of a second create', async () => {
  const draft = { kind: 'agent', name: 'web-reader', description: 'Reads pages', instructions: 'Read the page.', tools: ['web_fetch'] };
  nav.turns = [turn('Q', `A first draft.\n\n${card(draft)}`)];
  const user = userEvent.setup(); const { onOpenAgent } = home();
  const proposed = await screen.findByRole('article', { name: 'Proposed agent' });
  await waitFor(() => expect(within(proposed).getByText('You already have an agent named web-reader. Open it, give it a task, or choose another name with Edit.')).toBeTruthy());
  expect(within(proposed).queryByRole('button', { name: 'Create agent' })).toBeNull();
  await user.click(within(proposed).getByRole('button', { name: 'Open in Designer' }));
  expect(onOpenAgent).toHaveBeenCalledWith(SAMPLE_DOCUMENT_ID);
  await user.click(within(proposed).getByRole('button', { name: 'Give it a task' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args.message).toBe('I want to give my agent web-reader a task.'));
  expect(calls.some(call => call.command === 'agent_create')).toBe(false);
});

test('an agent created after switching places is recorded in the conversation it was proposed in', async () => {
  const draft = { kind: 'agent', name: 'issue-summary', description: 'Summarises new issues', instructions: 'Read each issue.', tools: [] };
  const places: Record<string, Turn[]> = { '': [turn('Q', `A first draft.\n\n${card(draft)}`)], [cluster.targetId]: [turn('Q', `A first draft.\n\n${card(draft)}`)] };
  let release!: () => void;
  const created = new Promise<void>(resolve => { release = resolve; });
  mockIPC(async (command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    const key = typeof args.targetId === 'string' ? args.targetId : '';
    if (command.startsWith('navigator_')) return { chat: { documentId: NAVIGATOR_ID, state: 'ready', busy: false, canSend: true, versions: [{ turns: places[key] }], error: null, denied: null, keptOnCluster: false, readOnly: false }, thinksWith: null, workspaceTooOld: false };
    if (command === 'agents_list') return [];
    if (command === 'agent_create') { await created; return '1b2b93c4-375c-4815-9717-39852a96e412'; }
    if (command === 'agent_open') return { documentId: '1b2b93c4-375c-4815-9717-39852a96e412', name: 'issue-summary', agent: '---\nname: issue-summary\nmodel: gpt-5.6-terra\nkmx:\n  schemaVersion: 1\n  runtime: orka\n---\n', tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    if (command === 'agent_save') return { documentId: args.documentId, name: 'issue-summary', agent: String(args.content), tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'c'.repeat(64), tests: 'b'.repeat(64) } };
    throw Error(`unexpected ${command}`);
  });
  const user = userEvent.setup();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  const view = (gate: NavigatorGate) => <main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} /></main>;
  const { rerender } = render(view(ready));
  await user.click(within(await screen.findByRole('article', { name: 'Proposed agent' })).getByRole('button', { name: 'Create agent' }));
  // The person switches to the cluster while the file is still being written.
  rerender(view({ kind: 'ready', place: cluster }));
  expect(await screen.findByRole('article', { name: 'Proposed agent' })).toBeTruthy();
  release();
  await waitFor(() => expect(conversationState().cards).toEqual({}));
  await new Promise(resolve => setTimeout(resolve, 50));
  // The cluster's own proposal is untouched; the one on this computer is the one created.
  expect(screen.getByRole('article', { name: 'Proposed agent' })).toBeTruthy();
  expect(conversationState().cards).toEqual({});
  rerender(view(ready));
  expect(await screen.findByRole('article', { name: 'Agent issue-summary: Created' })).toBeTruthy();
});

// An agent card proposed on this computer, with an empty conversation on the cluster, so switching unmounts the card.
function agentIPC(native: { created?: Promise<void>; saveFails?: boolean } = {}) {
  const draft = { kind: 'agent', name: 'issue-summary', description: 'Summarises new issues', instructions: 'Read each issue.', tools: [] };
  const places: Record<string, Turn[]> = { '': [turn('Q', `A first draft.\n\n${card(draft)}`)], [cluster.targetId]: [] };
  mockIPC(async (command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    const key = typeof args.targetId === 'string' ? args.targetId : '';
    if (command.startsWith('navigator_')) return { chat: { documentId: NAVIGATOR_ID, state: 'ready', busy: false, canSend: true, versions: [{ turns: places[key] }], error: null, denied: null, keptOnCluster: false, readOnly: false }, thinksWith: null, workspaceTooOld: false };
    if (command === 'agents_list') return [];
    if (command === 'agent_create') { await native.created; return '1b2b93c4-375c-4815-9717-39852a96e412'; }
    if (command === 'agent_open') return { documentId: '1b2b93c4-375c-4815-9717-39852a96e412', name: 'issue-summary', agent: '---\nname: issue-summary\nmodel: gpt-5.6-terra\nkmx:\n  schemaVersion: 1\n  runtime: orka\n---\n', tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    if (command === 'agent_save') {
      if (native.saveFails) throw Error('The agent file could not be saved.');
      return { documentId: args.documentId, name: 'issue-summary', agent: String(args.content), tests: '---\nschemaVersion: 1\n---\n', source: { agent: 'c'.repeat(64), tests: 'b'.repeat(64) } };
    }
    throw Error(`unexpected ${command}`);
  });
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  return (gate: NavigatorGate) => <main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} /></main>;
}

test('an agent card that remounts while its file is being created offers nothing until creation settles', async () => {
  let release!: () => void;
  const view = agentIPC({ created: new Promise<void>(resolve => { release = resolve; }) });
  const user = userEvent.setup();
  const { rerender } = render(view(ready));
  await user.click(within(await screen.findByRole('article', { name: 'Proposed agent' })).getByRole('button', { name: 'Create agent' }));
  // The person switches to the cluster and back while the file is still being created.
  rerender(view({ kind: 'ready', place: cluster }));
  await waitFor(() => expect(screen.queryByRole('article', { name: 'Proposed agent' })).toBeNull());
  rerender(view(ready));
  const again = await screen.findByRole('article', { name: 'Proposed agent' });
  for (const name of ['Create agent', 'Edit', 'Cancel']) expect(within(again).getByRole('button', { name }).matches(':disabled')).toBe(true);
  release();
  expect(await screen.findByRole('article', { name: 'Agent issue-summary: Created' })).toBeTruthy();
  expect(calls.filter(call => call.command === 'agent_create')).toHaveLength(1);
});

test('an agent card that doesn’t know the Navigator’s model names Bridge’s default without claiming it runs', async () => {
  const view = agentIPC();
  const user = userEvent.setup();
  render(view(ready));
  const proposed = await screen.findByRole('article', { name: 'Proposed agent' });
  expect(within(proposed).getByText('Thinks with').nextElementSibling?.textContent).toBe('Bridge’s default model, GPT-5.6 Terra. Choose a model your AI offers in Designer.');
  await user.click(within(proposed).getByRole('button', { name: 'Create agent' }));
  await screen.findByRole('article', { name: 'Agent issue-summary: Created' });
  expect(calls.find(call => call.command === 'agent_create')?.args).toEqual({ name: 'issue-summary' });
});

test('an agent file whose draft could not be written still says so after the card remounts', async () => {
  const view = agentIPC({ saveFails: true });
  const user = userEvent.setup();
  const { rerender } = render(view(ready));
  await user.click(within(await screen.findByRole('article', { name: 'Proposed agent' })).getByRole('button', { name: 'Create agent' }));
  const unwritten = 'The agent file was created, but its draft could not be written. Open it in Designer to finish it.';
  expect(within(await screen.findByRole('article', { name: 'Agent issue-summary: Created' })).getByRole('alert').textContent).toBe(unwritten);
  rerender(view({ kind: 'ready', place: cluster }));
  await waitFor(() => expect(screen.queryByRole('article', { name: 'Agent issue-summary: Created' })).toBeNull());
  rerender(view(ready));
  expect(within(await screen.findByRole('article', { name: 'Agent issue-summary: Created' })).getByRole('alert').textContent).toBe(unwritten);
});

test('an explanation card can ask a follow-up or open a page', async () => {
  nav.turns = [turn('Q', `Terms.\n\n${card({ kind: 'explain', title: 'How it fits together', rows: [{ term: 'Agent', text: 'Does the work.' }, { term: 'Task', text: 'One piece of work.' }], actions: [{ label: 'Create my first task', ask: 'Help me create my first task.' }, { label: 'Show me my agents', open: 'Overview' }] })}`)];
  const user = userEvent.setup(); const { onOpenPage } = home();
  const explained = await screen.findByRole('article', { name: 'How it fits together' });
  await user.click(within(explained).getByRole('button', { name: 'Show me my agents' }));
  expect(onOpenPage).toHaveBeenCalledWith('Overview');
  await user.click(within(explained).getByRole('button', { name: 'Create my first task' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args.message).toBe('Help me create my first task.'));
});

test.each<[NavigatorGate, string, string]>([
  [{ kind: 'noModel' }, 'Connect the AI first', 'Navigator · no model connected'],
  [{ kind: 'unreachable' }, 'Can’t reach the selected cluster. Check your network or VPN.', 'Navigator · can’t reach the cluster'],
  [{ kind: 'noConnection', name: 'team-dev' }, 'Choose an AI connection for team-dev.', 'Navigator · no AI connection chosen'],
  [{ kind: 'waiting' }, 'Waiting for the workspace to start.', 'Navigator · waiting for the workspace'],
  [{ kind: 'reconnect', name: 'team-dev', onReconnect: () => {} }, 'team-dev needs reconnecting.', 'Navigator · team-dev needs reconnecting'],
  [{ kind: 'reconnect', name: 'team-dev', onReconnect: () => {}, first: true }, 'team-dev isn’t connected yet.', 'Navigator · team-dev not connected'],
])('when it cannot answer (%o) the message box is disabled and a card says why', (gate, title, line) => {
  home(gate);
  expect(screen.getByRole('main', { name: 'What do you want done?' })).toBeTruthy();
  expect(screen.getByRole('heading', { level: 2, name: title })).toBeTruthy();
  expect(screen.getByText(line)).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Send' }).matches(':disabled')).toBe(true);
  expect(screen.queryByRole('textbox')).toBeNull();
  expect(calls.some(call => call.command.startsWith('navigator_'))).toBe(false);
});

const cluster = { name: 'team-dev', targetId: '00000000-0000-4000-8000-000000000001', providerId: '00000000-0000-4000-8000-000000000002' };
test('on a connected cluster the Navigator sends there and says where it runs', async () => {
  const user = userEvent.setup(); home({ kind: 'ready', place: cluster });
  expect(await screen.findByText('runs on team-dev', { exact: false })).toBeTruthy();
  await user.type(screen.getByRole('textbox', { name: 'Message' }), 'What is a Session?');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  await waitFor(() => expect(calls.find(call => call.command === 'navigator_send')?.args).toEqual({ message: 'What is a Session?', targetId: cluster.targetId, providerId: cluster.providerId }));
  // Its answers come from the cluster's AI connection, named by the model it used.
  await waitFor(() => expect(document.querySelector('.nav-line')?.textContent).toBe('Navigator · runs on team-dev · thinks with fixture-model'));
});

test('on a cluster a proposed task runs there, while the agent card still writes the file here', async () => {
  nav.turns = [turn('Check a page', 'Here is a task.\n\n' + card({ kind: 'task', agent: 'web-reader', task: 'Read https://example.com' }))];
  const user = userEvent.setup(); home({ kind: 'ready', place: cluster });
  const proposed = await screen.findByRole('article', { name: 'Proposed task' });
  expect(within(proposed).getByText('Runs on').nextElementSibling?.textContent).toBe('team-dev');
  const create = within(proposed).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  await waitFor(() => expect(calls.find(call => call.command === 'agent_chat_send')?.args).toEqual({ documentId: SAMPLE_DOCUMENT_ID, message: 'Read https://example.com', targetId: cluster.targetId, providerId: cluster.providerId }));
  expect(await screen.findByText('Created. It is running on team-dev.')).toBeTruthy();
});

test('a cluster card follows its task on the cluster, and its Stop never reaches This computer', async () => {
  nav.turns = [turn('Check a page', 'Here is a task.\n\n' + card({ kind: 'task', agent: 'web-reader', task: 'Read https://example.com' }))];
  const user = userEvent.setup(); home({ kind: 'ready', place: cluster });
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  const running = await screen.findByRole('article', { name: 'Task web-reader: Running' });
  const reads = () => calls.filter(call => call.command === 'agent_chat_status').slice(-1)[0]?.args;
  await waitFor(() => expect(reads()).toEqual({ documentId: SAMPLE_DOCUMENT_ID, targetId: cluster.targetId, providerId: cluster.providerId }));
  calls.length = 0;
  task.turns.at(-1)!.terminationUnconfirmed = false;
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_open') return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    return { documentId: args.documentId, state: 'working', busy: true, canSend: false, versions: [{ turns: task.turns }], error: null, denied: null, keptOnCluster: false, readOnly: false };
  });
  await user.click(within(running).getByRole('button', { name: 'Stop task' }));
  await waitFor(() => expect(calls.some(call => call.command === 'agent_chat_stop')).toBe(true));
  for (const call of calls.filter(item => item.command.startsWith('agent_chat_'))) expect(call.args).toMatchObject({ targetId: cluster.targetId, providerId: cluster.providerId });
});

test('a task card from another place follows nothing and acts on nothing here', async () => {
  nav.turns = [turn('Check a page', 'Here is a task.\n\n' + card({ kind: 'task', agent: 'web-reader', task: 'Read https://example.com' }))];
  updateConversation('', () => ({ startVersion: 0, cards: { [String(nav.turns[0].startedAt)]: { status: 'created', task: { documentId: SAMPLE_DOCUMENT_ID, agent: 'web-reader', message: 'Read https://example.com', requestedAt: Date.now(), turn: 0, where: 'team-dev', conversation: 'elsewhere' } } } }));
  home();
  const elsewhere = await screen.findByRole('article', { name: 'Task web-reader: On team-dev' });
  expect(within(elsewhere).queryByRole('button')).toBeNull();
  await new Promise(resolve => setTimeout(resolve, 600));
  expect(calls.some(call => call.command.startsWith('agent_chat_'))).toBe(false);
});

test('a lost send reply leaves the task unconfirmed, never offers Create task again, and follows it once seen', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  const user = userEvent.setup(); home();
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_open') return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    // The Task is created natively, but its reply never arrives, and the first reads miss it.
    if (command === 'agent_chat_send') { created.push(turn(String(args.message), null, { phase: 'Pending', startedAt: Date.now() })); throw Error('reply lost'); }
    return { documentId: args.documentId, state: seen ? 'working' : 'ready', busy: seen, canSend: !seen, versions: [{ turns: seen ? created : [] }], error: null, denied: null, keptOnCluster: false, readOnly: false };
  });
  const created: Turn[] = []; let seen = false;
  await user.click(create);
  // Not seen yet: not "Created", and no way to create it twice.
  const pending = await screen.findByRole('article', { name: 'Task web-reader: Not confirmed' });
  expect(screen.getByText('Bridge couldn’t confirm the task was created.')).toBeTruthy();
  expect(within(pending).queryByRole('button', { name: 'Create task' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Create task' })).toBeNull();
  expect(calls.filter(call => call.command === 'agent_chat_send')).toHaveLength(1);
  seen = true;
  // Seen on the place: it is the task this card created.
  expect(await screen.findByRole('article', { name: 'Task web-reader: Running' }, { timeout: 3000 })).toBeTruthy();
  expect(screen.getByText('Created. It is running on this computer.')).toBeTruthy();
  expect(screen.queryByRole('article', { name: 'Task web-reader: Not confirmed' })).toBeNull();
});

test('a card that remounts while its send is on its way never offers Create task for it again, and follows it once the reply lands', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  let release!: () => void;
  const landed = new Promise<void>(resolve => { release = resolve; });
  mockIPC(async (command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_open') return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    // Native admits the send and the Task finishes at once; the reply reaches the renderer only after the card remounts.
    if (command === 'agent_chat_send') { task.turns.push(turn(String(args.message), 'Example Domain', { startedAt: Date.now(), finishedAt: Date.now() })); await landed; }
    return { documentId: args.documentId, state: 'ready', busy: false, canSend: true, versions: [{ turns: task.turns }], error: null, denied: null, keptOnCluster: false, readOnly: false };
  });
  const user = userEvent.setup();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  const view = (gate: NavigatorGate) => <main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} /></main>;
  const { rerender } = render(view(ready));
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  await waitFor(() => expect(calls.some(call => call.command === 'agent_chat_send')).toBe(true));
  // The person switches Orka and back before the reply arrives: the card and its hook remount, and see native idle.
  rerender(view({ kind: 'ready', place: cluster }));
  const remounted = calls.length;
  rerender(view(ready));
  const again = await screen.findByRole('article', { name: 'Proposed task' });
  await waitFor(() => expect(calls.slice(remounted).some(call => call.command === 'agent_chat_status' && !('targetId' in call.args))).toBe(true));
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(within(again).getByRole('button', { name: 'Create task' }).matches(':disabled')).toBe(true);
  release();
  const done = await screen.findByRole('article', { name: 'Task web-reader: Succeeded' });
  expect(within(done).getByText('Example Domain')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Create task' })).toBeNull();
  expect(calls.filter(call => call.command === 'agent_chat_send')).toHaveLength(1);
});

// A Try a task conversation as native reports it, counting every send it received.
const chat = (turns: Turn[], extra: Record<string, unknown> = {}) => ({ documentId: SAMPLE_DOCUMENT_ID, state: 'ready', busy: false, canSend: true, versions: [{ turns }], error: null, denied: null, keptOnCluster: false, readOnly: false, attempts: turns.length, ...extra });
function taskIPC(native: (command: string, args: Record<string, unknown>) => unknown) {
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    if (command.startsWith('navigator_')) return navSnapshot();
    if (command === 'agents_list') return [{ id: SAMPLE_DOCUMENT_ID, name: 'web-reader', path: null, available: true }];
    if (command === 'agent_open') return { documentId: SAMPLE_DOCUMENT_ID, name: 'web-reader', agent: webReader, tests, source: { agent: 'a'.repeat(64), tests: 'b'.repeat(64) } };
    return native(command, args);
  });
}

test('Run again is never settled by the earlier task with the same message', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  const earlier = turn(question, 'The earlier answer', { startedAt: Date.now(), finishedAt: Date.now() });
  updateConversation('', () => ({ startVersion: 0, cards: { [String(nav.turns[0].startedAt)]: { status: 'created', task: { documentId: SAMPLE_DOCUMENT_ID, agent: 'web-reader', message: question, requestedAt: Date.now(), turn: 0, attempt: 1, conversation: '',
    outcome: { phase: 'Succeeded', answer: 'The earlier answer', tools: [], startedAt: earlier.startedAt, finishedAt: earlier.finishedAt, stopped: false, reached: 4 } } } } }));
  // The rerun is admitted, then ends before it becomes a turn; the earlier identical turn is still the newest.
  let sent = false;
  taskIPC(command => command === 'agent_chat_send' ? (sent = true, chat([earlier], { state: 'preparing', busy: true, canSend: false, attempts: 2 }))
    : chat([earlier], sent ? { attempts: 2, error: 'source' } : {}));
  const user = userEvent.setup(); home();
  const done = await screen.findByRole('article', { name: 'Task web-reader: Succeeded' });
  const again = within(done).getByRole('button', { name: 'Run again' });
  await waitFor(() => expect(again.matches(':disabled')).toBe(false));
  await user.click(again);
  await waitFor(() => expect(calls.some(call => call.command === 'agent_chat_send')).toBe(true));
  const after = calls.length;
  await waitFor(() => expect(calls.slice(after).filter(call => call.command === 'agent_chat_status').length).toBeGreaterThan(1), { timeout: 3000 });
  expect(screen.queryByRole('article', { name: 'Task web-reader: Succeeded' })).toBeNull();
  expect(screen.queryByText('The earlier answer')).toBeNull();
});

test('a newer turn with the same message is never the card\'s, and its Stop never reaches it', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  // This card's Task finishes and, before the card reads again, a newer send with the same message is running.
  const ours = turn(question, 'Our answer', { startedAt: Date.now(), finishedAt: Date.now() });
  let sent = false;
  taskIPC(command => command === 'agent_chat_send' ? (sent = true, chat([turn(question, null, { phase: 'Pending', startedAt: Date.now() })], { state: 'working', busy: true, canSend: false }))
    : sent ? chat([ours, turn(question, null, { startedAt: Date.now() + 1000 })], { state: 'working', busy: true, canSend: false }) : chat([]));
  const user = userEvent.setup(); home();
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  const done = await screen.findByRole('article', { name: 'Task web-reader: Succeeded' });
  expect(within(done).getByText('Our answer')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Stop task' })).toBeNull();
  expect(calls.some(call => call.command === 'agent_chat_stop')).toBe(false);
});

test.each([false, true])('an older task card retains only its own archive warning (%s)', async historySaveFailed => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  const done = turn(question, 'Our answer', { finishedAt: Date.now(), ...(historySaveFailed ? { historySaveFailed: true } : {}) });
  const newer = turn('A different task', 'Another answer', { startedAt: done.startedAt + 1000, finishedAt: Date.now(), ...(!historySaveFailed ? { historySaveFailed: true } : {}) });
  let sent = false;
  taskIPC(command => command === 'agent_chat_send' ? (sent = true, chat([], { state: 'preparing', busy: true, canSend: false }))
    : sent ? chat([done, newer], { historySaveFailed: true }) : chat([]));
  const user = userEvent.setup(); home();
  const proposal = within(await screen.findByRole('article', { name: 'Proposed task' }));
  const create = proposal.getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  const result = within(await screen.findByRole('article', { name: 'Task web-reader: Succeeded' }));
  await waitFor(() => expect(conversationState().cards[String(nav.turns[0].startedAt)].task?.outcome?.answer).toBe('Our answer'));
  expect(conversationState().cards[String(nav.turns[0].startedAt)].task?.outcome?.historySaveFailed ?? false).toBe(historySaveFailed);
  expect(result.getByText('Our answer')).toBeTruthy();
  if (historySaveFailed) expect(result.getByRole('alert').textContent).toBe('Bridge couldn’t confirm that a settled turn was saved to history.');
  else expect(result.queryByRole('alert')).toBeNull();
});

test('a send native ends before its Task exists says why and offers Try again, instead of Running forever', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  // Preparing, then a refused preflight: native settles with its error and no turn.
  let sends = 0;
  taskIPC(command => command === 'agent_chat_send' ? (sends++, chat([], { state: 'preparing', busy: true, canSend: false, attempts: sends }))
    : chat([], { attempts: sends, error: sends ? 'source' : null }));
  const user = userEvent.setup(); home();
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  const failed = await screen.findByRole('article', { name: 'Task web-reader: Not created' });
  expect(within(failed).getByText('The task wasn’t created.')).toBeTruthy();
  expect(within(failed).getByText('Check your saved agent file before trying again.')).toBeTruthy();
  expect(screen.getByText('It wasn’t created on this computer. Nothing ran.')).toBeTruthy();
  const again = within(failed).getByRole('button', { name: 'Try again' });
  await waitFor(() => expect(again.matches(':disabled')).toBe(false));
  await user.click(again);
  await waitFor(() => expect(calls.filter(call => call.command === 'agent_chat_send')).toHaveLength(2));
});

test('a send whose Task create native refused after its turn appeared is not created, naming the refused permission', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  let sent = false;
  taskIPC(command => command === 'agent_chat_send' ? (sent = true, chat([], { state: 'preparing', busy: true, canSend: false, attempts: 1 }))
    : sent ? chat([turn(question, null, { phase: '', startedAt: Date.now() })], { error: 'permission', denied: 'createTasks' }) : chat([]));
  const user = userEvent.setup(); home({ kind: 'ready', place: cluster });
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  const failed = await screen.findByRole('article', { name: 'Task web-reader: Not created' });
  expect(within(failed).getByText('Your access to this cluster doesn’t allow “create tasks” in its namespace. Ask the cluster’s administrator to add it.')).toBeTruthy();
  expect(screen.getByText('It wasn’t created on team-dev. Nothing ran.')).toBeTruthy();
});

test('a stop Orka accepted without confirming the Task ended says Stop requested, never Cancelled', async () => {
  const question = 'What does https://example.com say?';
  nav.turns = [turn(question, `That needs the live page.\n\n${card({ kind: 'task', agent: 'web-reader', task: question })}`)];
  let state: 'idle' | 'running' | 'stopped' = 'idle';
  const running = () => turn(question, null, { phase: 'Running', startedAt: 1_700_000_100_000 });
  taskIPC(command => {
    if (command === 'agent_chat_send') state = 'running';
    if (command === 'agent_chat_stop') state = 'stopped';
    // The Task was deleted, so its phase stays as last seen and termination is unconfirmed.
    return state === 'idle' ? chat([]) : state === 'running' ? chat([running()], { state: 'working', busy: true, canSend: false })
      : chat([{ ...running(), terminationUnconfirmed: true }]);
  });
  const user = userEvent.setup(); home();
  const create = within(await screen.findByRole('article', { name: 'Proposed task' })).getByRole('button', { name: 'Create task' });
  await waitFor(() => expect(create.matches(':disabled')).toBe(false));
  await user.click(create);
  await user.click(within(await screen.findByRole('article', { name: 'Task web-reader: Running' })).getByRole('button', { name: 'Stop task' }));
  const stopped = await screen.findByRole('article', { name: 'Task web-reader: Stop requested' });
  expect(within(stopped).getByText('Orka accepted it, but Bridge couldn’t confirm the task stopped running', { exact: false })).toBeTruthy();
  expect(screen.getByText('Stop requested. Bridge couldn’t confirm it stopped.')).toBeTruthy();
  expect(screen.queryByText('Cancelled')).toBeNull();
  expect(screen.queryByText('You stopped this task', { exact: false })).toBeNull();
});

test('a cluster that needs reconnecting offers Reconnect and Open Clusters, not a network warning', async () => {
  const onReconnect = vi.fn(); const user = userEvent.setup(); const { onManageClusters } = home({ kind: 'reconnect', name: 'team-dev', onReconnect });
  expect(screen.queryByText(/network or VPN/)).toBeNull();
  expect(screen.queryByRole('button', { name: 'Switch to This computer' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Reconnect' }));
  await user.click(screen.getByRole('button', { name: 'Open Clusters' }));
  expect(onReconnect).toHaveBeenCalledOnce();
  expect(onManageClusters).toHaveBeenCalledOnce();
});
test('with a local workspace, a cluster place still to choose or finish connecting offers This computer', async () => {
  const user = userEvent.setup(); const { onThisComputer } = home({ kind: 'choose' });
  expect(screen.getByText(/or switch to This computer/)).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Switch to This computer' }));
  expect(onThisComputer).toHaveBeenCalledOnce();
});
test('an unreachable cluster offers This computer', async () => {
  const user = userEvent.setup(); const { onThisComputer, onOpenPage } = home({ kind: 'unreachable' });
  await user.click(screen.getByRole('button', { name: 'Switch to This computer' }));
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  expect(onThisComputer).toHaveBeenCalledOnce();
  expect(onOpenPage).toHaveBeenCalledWith('Clusters');
});

test.each<[NavigatorGate]>([[{ kind: 'unreachable' }], [{ kind: 'noConnection', name: 'team-dev' }], [{ kind: 'choose' }], [{ kind: 'reconnect', name: 'team-dev', onReconnect: () => {}, first: true }]])('where this computer cannot run agents, %o never offers it', gate => {
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn() };
  render(<main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} /></main>);
  expect(screen.queryByRole('button', { name: 'Switch to This computer' })).toBeNull();
});

test('on a build without the local cluster Home names the cluster route, not a workspace to wait for', async () => {
  const user = userEvent.setup(); const choose = vi.fn(); const manage = vi.fn();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn() };
  const view = render(<main aria-labelledby="page-title"><Home active revision={0} gate={{ kind: 'unavailable' }} {...handlers} onManageClusters={manage} /></main>);
  expect(screen.getByRole('heading', { level: 2, name: 'Not available on this build.' })).toBeTruthy();
  expect(screen.getByText('Navigator · not available on this computer')).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/waiting for the workspace|start the workspace/i);
  await user.click(screen.getByRole('button', { name: 'Open Clusters' }));
  expect(manage).toHaveBeenCalledOnce();
  view.rerender(<main aria-labelledby="page-title"><Home active revision={0} gate={{ kind: 'unavailable' }} {...handlers} onManageClusters={manage} switchTo={{ name: 'team-dev', choose }} /></main>);
  await user.click(screen.getByRole('button', { name: 'Switch to team-dev' }));
  expect(choose).toHaveBeenCalledOnce();
  expect(screen.getByRole('button', { name: 'Send' }).matches(':disabled')).toBe(true);
});

test('the box\'s line keeps one row beside Send and gives way in the place\'s name, never the model', async () => {
  const user = userEvent.setup(); home({ kind: 'ready', place: cluster });
  // An empty conversation has nothing to start over.
  expect(screen.queryByRole('button', { name: 'New conversation' })).toBeNull();
  await user.type(await screen.findByRole('textbox', { name: 'Message' }), 'What is a Session?');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  await waitFor(() => expect(document.querySelector('.nav-line-model')?.textContent).toBe(' · thinks with fixture-model'));
  expect(document.querySelector('.nav-line-place')?.textContent).toBe('runs on team-dev');
  expect(document.querySelector('.nav-line')?.getAttribute('title')).toBe('Navigator · runs on team-dev · thinks with fixture-model');
  const css = readFileSync('src/home/home.css', 'utf8');
  expect(css).toContain('.nav-composer-foot { display: grid; grid-template-columns: minmax(0, 1fr) auto auto;');
  expect(css).toContain('.nav-line-place { flex: 0 1000 auto; min-width: 5ch; }');
  expect(css).toContain('.nav-line-model { flex: none; max-width: calc(100% - 17ch); }');
  expect(css).not.toContain('.nav-line-wide { display: none; }');
});

test('a conversation forgotten by a replaced workspace starts over instead of hiding new turns', async () => {
  updateConversation('', () => ({ startVersion: 3, cards: { old: { status: 'dismissed' } } }));
  nav.turns = [turn('After the replacement', 'A new answer.')];
  home();
  expect(await screen.findByText('A new answer.')).toBeTruthy();
  expect(conversationState()).toEqual({ startVersion: 0, cards: {} });
});

// A message that fails, for any reason, stays on screen with why; nothing silently resets to the start.
const failures: { kind: string; refuse?: string; settle?: string; says: string }[] = [
  { kind: 'connection', refuse: 'connection', says: 'The Navigator couldn’t be reached. Nothing was created or changed. Try again.' },
  { kind: 'lost workspace', settle: 'workspaceUnavailable', says: 'The workspace on this computer stopped answering. Start it again from This computer in Clusters. Your agents and files are kept.' },
  { kind: 'permission', settle: 'permission', says: 'Your access to this cluster doesn’t allow “create agents” in its namespace. Ask the cluster’s administrator to add it.' },
  { kind: 'model', refuse: 'model', says: 'Connect the AI in Clusters, then try again.' },
  { kind: 'unsupported', settle: 'workspaceOutdated', says: 'The workspace on this computer can’t run the Navigator. Nothing was sent to the workspace.' },
  { kind: 'storage', refuse: 'source', says: 'Bridge could not prepare the Navigator. Try again.' },
];
for (const failure of failures) test(`a ${failure.kind} failure keeps the message and says why`, async () => {
  nav.refuse = failure.refuse; nav.settle = failure.settle;
  const user = userEvent.setup(); home();
  const field = await screen.findByRole('textbox', { name: 'Message' });
  await screen.findByText('gpt-5.6-terra', { exact: false });
  await user.type(field, 'whats going on');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  const turn = await screen.findByRole('article', { name: 'Not sent' });
  expect(within(turn).getByRole('alert').textContent).toBe(`Not sent.${failure.says}`);
  expect(screen.getByText('whats going on', { selector: '.nav-user' })).toBeTruthy();
  expect((screen.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement).value).toBe('whats going on');
  // Home did not go back to its start.
  expect(document.querySelector('.home-start')).toBeNull();
});

test('an uncertain send keeps the message waiting and says to check again', async () => {
  nav.refuse = 'not a native error';
  const user = userEvent.setup(); home();
  await user.type(await screen.findByRole('textbox', { name: 'Message' }), 'whats going on');
  await user.click(screen.getByRole('button', { name: 'Send' }));
  expect((await screen.findByRole('alert')).textContent).toBe('The Navigator’s reply could not be confirmed. Reconnect to check again without sending it again.');
  expect(screen.getByText('whats going on', { selector: '.nav-user' })).toBeTruthy();
});

test('a selected starter that fails behaves exactly as typed text after explicit Send', async () => {
  nav.refuse = 'connection';
  const user = userEvent.setup(); home();
  const starter = await screen.findByRole('button', { name: 'Create a task' });
  await waitFor(() => expect(starter.matches(':disabled')).toBe(false));
  await user.click(starter);
  expect(calls.some(call => call.command === 'navigator_send')).toBe(false);
  await user.click(screen.getByRole('button', { name: 'Send' }));
  expect(await screen.findByRole('article', { name: 'Not sent' })).toBeTruthy();
  expect(screen.getByText('Have an agent read https://go.dev/VERSION?m=text and tell me the latest Go release.', { selector: '.nav-user' })).toBeTruthy();
  expect((screen.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement).value).toBe('Have an agent read https://go.dev/VERSION?m=text and tell me the latest Go release.');
  nav.refuse = undefined;
  await user.click(screen.getByRole('button', { name: 'Try again' }));
  await waitFor(() => expect(calls.filter(call => call.command === 'navigator_send').map(call => call.args.message)).toEqual(['Have an agent read https://go.dev/VERSION?m=text and tell me the latest Go release.', 'Have an agent read https://go.dev/VERSION?m=text and tell me the latest Go release.']));
  expect(screen.queryByRole('article', { name: 'Not sent' })).toBeNull();
});

test('a workspace too old for the Navigator says so before anything is sent, and lists the routes that work', async () => {
  nav.tooOld = true;
  const user = userEvent.setup(); const choose = vi.fn();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  render(<main aria-labelledby="page-title"><Home active revision={0} gate={ready} {...handlers} switchTo={{ name: 'team-dev', choose }} /></main>);
  expect(await screen.findByRole('heading', { name: 'The Navigator isn’t available on this computer yet.' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Send' }).matches(':disabled')).toBe(true);
  // Starters would lead nowhere here, so none is offered; and nothing promises a later update.
  expect(screen.queryByRole('group', { name: 'Or start with' })).toBeNull();
  expect(screen.queryByText(/later Bridge update/)).toBeNull();
  expect(screen.queryByRole('textbox', { name: 'Message' })).toBeNull();
  expect(screen.queryByText(/Start a fresh workspace/)).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Switch to team-dev' }));
  await user.click(screen.getByRole('button', { name: 'Open Designer' }));
  expect(choose).toHaveBeenCalledOnce();
  expect(handlers.onOpenPage).toHaveBeenCalledWith('Designer');
  expect(calls.some(call => call.command === 'navigator_send')).toBe(false);
});

test('a workspace too old for the Navigator offers a cluster even when none was connected in this run', async () => {
  nav.tooOld = true;
  const user = userEvent.setup();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  render(<main aria-labelledby="page-title"><Home active revision={0} gate={ready} {...handlers} /></main>);
  expect(await screen.findByText(/The Navigator can think with a cluster’s AI instead\./)).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Use a cluster' }));
  expect(handlers.onOpenPage).toHaveBeenCalledWith('Clusters');
  expect(screen.getByRole('button', { name: 'Open Designer' }).classList.contains('button-primary')).toBe(true);
});

test('each place has its own conversation: switching shows that place\'s turns and sends there', async () => {
  const places: Record<string, Turn[]> = { '': [turn('Here first', 'An answer here.')], [cluster.targetId]: [] };
  mockIPC((command, raw) => {
    const args = (raw ?? {}) as Record<string, unknown>;
    calls.push({ command, args });
    const key = typeof args.targetId === 'string' ? args.targetId : '';
    const reply = () => ({ chat: { documentId: NAVIGATOR_ID, state: 'ready', busy: false, canSend: true, versions: [{ turns: places[key] }], error: null, denied: null, keptOnCluster: false, readOnly: false },
      thinksWith: !key ? { kind: 'copilot', model: 'gpt-5.6-terra' } : places[key].length ? { kind: 'cluster', model: 'fixture-model' } : null, workspaceTooOld: false });
    if (command === 'navigator_send') places[key].push(turn(String(args.message), 'Answered on ' + (key ? 'team-dev.' : 'this computer.')));
    if (command.startsWith('navigator_')) return reply();
    if (command === 'agents_list') return [];
    throw Error(`unexpected ${command}`);
  });
  const user = userEvent.setup();
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  const view = (gate: NavigatorGate) => <main aria-labelledby="page-title"><Home active revision={0} gate={gate} {...handlers} /></main>;
  const { rerender } = render(view(ready));
  expect(await screen.findByText('An answer here.')).toBeTruthy();
  await waitFor(() => expect(document.querySelector('.nav-line')?.textContent).toBe('Navigator · runs on this computer · thinks with GitHub Copilot · gpt-5.6-terra'));
  rerender(view({ kind: 'ready', place: cluster }));
  expect(await screen.findByRole('heading', { name: 'What do you want done?' })).toBeTruthy();
  expect(screen.queryByText('An answer here.')).toBeNull();
  expect(document.querySelector('.nav-line')?.textContent).toBe('Navigator · runs on team-dev');
  await user.type(screen.getByRole('textbox', { name: 'Message' }), 'On the cluster');
  await waitFor(() => expect(screen.getByRole('button', { name: 'Send' }).matches(':disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Send' }));
  expect(await screen.findByText('Answered on team-dev.')).toBeTruthy();
  expect(calls.find(call => call.command === 'navigator_send')?.args).toEqual({ message: 'On the cluster', targetId: cluster.targetId, providerId: cluster.providerId });
  rerender(view(ready));
  expect(await screen.findByText('An answer here.')).toBeTruthy();
  expect(screen.queryByText('Answered on team-dev.')).toBeNull();
  await user.type(screen.getByRole('textbox', { name: 'Message' }), 'Back here');
  await waitFor(() => expect(screen.getByRole('button', { name: 'Send' }).matches(':disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Send' }));
  expect(await screen.findByText('Answered on this computer.')).toBeTruthy();
  expect(calls.filter(call => call.command === 'navigator_send').at(-1)?.args).toEqual({ message: 'Back here' });
  expect(places[cluster.targetId].map(t => t.message)).toEqual(['On the cluster']);
  expect(calls.some(call => call.command === 'navigator_new')).toBe(false);
});

test('New is final for the place: reconnecting it in this run does not bring cleared turns back', async () => {
  nav.turns = [turn('Hello', 'An earlier answer.')];
  const handlers = { onOpenPage: vi.fn(), onOpenAgent: vi.fn(), onAgentCreated: vi.fn(), onThisComputer: vi.fn() };
  const gate = (targetId: string, providerId: string): NavigatorGate => ({ kind: 'ready', place: { name: 'team-dev', targetId, providerId, conversation: '["team-dev","control","orka","agents","fixture"]' } });
  const user = userEvent.setup();
  const view = render(<main aria-labelledby="page-title"><Home active revision={0} gate={gate(cluster.targetId, cluster.providerId)} {...handlers} /></main>);
  expect(await screen.findByText('An earlier answer.')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'New conversation' }));
  await waitFor(() => expect(screen.queryByText('An earlier answer.')).toBeNull());
  // Reconnecting mints new opaque ids for the same place and AI connection; native keeps its turns.
  view.rerender(<main aria-labelledby="page-title"><Home active revision={0} gate={gate('00000000-0000-4000-8000-0000000000a1', '00000000-0000-4000-8000-0000000000a2')} {...handlers} /></main>);
  await waitFor(() => expect(calls.filter(call => call.command === 'navigator_status').length).toBeGreaterThan(2));
  expect(screen.queryByText('An earlier answer.')).toBeNull();
  expect(screen.getByRole('heading', { level: 1, name: 'What do you want done?' })).toBeTruthy();
});

test('the Navigator\'s Thinking icon turns while it works and stays still with reduced motion', () => {
  const css = readFileSync('src/home/home.css', 'utf8');
  expect(css).toContain('.nav-thinking .status-icon { transform-box: fill-box; transform-origin: center; animation: nav-thinking-turn 1.6s linear infinite; }');
  expect(css).toContain('@keyframes nav-thinking-turn { to { transform: rotate(1turn); } }');
  expect(css).toContain('@media (prefers-reduced-motion: reduce) { .nav-thinking .status-icon { animation: none; } }');
});
