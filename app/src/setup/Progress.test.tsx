import { openLocalSetup } from './test-navigation';
import { noUpgrade } from './test-upgrade';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { cleanup, fireEvent, render, screen, within, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App';
import { SetupProgress, SetupSteps } from './Steps';

const pair = { agent: '---\nname: web-reader\ndescription: Answers from the web page named in the request\nkmx:\n  tools:\n    - kind: builtin\n      name: web_fetch\n---\nFetch before answering.', tests: 'The checksum check.' };
const progress = { phase: 'materializing', bytes: 1200000000, totalBytes: 3000000000, elapsedMs: 20000, remainingMs: 30000 };
function native(initial = 'installing', numbers: { phase: string; bytes: number | null; totalBytes: number | null; elapsedMs: number; remainingMs: number | null } | null = progress) {
  vi.stubGlobal('isTauri', true);
  let localVm = initial; let selected: 'localVm' | null = 'localVm'; let unavailable = false;
  const status = () => ({ selected, localVm, model: localVm === 'ready' ? 'available' : 'locked', modelSupported: true, workspaceProgress: ['installing', 'starting'].includes(localVm) ? numbers : null, localVmError: localVm === 'failed' ? 'PRIVATE_NATIVE_DETAIL' : null });
  const ipc = vi.fn((command: string) => {
    if (command === 'setup_status') { if (unavailable) throw Error('unreadable'); return status(); }
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_cancel_local') { localVm = 'cancelled'; return status(); }
    if (command === 'setup_select_local') { selected = 'localVm'; localVm = 'installing'; return status(); }
    if (command === 'setup_change_local') { localVm = 'idle'; selected = null; return status(); }
    if (command === 'setup_example') return pair;
    if (command === 'agent_open') return { ...pair, documentId: '9b2b93c4-375c-4815-9717-39852a96e411', name: 'web-reader' };
    if (command === 'setup_connect_model') return { ready: true };
    if (command === 'agent_run_status') return { documentId: '9b2b93c4-375c-4815-9717-39852a96e411', busy: null, state: 'idle', canRun: true, report: null, acknowledged: [], pending: null, error: null };
    throw new Error('Unexpected command: ' + command);
  }); mockIPC(ipc);
  return { ipc, ready: () => { localVm = 'ready'; }, fail: () => { localVm = 'failed'; }, unreadable: () => { unavailable = true; }, readable: () => { unavailable = false; } };
}
beforeEach(() => localStorage.setItem('bridge.welcomeSeen.v1', '1'));
afterEach(() => { cleanup(); clearMocks(); vi.unstubAllGlobals(); localStorage.clear(); });

test.each([
  ['stale', undefined, 'Run it again', 'Tests need running', 'step-waiting'],
  ['stale', 1, 'Run it again', 'Tests need running', 'step-waiting'],
  ['unknown', undefined, 'Check again', 'Test result unknown', 'step-waiting'],
  ['unknown', 1, 'Check again', 'Test result unknown', 'step-waiting'],
  ['running', undefined, undefined, 'Running test', 'step-current'],
  ['passed', 0, 'See what it answered', 'Workspace ready', 'step-done'],
  ['failed', undefined, 'Check again', 'Its test failed', 'step-failed'],
  ['failed', 0, 'See what it answered', 'Its test failed', 'step-failed'],
  ['failed', 1, 'See what it answered', 'Its test failed', 'step-failed'],
  ['failed', 2, 'See what it answered', 'Its test failed', 'step-failed'],
] as const)('workspace card separates %s evidence (%s failures) from setup', (firstCheck, count, primary, badge, rowClass) => {
  render(<SetupProgress status={{ selected: 'localVm', localVm: 'ready', model: 'available' }} modelState="connected"
    firstCheck={firstCheck} firstTestResult={count === undefined ? undefined : { failed: count }}
    onCheckFirstTest={() => {}} onOpenExample={() => {}} busy={false} stopping={false}
    onCancel={() => {}} onRestart={() => {}} />);
  const region = screen.getByRole('region', { name: 'Workspace setup' });
  expect(within(region).queryByText('Setting up, step 4 of 4')).toBeNull();
  // The workspace card always reads Ready once the infrastructure itself is ready, even if the AI or its test failed.
  const pill = region.querySelector('.steps-head .pill');
  expect(pill?.className).toContain('status-passed');
  expect(pill?.textContent).toBe('Ready');
  const description = region.querySelector('.status-description');
  if (badge === 'Workspace ready') expect(description?.textContent).toBe('');
  else expect(description?.textContent).toBe(badge);
  // The test row keeps its own tone and label, separate from the workspace pill.
  const row = within(region).getByText('Run your first agent', { selector: 'li b' }).closest('li');
  expect(row?.className).toBe(rowClass);
  const result = within(region).queryByRole('button', { name: 'See what it answered' });
  expect(!!result).toBe(count !== undefined);
  if (result && (firstCheck === 'stale' || firstCheck === 'unknown')) expect(result.className).toBe('button button-secondary');
  if (primary) {
    const button = within(region).getByRole('button', { name: primary });
    expect(button.className).toBe('button button-primary');
  } else expect(region.querySelector('.button-primary')).toBeNull();
});

test('outside the guided run, a downloading workspace is one card with the native file bar and its details open', async () => {
  native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await screen.findByRole('heading', { name: 'This computer' });
  expect(screen.queryByText('Getting your workspace ready', { selector: 'p' })).toBeNull();
  expect(screen.queryByRole('list', { name: 'Setup steps' })).toBeNull();
  const card = screen.getByRole('region', { name: 'Workspace setup' });
  expect(within(card).getByText('Getting ready', { selector: '.pill' })).toBeTruthy();
  expect(screen.getByText('Installing cluster files, 1.2 of 3.0 GB')).toBeTruthy();
  const bar = screen.getByRole('progressbar');
  expect(screen.getAllByRole('progressbar')).toHaveLength(1);
  expect(Number(bar.getAttribute('aria-valuenow'))).toBe(40);
  expect(card.contains(bar)).toBe(true);
  expect(screen.getByRole('button', { name: 'Connect the AI' }).matches(':disabled')).toBe(false);
  expect(screen.getByText('Checking cluster files')).toBeTruthy();
  // Opened mid-install: native's time runs from the start of this run of setup, so that is what it says.
  expect(screen.getByText('Setup has been running for 20 seconds.')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Hide details' }));
  expect(screen.queryByText('Checking cluster files')).toBeNull();
});

test.each(['installing', 'starting'])('tab, footer and list agree on workspace step during %s', async state => {
  native(state); render(<App />); await openLocalSetup();
  expect(within(screen.getByRole('navigation')).getByText('Setting up, step 2 of 4')).toBeTruthy();
  expect(within(screen.getByRole('contentinfo')).getByText('Getting your workspace ready, step 2 of 4')).toBeTruthy();
  expect(document.querySelector('.setup-progress .pill')?.textContent).toBe(state === 'starting' ? 'Starting' : 'Getting ready');
  expect(document.querySelector('.setup-progress .pill')?.className).toBe('pill status-running');
  expect(screen.getByRole('button', { name: 'Connect the AI' }).hasAttribute('disabled')).toBe(false);
  expect(screen.getByText('Choose now to connect automatically when the workspace is ready.')).toBeTruthy();
});

test('one setup stack stays independent of the AI and introduction stack', async () => {
  // While the choice is still early the model heading portals into the Workspace steps row; once
  // ready it moves to its own sidebar card, independent of the Workspace progress stack.
  const { ready } = native(); render(<App />); await openLocalSetup(); ready();
  const model = await waitFor(() => {
    const heading = screen.getByRole('heading', { name: 'Connect the AI' });
    expect(heading.className).not.toContain('sr-only');
    screen.getByRole('list', { name: 'Setup steps' });
    return heading.closest('section')!;
  });
  const steps = screen.getByRole('list', { name: 'Setup steps' });
  const progress = screen.getByRole('region', { name: 'Workspace setup' });
  expect(progress.closest('.setup-column')).toBeTruthy();
  expect(model.closest('.setup-column')).toBeTruthy();
  expect(model.closest('.setup-column')).not.toBe(progress.closest('.setup-column'));
  expect(steps.closest('section')).toBe(progress);
  // The Meet card unmounts once the workspace is ready; it no longer shares a column with the model.
  expect(document.querySelector('.workspace-meet')).toBeNull();
});

test.each([12000, 95000])('startup stays indeterminate with observed elapsed time at %s ms', async elapsedMs => {
  native('starting', { phase: 'starting', bytes: null, totalBytes: null, elapsedMs, remainingMs: null }); render(<App />); await openLocalSetup();
  const bar = await screen.findByRole('progressbar', { name: 'Workspace setup progress' });
  expect(bar.hasAttribute('aria-valuenow')).toBe(false);
  expect(screen.getByText(`${elapsedMs / 1000} seconds elapsed`)).toBeTruthy();
  expect(screen.queryByText(/estimate|seconds left/)).toBeNull();
});

test('unavailable progress never fabricates bytes or time left, and the bar stays indeterminate', async () => {
  native('installing', null); render(<App />); await openLocalSetup();
  await screen.findByRole('region', { name: 'Workspace setup' });
  expect(screen.getByRole('progressbar').hasAttribute('aria-valuenow')).toBe(false);
  expect(screen.queryByText(/seconds left|minute left|of .*GiB/)).toBeNull();
});

test('readiness removes the bar without moving completed rows', async () => {
  // The guided first run keeps one list of steps from start to readiness.
  localStorage.setItem('bridge.firstRun.v1', 'active');
  const { ready } = native('starting', { phase: 'starting', bytes: null, totalBytes: null, elapsedMs: 31000, remainingMs: null }); render(<App />); await openLocalSetup();
  await screen.findByRole('progressbar');
  const list = screen.getByRole('list', { name: 'Setup steps' });
  const rows = within(list).getAllByRole('listitem');
  ready();
  await waitFor(() => expect(screen.queryByRole('progressbar')).toBeNull(), { timeout: 2000 });
  expect(within(list).getAllByRole('listitem')).toEqual(rows);
  expect(rows.slice(0, 2).map(row => row.className)).toEqual(['step-done', 'step-done']);
  expect(within(screen.getByRole('navigation')).getByText('Setting up, step 3 of 4')).toBeTruthy();
});

test('startup details never reuse the previous file phase timing', async () => {
  native('starting', { phase: 'materializing', bytes: 100, totalBytes: 100, elapsedMs: 54000, remainingMs: 1000 });
  render(<App />); await openLocalSetup();
  // On its own card the phases are open from the start.
  expect(await screen.findByText('Starting the workspace', { selector: 'dt' })).toBeTruthy();
  expect(screen.queryByText(/54 seconds|second left|in this file step/)).toBeNull();
  expect(screen.getByRole('progressbar').hasAttribute('aria-valuenow')).toBe(false);
});

test('the active Clusters tab replaces the local setup header without workspace effects', async () => {
  const { ipc } = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  // Outside the guided run the workspace card page has the same way back as This computer.
  expect(screen.getByRole('button', { name: 'Back to clusters' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Choose where agents run' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  await screen.findByRole('region', { name: 'This computer' });
  expect(ipc.mock.calls.some(([cmd]) => ['setup_cancel_local', 'setup_change_local'].includes(cmd))).toBe(false);
  await openLocalSetup(user);
  expect(screen.getByRole('button', { name: 'Back to clusters' })).toBeTruthy();
});

test.each(['installing', 'ready'])('returning from Designer keeps the %s local view; active Clusters returns to Places', async phase => {
  const { ipc } = native(phase); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  const local = screen.getByRole('region', { name: 'Workspace setup' });
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  expect(screen.getByRole('region', { name: 'Workspace setup' })).toBe(local);
  expect(screen.queryByRole('button', { name: 'Use a cluster instead' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Use a cluster you already have instead' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  expect(await screen.findByRole('region', { name: 'This computer' })).toBeTruthy();
  expect(document.querySelector('.host-chip')?.textContent).toContain('This computer');
  expect(ipc.mock.calls.some(([cmd]) => ['setup_cancel_local', 'setup_change_local', 'setup_select_local', 'cluster_admit', 'cluster_contexts'].includes(cmd))).toBe(false);
  await user.click(screen.getByRole('button', { name: 'Add a cluster' }));
  await screen.findByRole('heading', { name: 'Add a cluster' });
  expect(screen.getByRole('button', { name: 'Back to clusters' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  expect(await screen.findByRole('region', { name: 'This computer' })).toBeTruthy();
});

test('clicking the active Clusters tab on Places cannot arm a later polling focus jump', async () => {
  const sim = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  await screen.findByRole('region', { name: 'This computer' });
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  const add = screen.getByRole('button', { name: 'Add a cluster' });
  add.focus();
  sim.ready();
  await waitFor(() => expect(within(screen.getByRole('region', { name: 'This computer' })).getByRole('button', { name: 'Connect the AI' })).toBeTruthy());
  expect(document.activeElement).toBe(add);
});

test('keyboard Cancel then start again calls native retry and keeps the Meet panel', async () => {
  const { ipc } = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  const cancel = await screen.findByRole('button', { name: 'Cancel' }); cancel.focus();
  await user.keyboard('{Enter}');
  const retry = await screen.findByRole('button', { name: 'Start again' });
  expect(screen.getByText('Setup is paused. Choose Start again to resume.')).toBeTruthy();
  retry.focus(); await user.keyboard(' ');
  await screen.findByRole('button', { name: 'Cancel' });
  expect(ipc.mock.calls.filter(([c]) => c === 'setup_cancel_local')).toHaveLength(1);
  expect(ipc.mock.calls.filter(([c]) => c === 'setup_select_local')).toHaveLength(1);
});

test('Meet opens the owned example for editing without Run commands', async () => {
  // Outside the guided run Meet waits beside a paused setup; while the workspace downloads it is two cards.
  const { ipc } = native('cancelled'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  expect(await screen.findByRole('heading', { name: 'web-reader' })).toBeTruthy();
  expect(screen.getByText('Answers from the web page named in the request')).toBeTruthy();
  expect(within(screen.getByRole('navigation')).getByText('Ready after setup')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Read its instructions' }));
  const main = screen.getByRole('main', { name: 'web-reader' });
  expect(within(main).getByText('Fetch before answering.')).toBeTruthy();
  const run = within(main).getByRole('button', { name: 'Run tests' });
  expect(run.matches(':disabled')).toBe(true);
  // Its reason is the styled tip and the group's name: one tooltip, no native title over it.
  expect(run.hasAttribute('title')).toBe(false);
  expect(run.closest('[role="group"]')?.getAttribute('aria-label')).toBe('Run tests: Waiting for the workspace to start.');
  expect(run.parentElement?.querySelector('.control-tip')?.textContent).toBe('Waiting for the workspace to start.');
  await user.click(within(main).getByRole('button', { name: 'File' }));
  const editor = screen.getByRole('textbox', { name: 'Agent file' }) as HTMLTextAreaElement;
  expect(editor.readOnly).toBe(false); editor.focus(); await user.keyboard('{Control>}s{/Control}');
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
  expect(ipc.mock.calls.some(([c]) => ['agent_save', 'agent_run', 'agent_run_status', 'workspace_catalog'].includes(c))).toBe(false);
  expect(within(screen.getByRole('navigation')).getByText((_, node) => node?.tagName === 'SMALL' && node.textContent === 'web-reader, ready to edit')).toBeTruthy();
});

test('unreadable setup status keeps owned editing but never admits Run or discovery', async () => {
  const { ipc, unreadable } = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Designer' }));
  unreadable();
  await waitFor(() => expect(within(screen.getByRole('contentinfo')).getAllByText('Workspace unavailable').length).toBeGreaterThan(0));
  await user.click(screen.getByRole('button', { name: 'File' }));
  expect((screen.getByRole('textbox', { name: 'Agent file' }) as HTMLTextAreaElement).readOnly).toBe(false);
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
  expect(ipc.mock.calls.some(([c]) => ['agent_save', 'agent_run_status', 'workspace_catalog'].includes(c))).toBe(false);
});

test('setup readiness does not reopen the already editable document', async () => {
  const { ipc, ready } = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Designer' }));
  await screen.findByRole('textbox', { name: 'Instructions' });
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
  ready();
  await within(screen.getByRole('contentinfo')).findByText('Connect the AI, step 3 of 4', {}, { timeout: 2000 });
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
  await user.click(screen.getByRole('button', { name: 'File' }));
  expect((screen.getByRole('textbox', { name: 'Agent file' }) as HTMLTextAreaElement).readOnly).toBe(false);
});

test('an established Designer stays editable when a running workspace later fails', async () => {
  const { ipc, fail } = native('ready'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Read its instructions' }));
  await screen.findByRole('heading', { name: 'web-reader', level: 1 });
  await user.click(screen.getByRole('button', { name: 'File' }));
  const editor = screen.getByRole('textbox', { name: 'Agent file' }); fail();
  await within(screen.getByRole('contentinfo')).findByText("Your workspace didn't start. Bridge couldn't tell why.", {}, { timeout: 2000 });
  expect(screen.getByRole('textbox', { name: 'Agent file' })).toBe(editor);
  expect((editor as HTMLTextAreaElement).readOnly).toBe(false);
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
});

test('failure is one plain red step, native details stay behind disclosure', async () => {
  native('failed'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  const alert = await screen.findByRole('alert');
  expect(alert.textContent).toContain("Your workspace didn't start. Bridge couldn't tell why.");
  expect(alert.closest('li')?.classList.contains('step-failed')).toBe(true);
  expect(screen.queryByText('PRIVATE_NATIVE_DETAIL')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Show details' }));
  expect(screen.getByText('PRIVATE_NATIVE_DETAIL')).toBeTruthy();
});

test('Designer opens owned editing while the first native setup observation is pending', async () => {
  const { ipc } = native(); let observe!: (value: unknown) => void;
  mockIPC(command => command === 'setup_status' ? new Promise(resolve => { observe = resolve; }) : ipc(command));
  const user = userEvent.setup(); render(<App />);
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  await screen.findByRole('heading', { name: 'web-reader', level: 1 });
  expect(ipc.mock.calls.filter(([command]) => command === 'agent_open')).toHaveLength(1);
  observe({ selected: 'localVm', localVm: 'installing', model: 'locked' });
  await within(screen.getByRole('contentinfo')).findByText('Getting your workspace ready, step 2 of 4');
  expect(screen.getByRole('button', { name: 'Run tests' }).matches(':disabled')).toBe(true);
});

test('opening Designer while Continue awaits native admission opens editing but not Run', async () => {
  const { ipc } = native(); let admit!: (value: unknown) => void; let started = false;
  mockIPC(command => command === 'setup_status' ? { selected: started ? 'localVm' : null, localVm: started ? 'installing' : 'idle', model: 'locked' }
    : command === 'setup_select_local' ? new Promise(resolve => { admit = resolve; }) : ipc(command));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Continue' }));
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  await screen.findByRole('heading', { name: 'web-reader', level: 1 });
  expect(ipc.mock.calls.filter(([command]) => command === 'agent_open')).toHaveLength(1);
  expect(screen.getByRole('button', { name: 'Run tests' }).matches(':disabled')).toBe(true);
  started = true; admit({ selected: 'localVm', localVm: 'installing', model: 'locked' });
  await within(screen.getByRole('contentinfo')).findByText('Getting your workspace ready, step 2 of 4');
});

test('a failed example read is not presented as an endless load', async () => {
  const { ipc } = native('cancelled'); mockIPC(command => command === 'setup_example' ? Promise.reject('unavailable') : ipc(command)); render(<App />); await openLocalSetup();
  expect(await screen.findByText('The example could not be opened. Try opening Designer.')).toBeTruthy();
  expect(screen.queryByText('Opening the example\'s introduction…')).toBeNull();
});

test.each(['running', 'passed', 'failed', 'unknown'] as const)('the last setup step reflects actual %s run evidence', async result => {
  const { ipc } = native('ready');
  const snapshot = { documentId: '9b2b93c4-375c-4815-9717-39852a96e411', busy: null, state: result === 'running' ? 'running' : 'complete', canRun: result !== 'running', report: result === 'running' ? null : { verdict: result, cases: [{ id: 'checksum', question: 'What did the page say?', phase: 'Succeeded', answer: 'checksum', completedTools: ['web_fetch'], verdict: result, assertions: [{ id: 'value', kind: 'contains', expected: 'checksum', verdict: result }] }] }, acknowledged: [], pending: null, error: null };
  mockIPC(command => command === 'agent_run_status' ? snapshot : ipc(command));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  // A test result is shown only for a ready workspace whose AI is connected.
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByText('Connected', { selector: '.steps-head .pill' });
  await user.click(await screen.findByRole('button', { name: 'Read its instructions' }));
  await screen.findByRole('heading', { name: 'web-reader', level: 1 });
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  await waitFor(() => expect(screen.getByText('Run your first agent', { selector: 'li b' }).closest('li')!.textContent).toContain({ running: 'Running', passed: 'Its test passed', failed: 'Its test failed', unknown: 'Result unknown' }[result]));
  if (result === 'running') expect(screen.getByText('Run your first agent', { selector: 'li b' }).closest('li')!.getAttribute('aria-current')).toBeNull();
});

test('observed workspace failure and restart preserves an owned draft after a failed save', async () => {
  const { ipc, fail } = native('ready'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Read its instructions' }));
  await screen.findByRole('heading', { name: 'web-reader', level: 1 });
  await user.click(screen.getByRole('button', { name: 'File' }));
  const editor = screen.getByRole('textbox', { name: 'Agent file' }) as HTMLTextAreaElement;
  await user.type(editor, 'Retained draft');
  // Autosave tries once more before it says so.
  await screen.findByText('Your changes could not be saved. Your draft is still here.', undefined, { timeout: 3000 });
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  await user.click(screen.getByRole('button', { name: 'Connect the AI' }));
  fail(); fireEvent.focus(window);
  await user.click(await screen.findByRole('button', { name: 'Try again' }));
  await screen.findByRole('heading', { name: 'This computer', level: 1 });
  expect(screen.queryByRole('button', { name: 'Continue' })).toBeNull();
  await within(screen.getByRole('contentinfo')).findByText('Getting your workspace ready, step 2 of 4');
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  expect(screen.getByRole('textbox', { name: 'Agent file' })).toBe(editor);
  expect(editor.value).toContain('Retained draft');
  expect(ipc.mock.calls.filter(([c]) => c === 'agent_open')).toHaveLength(1);
});

test('the AI step resets after a connected workspace leaves ready', async () => {
  const { fail } = native('ready'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByText('Connected', { selector: '.steps-head .pill' }); fail();
  await within(screen.getByRole('contentinfo')).findByText("Your workspace didn't start. Bridge couldn't tell why.", {}, { timeout: 2000 });
  expect(screen.queryByText('Connected', { selector: 'li span' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Remove sign-in' })).toBeNull();
});

test('a delayed Cancel shows pending stop near the top instead of old byte progress', async () => {
  const { ipc } = native(); let done!: (value: unknown) => void;
  mockIPC(command => command === 'setup_cancel_local' ? new Promise(resolve => { done = resolve; }) : ipc(command));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Cancel' }));
  expect(screen.getByText('Stopping the workspace…')).toBeTruthy();
  expect(screen.queryByRole('progressbar')).toBeNull();
  done({ selected: 'localVm', localVm: 'cancelled', model: 'locked' });
  await screen.findByRole('button', { name: 'Start again' });
});

test('a delayed Cancel blocks duplicate native mutations and admits one subsequent retry', async () => {
  const { ipc } = native(); let stop!: (value: unknown) => void;
  let status = { selected: 'localVm', localVm: 'installing', model: 'locked' };
  const commands = vi.fn(command => command === 'setup_status' ? status
    : command === 'setup_cancel_local' ? new Promise(resolve => { stop = resolve; })
    : command === 'setup_select_local' ? (status = { selected: 'localVm', localVm: 'installing', model: 'locked' })
    : ipc(command));
  mockIPC(commands);
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.dblClick(await screen.findByRole('button', { name: 'Cancel' }));
  expect(screen.getByText('Stopping the workspace…')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start again' })).toBeNull();
  expect(commands.mock.calls.filter(([cmd]) => cmd === 'setup_cancel_local')).toHaveLength(1);
  expect(commands.mock.calls.some(([cmd]) => cmd === 'setup_select_local')).toBe(false);
  status = { selected: 'localVm', localVm: 'cancelled', model: 'locked' }; stop(status);
  await user.click(await screen.findByRole('button', { name: 'Start again' }));
  await screen.findByRole('button', { name: 'Cancel' });
  expect(commands.mock.calls.filter(([cmd]) => cmd === 'setup_select_local')).toHaveLength(1);
  expect(commands.mock.calls.some(([cmd]) => cmd === 'setup_change_local')).toBe(false);
});

test('Cancel and Start again restore keyboard focus after replacing the action', async () => {
  native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Cancel' }));
  await screen.findByRole('button', { name: 'Start again' });
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'This computer', level: 1 }));
  await user.click(screen.getByRole('button', { name: 'Start again' }));
  await screen.findByRole('button', { name: 'Cancel' });
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'This computer', level: 1 }));
});

test('an observed unconfirmed stop retains the selected workspace without admitting another setup', async () => {
  const { ipc } = native('failed');
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  mockIPC(command => command === 'setup_status' ? { selected: 'localVm', localVm: 'failed', model: 'locked',
    workspaceFailure: { cause: 'stopUnconfirmed', operation: 'stop', codes: [] } } : ipc(command));
  render(<App />); await openLocalSetup();
  expect(await screen.findByRole('button', { name: 'Quit Bridge' })).toBeTruthy();
  expect(screen.getByRole('heading', { name: 'This computer', level: 1 })).toBeTruthy();
  expect(screen.queryByRole('button', { name: /Start|Continue|Try again/ })).toBeNull();
  // Restart stays in view, disabled, so the remedy reads as Quit Bridge first.
  expect((screen.getByRole('button', { name: 'Restart workspace' }) as HTMLButtonElement).disabled).toBe(true);
  expect(ipc.mock.calls.some(([c]) => ['setup_select_local', 'setup_change_local'].includes(c))).toBe(false);
});

test('ready workspace navigation offers no normal Stop and never mutates the selected workspace', async () => {
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  const { ipc } = native('ready'); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await screen.findByRole('region', { name: 'Workspace' });
  expect(screen.queryByRole('button', { name: /Stop.*workspace|^Start$|Restart workspace/ })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  await openLocalSetup(user);
  expect(screen.queryByRole('button', { name: /Stop.*workspace|^Start$/ })).toBeNull();
  expect(ipc.mock.calls.some(([c]) => ['setup_cancel_local', 'setup_select_local', 'setup_change_local'].includes(c))).toBe(false);
});

test('an unreadable status makes the card unavailable instead of keeping the last running snapshot, and recovery keeps the queued choice', async () => {
  const { ipc, unreadable, readable } = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(screen.getByRole('progressbar')).toBeTruthy();
  const card = () => within(screen.getByRole('region', { name: 'Workspace setup' }));
  expect(card().getByText('Getting ready', { selector: '.pill' })).toBeTruthy();
  unreadable();
  await waitFor(() => expect(within(screen.getByRole('contentinfo')).getAllByText('Workspace unavailable').length).toBeGreaterThan(0), { timeout: 3000 });
  expect(screen.getByText('Workspace status is unavailable.', { selector: '.workspace-steps > [role="status"]' })).toBeTruthy();
  expect(card().queryByText('Setting up, step 2 of 4')).toBeNull();
  expect(screen.queryByRole('progressbar')).toBeNull();
  expect(screen.queryByText(/Installing, 1.1 GiB/)).toBeNull();
  expect(card().getByText('Workspace status is unavailable.')).toBeTruthy();
  // The card is a last-known snapshot, not a live observation: nothing runs.
  expect(card().getByText('Status unavailable', { selector: '.pill' }).className).toContain('status-needs-you');
  expect(screen.getByText('Queued', { selector: '.pill' })).toBeTruthy();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(0);
  readable();
  await waitFor(() => expect(screen.getByRole('progressbar')).toBeTruthy(), { timeout: 3000 });
  expect(card().getByText('Getting ready', { selector: '.pill' })).toBeTruthy();
  expect(screen.getByText('Queued', { selector: '.pill' })).toBeTruthy();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(0);
});

test.each([
  ['a workspace that is installing again', { selected: 'localVm', localVm: 'installing', model: 'locked' }, 'idle'],
  ['a disconnected workspace', { selected: 'localVm', localVm: 'ready', model: 'available' }, 'idle'],
  ['a failed AI connection', { selected: 'localVm', localVm: 'ready', model: 'available' }, 'failed'],
] as const)('a kept passed result is not shown for %s', (_name, status, modelState) => {
  render(<SetupSteps status={status} busy={false} stopping={false} modelState={modelState} firstCheck="passed" onRestart={() => {}} />);
  expect(screen.getByText('Run your first agent', { selector: 'li b' }).closest('li')!.textContent).toBe('Run your first agentWaiting');
});

test('stopping takes precedence over the last ready workspace row', () => {
  render(<SetupSteps status={{ selected: 'localVm', localVm: 'ready', model: 'available' }} busy stopping modelState="connected" onRestart={() => {}} />);
  expect(screen.getByText('Get your workspace ready', { selector: 'li b' }).closest('li')!.textContent).toBe('Get your workspace readyStopping');
});

test('a passed result is shown only once the workspace is ready and the AI is connected', () => {
  render(<SetupSteps status={{ selected: 'localVm', localVm: 'ready', model: 'available' }} busy={false} stopping={false} modelState="connected" firstCheck="passed" onRestart={() => {}} />);
  expect(screen.getByText('Run your first agent', { selector: 'li b' }).closest('li')!.textContent).toBe('Run your first agentIts test passed');
});
