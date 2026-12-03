import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, expect, test, vi } from 'vitest';
import Example from './Example';
const id = '9b2b93c4-375c-4815-9717-39852a96e411';
const source = '---\nname: reader\nmodel: listed\nkmx:\n  schemaVersion: 1\n  runtime: orka\n  soul: {inline: old, digest: sha256:old}\n  tools: []\n---\nRead a page.\n';
const pair = { documentId: id, name: 'reader', agent: source, tests: 'Tests stay separate' };
const target = { id: '00000000-0000-4000-8000-000000000011', context_id: '00000000-0000-4000-8000-000000000012', context_name: 'team-dev', service_name: 'orka', service_namespace: 'control', watched_namespace: 'agents', image: 'ghcr.io/orka-agents/orka:0.4.0' };
const provider = { id: '00000000-0000-4000-8000-000000000013', name: 'team-model', ready: true };
const idle = { documentId: id, state: 'ready', busy: false, canSend: true, versions: [], error: null, denied: null, keptOnCluster: false, readOnly: false };
let sent: { documentId: string; message: string; saved: string; targetId?: string; providerId?: string }[]; let calls: string[];
// `chat` answers Try a task's commands in place of an idle conversation that admits every send.
function native(save?: (content: string) => unknown, chat?: (command: string, targetId?: string) => unknown) {
  sent = []; calls = []; let saved = source; vi.stubGlobal('isTauri', true);
  mockIPC(async (command, args) => {
    calls.push(command);
    if (command === 'agent_open') return pair;
    if (command === 'agent_save') {
      const content = (args as { content: string }).content;
      const result = save ? await save(content) : { ...pair, agent: content };
      saved = content; return result;
    }
    if (command === 'agent_chat_send') sent.push({ ...(args as { documentId: string; message: string }), saved });
    if (chat && command.startsWith('agent_chat_')) return chat(command, (args as { targetId?: string }).targetId);
    if (command === 'agent_chat_send') return { ...idle, state: 'preparing', busy: true, canSend: false };
    if (command.startsWith('agent_chat_')) return idle;
    if (command.startsWith('agent_run')) return { documentId: id, busy: null, state: 'idle', canRun: true, report: null, acknowledged: [], pending: null, error: null };
    if (command === 'send_history') return [];
    if (command === 'send_status') return { documentId: id, view: null, busy: null };
    // A cluster place also reads its catalog and Send checks; neither matters to Try a task.
    if (command === 'cluster_catalog' || command === 'send_preflight') throw 'unavailable';
    throw Error(`Unexpected ${command}`);
  });
}
afterEach(() => { cleanup(); clearMocks(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
async function tryTask() { const user = userEvent.setup(); await user.click(await screen.findByRole('button', { name: 'Try a task' })); await screen.findByRole('textbox', { name: 'Give reader one task' }); return user; }
function compose() { fireEvent.change(screen.getByRole('textbox', { name: 'Give reader one task' }), { target: { value: 'A question' } }); }
test('Try a task keeps the instructions beside it and replaces the tests column without changing their evidence or draft', async () => {
  native(); render(<Example />); const user = await tryTask(); compose();
  expect(screen.getByRole('heading', { name: 'reader' })).toBeTruthy();
  expect(screen.getByText('Try a task on this computer before you rely on it.')).toBeTruthy();
  expect(screen.getByRole('region', { name: 'Try a task' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Tests on this computer' })).toBeNull();
  expect((screen.getByRole('textbox', { name: 'Instructions' }) as HTMLTextAreaElement).value).toContain('Read a page.');
  expect(screen.queryByRole('region', { name: 'Send and cluster tests' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Agent' }));
  expect(screen.getByRole('region', { name: 'Send and cluster tests' })).toBeTruthy();
  expect(screen.getByRole('region', { name: 'Tests on this computer' })).toBeTruthy();
  expect((screen.getByRole('textbox', { name: 'Instructions' }) as HTMLTextAreaElement).value).toContain('Read a page.');
  await user.click(screen.getByRole('button', { name: 'Try a task' }));
  expect((screen.getByRole('textbox', { name: 'Give reader one task' }) as HTMLTextAreaElement).value).toBe('A question');
});
test('a failed external document selection restores the parent and keeps Try a task usable for the displayed agent', async () => {
  native(); const settled = vi.fn();
  function Parent() {
    const [documentId, setDocumentId] = useState(id);
    return <><button onClick={() => setDocumentId('a7f34ba2-b9bd-4b55-b69d-f0a84a1bf528')}>Open other agent</button><Example documentId={documentId} onDocument={value => { settled(value); setDocumentId(value); }} /></>;
  }
  render(<Parent />); const user = await tryTask(); compose();
  await user.click(screen.getByRole('button', { name: 'Open other agent' }));
  await screen.findByText('Your agent selection could not be saved. Try choosing it again.');
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Run task' }));
  expect(sent).toEqual([{ documentId: id, message: 'A question', saved: source }]);
  expect(settled).toHaveBeenCalledExactlyOnceWith(id);
});
test('a pending autosave blocks Try a task until its latest bytes are confirmed', async () => {
  let finish!: (value: unknown) => void; let content = '';
  native(value => { content = value; return new Promise(resolve => { finish = resolve; }); });
  const user = userEvent.setup(); render(<Example />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Instructions' }), { target: { value: 'Changed before the task' } });
  await tryTask(); compose(); await screen.findByText('Saving…');
  fireEvent.click(screen.getByRole('button', { name: 'Run task' })); expect(sent).toEqual([]);
  await act(async () => finish({ ...pair, agent: content }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Run task' }));
  expect(sent).toEqual([{ documentId: id, message: 'A question', saved: content }]); expect(content).toContain('Changed before the task');
});
test('save failure preserves the composed task and the existing retry saves before running it', async () => {
  let fail = true; native(content => fail ? Promise.reject('private') : { ...pair, agent: content });
  render(<Example />); const user = userEvent.setup();
  fireEvent.change(await screen.findByRole('textbox', { name: 'Instructions' }), { target: { value: 'Needs saving' } });
  await tryTask(); compose(); await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(true));
  await screen.findByText('Not saved'); expect(sent).toEqual([]);
  expect((screen.getByRole('textbox', { name: 'Give reader one task' }) as HTMLTextAreaElement).value).toBe('A question');
  fail = false; await user.click(screen.getByRole('button', { name: 'Agent' }));
  await user.click(screen.getByRole('button', { name: 'Try saving again' }));
  await user.click(screen.getByRole('button', { name: 'Try a task' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
});
test('switching to Try a task keeps asynchronous personality editing mounted and waits for its save', async () => {
  let finish!: (value: ArrayBuffer) => void;
  vi.spyOn(crypto.subtle, 'digest').mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  native(); render(<Example />); const user = userEvent.setup();
  await user.click(await screen.findByText('More settings'));
  fireEvent.change(screen.getByRole('textbox', { name: 'Personality' }), { target: { value: 'New personality' } });
  await tryTask(); compose(); expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(true);
  await act(async () => finish(new Uint8Array(32).buffer));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Run task' })); expect(sent[0].saved).toContain('New personality');
});
test('failed personality conversion cannot let Try a task silently use the earlier saved personality', async () => {
  vi.spyOn(crypto.subtle, 'digest').mockRejectedValue(Error('hash failed'));
  native(); const view = render(<Example />); const user = userEvent.setup(); await user.click(await screen.findByText('More settings'));
  fireEvent.change(screen.getByRole('textbox', { name: 'Personality' }), { target: { value: 'Unsaved personality' } });
  await screen.findByRole('alert'); await tryTask(); compose();
  expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(true);
  fireEvent.keyDown(screen.getByRole('textbox', { name: 'Give reader one task' }), { key: 'Enter' }); expect(sent).toEqual([]);
  await user.click(screen.getByRole('button', { name: 'Agent' }));
  expect(screen.getByRole('button', { name: 'Run tests' }).hasAttribute('disabled')).toBe(true);
  expect(screen.getByRole('button', { name: 'Send to a cluster' }).hasAttribute('disabled')).toBe(true);
  const other = 'a7f34ba2-b9bd-4b55-b69d-f0a84a1bf528'; view.rerender(<Example documentId={other} />);
  await user.click(screen.getByRole('button', { name: 'Try a task' }));
  expect(screen.getByRole('textbox', { name: 'Give reader one task' }).id.startsWith(`task-${id}-`)).toBe(true);
  // Returning to the original document and editing File clears the unresolved
  // personality draft through the existing source-change cleanup.
  view.rerender(<Example documentId={id} />);
  await user.click(screen.getByRole('button', { name: 'File' }));
  const editor = screen.getByRole('textbox', { name: 'Agent file' });
  fireEvent.change(editor, { target: { value: source + '\nCorrected in File.' } }); fireEvent.blur(editor);
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run tests' }).hasAttribute('disabled')).toBe(false));
  // Unblocked, the Send card offers its next step instead of the disabled Send.
  expect(screen.queryByRole('button', { name: 'Send to a cluster' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Choose a cluster' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Try a task' }));
  expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false);
});
test.each([{ setupPending: true }, { remote: true }])('Try a task is readable but cannot run with unavailable local setup %j', async props => {
  native(); render(<Example {...props} />); await tryTask(); compose();
  fireEvent.keyDown(screen.getByRole('textbox', { name: 'Give reader one task' }), { key: 'Enter' }); expect(sent).toEqual([]);
  expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(true);
});
test('while a pending save holds a document switch Try a task remains bound to the displayed agent', async () => {
  let finish!: (value: unknown) => void; let content = '';
  native(value => { content = value; return new Promise(resolve => { finish = resolve; }); });
  const view = render(<Example />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Instructions' }), { target: { value: 'Pending switch' } });
  await tryTask(); compose(); await screen.findByText('Saving…');
  const other = 'a7f34ba2-b9bd-4b55-b69d-f0a84a1bf528'; view.rerender(<Example documentId={other} />);
  expect(screen.getByRole('textbox', { name: 'Give reader one task' }).id.startsWith(`task-${id}-`)).toBe(true);
  expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(true); expect(sent).toEqual([]);
  await act(async () => finish({ ...pair, agent: content }));
});
test.each([
  [{ setupPending: true }, 'Connect the workspace and the AI in Clusters before trying a task.'],
  [{ remote: true }, 'Connect this cluster in Clusters to try a task on it.'],
  [{ remote: true, place: { kind: 'cluster', target } }, 'Choose an AI connection for team-dev in Clusters to try a task on it.'],
  [{ workspaceReady: false }, 'Waiting for the workspace to start.'],
] as const)('Try a task shows the gate reason for %j', async (props, reason) => {
  native(); render(<Example {...props} />); await tryTask(); compose();
  expect(screen.getByRole('button', { name: 'Run task' }).getAttribute('title')).toBe(reason);
  expect(within(screen.getByRole('region', { name: 'Try a task' })).getByText(reason)).toBeTruthy();
  // One message: the status line does not repeat that Try a task can't run.
  expect(screen.queryByText('Try a task is unavailable.')).toBeNull();
});
test('on a connected cluster with an AI connection, Try a task runs there', async () => {
  native(); render(<Example remote place={{ kind: 'cluster', target, providers: [provider], providerId: provider.id }} />);
  const user = await tryTask(); compose();
  expect(screen.getByText('Try a task on team-dev before you rely on it.')).toBeTruthy();
  expect(screen.getByRole('region', { name: 'Try a task on team-dev' })).toBeTruthy();
  expect(screen.getByText('Runs once on team-dev. It does not change test results.')).toBeTruthy();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Run task' }));
  await waitFor(() => expect(sent).toEqual([{ documentId: id, message: 'A question', targetId: target.id, providerId: provider.id, saved: source }]));
});
test('a task on its way while the view, page or place changes and comes back is never offered twice', async () => {
  // Native keeps one conversation per place and admits one send at a time. This one admits the task at once, and its
  // turn shows from then on; only the reply is still on its way.
  const running = { ...idle, state: 'working', busy: true, canSend: false, versions: [{ turns: [{ message: 'A question', answer: null, phase: 'Running', tools: [], contextRetained: true, terminationUnconfirmed: false, stopUnconfirmed: false, startedAt: 1_700_000_000_000, finishedAt: null }] }] };
  const conversations = new Map<string | undefined, typeof idle | typeof running>(); let reply!: (value: unknown) => void;
  native(undefined, (command, targetId) => {
    if (command !== 'agent_chat_send') return conversations.get(targetId) ?? idle;
    conversations.set(targetId, running);
    return new Promise(resolve => { reply = resolve; });
  });
  const other = { ...target, id: '00000000-0000-4000-8000-000000000021', context_id: '00000000-0000-4000-8000-000000000022', context_name: 'team-shared' };
  const on = (cluster: typeof target, active = true) => <Example remote active={active} place={{ kind: 'cluster', target: cluster, providers: [provider], providerId: provider.id }} />;
  const run = () => screen.getByRole('button', { name: 'Run task' });
  const view = render(on(target)); const user = await tryTask(); compose();
  await waitFor(() => expect(run().hasAttribute('disabled')).toBe(false));
  await user.click(run());
  await waitFor(() => expect(sent).toHaveLength(1));
  // Agent view, or another page, and back: Try a task stays mounted, hidden, and still waits for its own send.
  await user.click(screen.getByRole('button', { name: 'Agent' }));
  view.rerender(on(target, false)); view.rerender(on(target));
  await user.click(screen.getByRole('button', { name: 'Try a task' }));
  expect(run().getAttribute('title')).toBe('Wait for this action to finish.');
  // Another place is another conversation: Try a task forgets this send there and drops its reply.
  view.rerender(on(other));
  await screen.findByText('Runs once on team-shared. It does not change test results.');
  // Back on the first place, the task shows from native's own record of it, and Run stays off while it runs.
  view.rerender(on(target));
  await screen.findByRole('article', { name: 'Task result: Running' });
  expect(run().getAttribute('title')).toBe('Wait for the current task or test to finish.');
  expect(screen.queryByRole('button', { name: 'Run again' })).toBeNull();
  fireEvent.keyDown(screen.getByRole('textbox', { name: 'Give reader one task' }), { key: 'Enter' });
  await act(async () => reply(running));
  expect(sent).toHaveLength(1); expect(calls.filter(command => command === 'agent_chat_new')).toHaveLength(1);
});
test('Try a task asks for instructions before it runs', async () => {
  native(); render(<Example />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Instructions' }), { target: { value: '' } });
  await tryTask(); compose();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).getAttribute('title')).toBe('Write instructions in Agent view before trying a task.'));
  fireEvent.keyDown(screen.getByRole('textbox', { name: 'Give reader one task' }), { key: 'Enter' }); expect(sent).toEqual([]);
});
test('Try a task waits for a save and names a failed one', async () => {
  let fail = false; let finish!: (value: unknown) => void; let content = '';
  native(value => { content = value; return fail ? Promise.reject('private') : new Promise(resolve => { finish = resolve; }); });
  render(<Example />);
  fireEvent.change(await screen.findByRole('textbox', { name: 'Instructions' }), { target: { value: 'First edit' } });
  await tryTask(); compose();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).getAttribute('title')).toBe('Wait for your changes to save.'));
  await screen.findByText('Saving…');
  await act(async () => finish({ ...pair, agent: content }));
  fail = true; fireEvent.change(screen.getByRole('textbox', { name: 'Instructions' }), { target: { value: 'Second edit' } });
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).getAttribute('title')).toBe('Your changes could not be saved. Try saving again in Agent view.'), { timeout: 2000 });
  expect(sent).toEqual([]);
});
test('a task runs in a new conversation with the saved agent and shows in the result card', async () => {
  native(); render(<Example />); const user = await tryTask(); compose();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Run task' }).hasAttribute('disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'Run task' }));
  expect(calls.filter(command => ['agent_chat_new', 'agent_chat_send'].includes(command))).toEqual(['agent_chat_new', 'agent_chat_send']);
  expect(sent).toEqual([{ documentId: id, message: 'A question', saved: source }]);
});
