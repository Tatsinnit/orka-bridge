import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App';
import Model from './Model';
import { type FreshStatus, freshDetails, isFreshPlan, isFreshStatus } from './fresh';
import { formatNeededGB, formatRequirementGB } from './requirements';
import type { SetupStatus } from './state';
import { openLocalSetup } from './test-navigation';

const transaction = '40000000-0000-4000-8000-000000000004';
const retired = 'C:\\Users\\you\\AppData\\Local\\ai.orka.bridge\\discarded-40000000-0000-4000-8000-000000000004';
const refused = { kind: 'modelReconnect', message: 'SECRET', cleanup: ['disconnectRetainedModel', 'refused'] };
let status: SetupStatus;
let fresh: () => Promise<FreshStatus>;
let refusals: unknown[] = [];
// Native holds the workspace's lock while a fresh workspace replaces it; its update status then reads busy.
let lockHeld = false;
// Holds status reads, to look at what shows between a reply and the status read after it.
let statusGate: Promise<void> | undefined;
const upgradeNone = { state: 'none', transaction: null, createdAt: null, sourceReleases: [], targetRelease: null, retainedAllocatedBytes: null, additionalBytes: null, credential: 'absent', busy: false, error: null, repeated: false, canReplace: false, canRestore: false, canCancel: false };
const ipc = vi.fn((command: string): unknown => {
  if (command === 'setup_status') return statusGate ? statusGate.then(() => status) : status;
  if (command === 'setup_requirements') return null;
  if (command === 'setup_connect_model' || command === 'setup_remove_model') throw refusals.shift() ?? refused;
  if (command === 'setup_check_model') return { account: 'octocat', models: [{ id: 'gpt-4.1' }], preselected: 'gpt-4.1' };
  if (command === 'setup_select_local') return status = { selected: 'localVm', localVm: 'starting', model: 'locked', modelSupported: true };
  if (command === 'workspace_fresh_start') return fresh();
  if (command === 'workspace_upgrade_status' && lockHeld) return { ...upgradeNone, busy: true };
  if (command === 'agents_list') return [];
  if (command === 'agent_creation_root') return '/agents';
  if (command === 'cluster_contexts') return [];
  throw Error('Unexpected command: ' + command);
});
let clipboard = '';
// user-event installs its own clipboard; watch what Bridge writes to it.
function watchCopies() { vi.spyOn(navigator.clipboard, 'writeText').mockImplementation(async text => { clipboard = text; }); }
beforeEach(() => {
  vi.stubGlobal('isTauri', true); localStorage.setItem('bridge.welcomeSeen.v1', '1');
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  status = { selected: 'localVm', localVm: 'ready', model: 'available', modelSupported: true, workspaceFreshPlan: { image: { kind: 'cached' } } };
  refusals = []; lockHeld = false; statusGate = undefined;
  fresh = async () => ({ state: 'replaced', transaction, ai: 'removed', reclaimable: [retired], cleaning: true });
  clipboard = ''; ipc.mockClear(); mockIPC(ipc);
});
afterEach(() => { cleanup(); clearMocks(); vi.unstubAllGlobals(); localStorage.clear(); });
const calls = (name: string) => ipc.mock.calls.filter(([command]) => command === name);
async function observe(value: SetupStatus) { status = value; await act(async () => window.dispatchEvent(new Event('focus'))); }

async function stuck() {
  const user = userEvent.setup(); watchCopies();
  render(<App />);
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  // The first refusal offers Check again once.
  expect((await screen.findByRole('alert')).textContent).toContain("Bridge couldn't remove the previous AI connection from the workspace.");
  expect(screen.queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  // The second goes straight to the way out, instead of another round.
  await screen.findByRole('button', { name: 'Start a fresh workspace' });
  return user;
}

// One rule for every stuck class. Each row: the refusals native gives, and how many Connect presses reach the way out.
test.each([
  ['a connection Bridge cannot name (connectionUnknown) is stuck at once', [{ kind: 'modelReconnect', cleanup: ['connectionUnknown', 'refused'] }], 1],
  ['a removal the workspace refuses is stuck after Check again is refused too', [refused, refused], 2],
  ['a connectionUnknown after an earlier refusal is stuck at once', [refused, { kind: 'modelReconnect', cleanup: ['connectionUnknown', 'refused'] }], 2],
])('%s', async (_, replies, presses) => {
  refusals = [...replies];
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  if (presses > 1) {
    await screen.findByRole('alert');
    expect(screen.queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Check again' }));
  }
  expect(await screen.findByRole('button', { name: 'Start a fresh workspace' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  expect(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).toBeTruthy();
});

test('a cleanup that may only be slow (not refused) keeps Check again, never the fresh workspace', async () => {
  refusals = [{ kind: 'modelReconnect', cleanup: ['modelStatus', 'timeout'] }, { kind: 'modelReconnect', cleanup: ['modelStatus', 'timeout'] }];
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await user.click(await screen.findByRole('button', { name: 'Check again' }));
  await screen.findByRole('button', { name: 'Check again' });
  expect(screen.queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
});

test('the stuck AI card leads to one confirmation, then the ordinary first-setup screen', async () => {
  const user = await stuck();
  const alert = screen.getByRole('alert');
  expect(alert.textContent).toContain('A fresh workspace is the sure way back: Bridge replaces the workspace on this computer, keeps your agent files, and you connect the AI again.');
  expect(alert.textContent).not.toContain("can't start one from this card yet");
  expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull();
  expect(screen.queryByRole('button', { name: /^Remove (sign-in|saved sign-in)$/ })).toBeNull();
  expect(screen.getByRole('button', { name: 'Start a fresh workspace' }).classList.contains('button-primary')).toBe(true);
  // One confirmation, in the glossary's words, with the keeping action first.
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  const confirm = await screen.findByRole('region', { name: 'Start a fresh workspace?' });
  expect(document.activeElement).toBe(within(confirm).getByRole('heading', { name: 'Start a fresh workspace?' }));
  expect(within(confirm).getAllByRole('listitem').map(item => item.textContent)).toEqual([
    'The workspace on this computer is replaced with a new one. Bridge stops it first.',
    'Your agent files, test results, Send history, and saved Chat and Try a task history are kept.',
    'Bridge removes its saved AI sign-in or key, and you connect the AI again.',
    'The local cluster’s agents, tasks and answers that exist only in the workspace are lost. Saved conversation history is read-only; live conversations don’t carry over. Running your tests again puts your agents back on the local cluster.',
    'Bridge reuses the download already on this computer.',
  ]);
  expect(within(confirm).getAllByRole('button').map(button => button.textContent)).toEqual(['Keep this workspace', 'Start a fresh workspace']);
  await user.click(within(confirm).getByRole('button', { name: 'Keep this workspace' }));
  expect(screen.queryByRole('region', { name: 'Start a fresh workspace?' })).toBeNull();
  expect(calls('workspace_fresh_start')).toHaveLength(0);
  // Confirmed: the replacement shows while it runs, and the renderer sends nothing with it.
  let finish!: (value: FreshStatus) => void;
  fresh = () => new Promise(resolve => { finish = resolve; });
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const replacing = await screen.findByRole('region', { name: 'Starting a fresh workspace' });
  expect(within(replacing).getByRole('status').textContent).toBe('Stopping the workspace and setting it aside. Your agent files are kept.');
  expect(calls('workspace_fresh_start')).toEqual([['workspace_fresh_start', {}]]);
  status = { selected: 'localVm', localVm: 'installing', model: 'locked', modelSupported: true, workspaceProgress: { phase: 'verifying', bytes: null, totalBytes: null, elapsedMs: 1000, remainingMs: null },
    workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [retired], cleaning: true } };
  await act(async () => { finish({ state: 'replaced', transaction, ai: 'removed', reclaimable: [retired], cleaning: true }); });
  // The ordinary first-setup screen: the workspace getting ready beside the AI card, which can check Copilot early.
  const setup = await screen.findByRole('region', { name: 'Workspace setup' });
  expect(within(setup).getByRole('progressbar', { name: 'Workspace setup progress' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Workspace' })).toBeNull();
  expect(screen.getByRole('heading', { name: 'This computer', level: 1 })).toBeTruthy();
  expect(screen.getByRole('radio', { name: 'GitHub Copilot' })).toBeTruthy();
  expect((screen.getByRole('button', { name: 'Connect the AI' }) as HTMLButtonElement).disabled).toBe(false);
  const done = screen.getByRole('region', { name: 'Fresh workspace' });
  expect(within(done).getByRole('status').textContent).toBe('Fresh workspace started. Your agent files are kept. Connect the AI again when the workspace is ready.');
  expect(within(done).getByText('Deleting the previous workspace…')).toBeTruthy();
  expect(screen.queryByText("Bridge couldn't remove the previous AI connection from the workspace.", { exact: false })).toBeNull();
  // Deleted in the background: the note goes quiet once it is done.
  await observe({ ...status, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false } });
  await waitFor(() => expect(screen.queryByText('Deleting the previous workspace…')).toBeNull());
  expect(screen.queryByText(/delete this folder/)).toBeNull();
  // The new workspace runs its first test automatically again once the AI is connected.
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('pending');
});

test('a stop that cannot be confirmed refuses and says the workspace is as it was', async () => {
  fresh = async () => { status = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Stopping the local VM failed', workspaceFailure: { operation: 'stop', cause: 'stopUnconfirmed', codes: [] }, workspaceFresh: { state: 'refused', reason: 'stopUnconfirmed', restarted: false } }; return { state: 'refused', reason: 'stopUnconfirmed', restarted: false }; };
  const user = await stuck();
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const heading = await screen.findByRole('heading', { name: "Bridge didn't start a fresh workspace" });
  const card = heading.closest('section')!;
  expect(card.textContent).toContain("Bridge couldn't confirm the workspace stopped, so it didn't replace it. Quit Bridge and reopen it, then try again.");
  expect(card.textContent).toContain('The workspace on this computer is as it was. Nothing was moved or deleted.');
  await user.click(within(card).getByRole('button', { name: 'Copy details for help' }));
  expect(clipboard).toBe('Bridge fresh workspace\nFresh workspace: refused (stopUnconfirmed)');
  await user.click(within(card).getByRole('button', { name: 'Done' }));
  expect(screen.queryByRole('heading', { name: "Bridge didn't start a fresh workspace" })).toBeNull();
});

test.each([
  ['a lost reply', () => { throw Error('IPC reply lost'); }],
  ['an unreadable reply', () => ({ state: 'refused', reason: 'unavailable', restarted: false, path: '/x' })],
])('%s is unconfirmed, never nothing changed, until native status shows the replacement and its reset', async (_, reply) => {
  const user = await stuck();
  // The workspace is replaced natively although its reply never arrives.
  fresh = async () => {
    status = { selected: 'localVm', localVm: 'installing', model: 'locked', modelSupported: true, workspaceProgress: { phase: 'verifying', bytes: null, totalBytes: null, elapsedMs: 1000, remainingMs: null },
      workspaceFresh: { state: 'replacing' } };
    return reply() as FreshStatus;
  };
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  await waitFor(() => expect(screen.queryByText('Nothing was moved or deleted', { exact: false })).toBeNull());
  expect(screen.queryByRole('heading', { name: "Bridge didn't start a fresh workspace" })).toBeNull();
  await observe({ ...status, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [retired], cleaning: true } });
  // Reconciled from status: the ordinary first-setup screen, as for a reply that arrived.
  expect(await screen.findByRole('region', { name: 'Workspace setup' })).toBeTruthy();
  expect(within(screen.getByRole('region', { name: 'Fresh workspace' })).getByRole('status').textContent).toBe('Fresh workspace started. Your agent files are kept. Connect the AI again when the workspace is ready.');
  expect(screen.queryByText('Nothing was moved or deleted', { exact: false })).toBeNull();
  // The new workspace's AI card starts over: nothing the stuck one learned applies to it.
  expect(screen.queryByText("Bridge couldn't remove the previous AI connection from the workspace.", { exact: false })).toBeNull();
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('pending');
});

test('a lost reply with no change natively stays unconfirmed and says how Bridge settles it', async () => {
  const user = await stuck();
  fresh = async () => { throw Error('IPC reply lost'); };
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const heading = await screen.findByRole('heading', { name: "Bridge couldn't confirm the fresh workspace" });
  const card = heading.closest('section')!;
  expect(card.textContent).toContain('it may have stopped the workspace and set it aside');
  expect(card.textContent).toContain('quit Bridge and reopen it');
  expect(card.textContent).not.toContain('Nothing was moved');
  // An unchanged status is no answer: it stays unconfirmed.
  await observe({ ...status });
  expect(screen.getByRole('heading', { name: "Bridge couldn't confirm the fresh workspace" })).toBeTruthy();
  await user.click(within(card).getByRole('button', { name: 'Copy details for help' }));
  expect(clipboard).toBe('Bridge fresh workspace\nFresh workspace: reply not confirmed');
});

test('a workspace with different cluster files offers a fresh workspace beside Open the matching Bridge version', async () => {
  status = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Image(WorkspaceVersionUnsupported)', workspaceFailure: { operation: 'verify', cause: 'workspaceVersionUnsupported', codes: [] } };
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  expect(within(card).getByText('Open the matching Bridge version.', { selector: 'p' })).toBeTruthy();
  expect(within(card).getByText('Or start a fresh workspace on this computer. Your agent files are kept.')).toBeTruthy();
  const offer = within(card).getByRole('button', { name: 'Start a fresh workspace' });
  // Restart can't fix different cluster files, so the fresh workspace is the one primary action.
  expect(offer.classList.contains('button-primary')).toBe(true);
  const restart = within(card).getByRole('button', { name: 'Restart workspace' }) as HTMLButtonElement;
  expect(restart.disabled).toBe(true);
  expect(restart.classList.contains('button-secondary')).toBe(true);
  await user.click(offer);
  expect(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).toBeTruthy();
});

test('an ordinary start failure offers a fresh workspace only after the same failure follows a retry', async () => {
  const failed: SetupStatus = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Protocol(ConnectionReset)', workspaceFailure: { operation: 'start', cause: 'guestConnection', codes: [] } };
  status = failed;
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  expect(within(card).queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
  await user.click(within(card).getByRole('button', { name: 'Restart workspace' }));
  await observe(failed);
  expect(await within(card).findByRole('button', { name: 'Start a fresh workspace' })).toBeTruthy();
  expect(within(card).getByText('If it keeps failing, start a fresh workspace on this computer. Your agent files are kept.')).toBeTruthy();
  // A different failure afterwards is a new one, with its own Try again first.
  await observe({ ...failed, workspaceFailure: { operation: 'services', cause: 'services', codes: [] } });
  await waitFor(() => expect(within(card).queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull());
});

test('a missing or incomplete VM engine never offers a fresh workspace, even after the same failure follows a retry', async () => {
  const failed: SetupStatus = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Starting the local VM failed: The VM engine beside Bridge is missing or incomplete: The system cannot find the path specified. (os error 3)', workspaceFailure: { operation: 'begin', cause: 'engineMissing', codes: [3] }, workspaceFreshPlan: { image: { kind: 'cached' } } };
  status = failed;
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  expect(within(card).getByText('Extract the whole download again, then open Bridge from the extracted folder.')).toBeTruthy();
  await user.click(within(card).getByRole('button', { name: 'Restart workspace' }));
  await observe(failed);
  await within(card).findByRole('button', { name: 'Restart workspace' });
  expect(within(card).queryByRole('button', { name: /fresh workspace/i })).toBeNull();
  expect(within(card).queryByText(/start a fresh workspace/i)).toBeNull();
  expect(calls('workspace_fresh_start')).toHaveLength(0);
});

// A fresh workspace can't help a cause Bridge can't name, nor one before any stage began (a folder missing beside the
// app): it isn't offered even after the same failure follows a retry. Try again and Copy details stay.
test.each([
  [{ operation: 'begin', cause: 'unknown', codes: [3] }, 'Getting ready to start'],
  [{ operation: 'start', cause: 'unknown', codes: [] }, 'Starting the workspace'],
  [{ operation: 'start', cause: 'permission', codes: [5] }, 'Starting the workspace'],
  [{ operation: 'prepare', cause: 'noSpace', codes: [112] }, 'Preparing the workspace'],
] as const)('a repeated %o failure never offers a fresh workspace', async (failure, stage) => {
  const failed: SetupStatus = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Starting the local VM failed: The system cannot find the path specified. (os error 3)', workspaceFailure: { ...failure, codes: [...failure.codes] } };
  status = failed;
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  await user.click(within(card).getByRole('button', { name: 'Restart workspace' }));
  await observe(failed);
  // The raw OS error stays folded until Show details.
  expect(card.textContent).not.toContain('os error');
  await user.click(await within(card).findByRole('button', { name: 'Show details' }));
  await waitFor(() => expect(within(card).getByText(`Stage: ${stage}`)).toBeTruthy());
  expect(within(card).queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
  expect(card.textContent).not.toContain('start a fresh workspace');
  expect(within(card).getByRole('button', { name: 'Copy details for help' })).toBeTruthy();
  // The raw OS error is only under details, never the headline or the body.
  expect(within(card).getByRole('heading', { level: 2 }).textContent).not.toContain('os error');
  expect(card.querySelector('.alert')?.textContent).not.toContain('os error');
});

test('Manage keeps a quiet Start a fresh workspace in the workspace details, and reports space left to reclaim', async () => {
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  expect(within(card).queryByRole('button', { name: 'Start a fresh workspace…' })).toBeNull();
  await user.click(within(card).getByRole('button', { name: "What's inside" }));
  const quiet = within(card).getByRole('button', { name: 'Start a fresh workspace…' });
  expect(quiet.classList.contains('button-quiet')).toBe(true);
  fresh = async () => { status = { selected: 'localVm', localVm: 'preparing', model: 'locked', modelSupported: true, workspaceFresh: { state: 'replaced', transaction, ai: 'kept', reclaimable: [retired], cleaning: false } }; return status.workspaceFresh!; };
  await user.click(quiet);
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const done = await screen.findByRole('region', { name: 'Fresh workspace' });
  expect(done.textContent).toContain("Bridge couldn't confirm its saved sign-in or key was removed. When you connect the AI, choose Reset AI connection to try again.");
  expect(done.textContent).toContain("Bridge couldn't delete the previous workspace. It may still hold that workspace's copy of your sign-in. To remove it and free its space, quit Bridge and delete this folder:");
  expect(within(done).getByText(retired, { selector: 'code' })).toBeTruthy();
  await user.click(within(done).getByRole('button', { name: 'Done' }));
  expect(screen.queryByRole('region', { name: 'Fresh workspace' })).toBeNull();
});

test('removal refused twice also leads to a fresh workspace, and copied details name the outcome', async () => {
  const user = userEvent.setup(); watchCopies();
  const ask = vi.fn();
  vi.stubGlobal('isTauri', true);
  render(<Model enabled helpLines={freshDetails({ state: 'replaced', transaction, ai: 'removed', reclaimable: [retired], cleaning: false })} onFreshWorkspace={ask} />);
  await user.click(screen.getByRole('button', { name: 'Connect the AI' }));
  await screen.findByRole('alert');
  await user.click(screen.getByRole('button', { name: 'Remove sign-in' }));
  await user.click(within(screen.getByRole('group', { name: 'Remove sign-in confirmation' })).getByRole('button', { name: 'Remove sign-in' }));
  await screen.findByRole('heading', { name: "Couldn't remove the saved sign-in" });
  expect(screen.queryByRole('button', { name: 'Retry removal' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  expect(ask).toHaveBeenCalledOnce();
  await user.click(screen.getByRole('button', { name: 'Copy details for help' }));
  expect(clipboard).toContain('Operation: Removing sign-in\nCategory: modelReconnect\nCleanup operation: disconnectRetainedModel\nCleanup class: refused');
  expect(clipboard).toContain(`Fresh workspace: replaced (${transaction})\nFresh workspace AI sign-in: removed\nFresh workspace cleanup: 1 folder left to delete`);
  expect(clipboard).not.toContain('AppData');
});

test('fresh workspace replies are exact', () => {
  expect(isFreshStatus({ state: 'replacing' })).toBe(true);
  expect(isFreshStatus({ state: 'replacing', path: '/x' })).toBe(false);
  expect(isFreshStatus({ state: 'refused', reason: 'stopUnconfirmed', restarted: false })).toBe(true);
  expect(isFreshStatus({ state: 'refused', reason: 'stopUnconfirmed' })).toBe(false);
  expect(isFreshStatus({ state: 'refused', reason: 'noSpace', restarted: false, neededBytes: 7 })).toBe(true);
  expect(isFreshStatus({ state: 'refused', reason: 'offline', restarted: false, neededBytes: 7 })).toBe(false);
  expect(isFreshStatus({ state: 'refused', reason: 'layout', restarted: true, reclaimable: [retired] })).toBe(true);
  expect(isFreshStatus({ state: 'refused', reason: 'layout', restarted: true, reclaimable: [] })).toBe(false);
  expect(isFreshStatus({ state: 'interrupted', transaction })).toBe(true);
  expect(isFreshStatus({ state: 'interrupted', transaction: 'x' })).toBe(false);
  expect(isFreshStatus({ state: 'conflict', found: [retired] })).toBe(true);
  expect(isFreshStatus({ state: 'conflict', found: [] })).toBe(false);
  expect(isFreshStatus({ state: 'replaced', transaction, ai: 'unconfirmed', reclaimable: [], cleaning: false })).toBe(true);
  expect(isFreshPlan({ image: { kind: 'cached' } })).toBe(true);
  expect(isFreshPlan({ blocked: 'updateHistory', image: { kind: 'download', bytes: 9 } })).toBe(true);
  expect(isFreshPlan({ image: { kind: 'download' } })).toBe(true);
  expect(isFreshPlan({ image: { kind: 'download', bytes: -1 } })).toBe(false);
  expect(isFreshPlan({ blocked: 'nope', image: { kind: 'cached' } })).toBe(false);
  expect(isFreshPlan({ image: { kind: 'cached' }, extra: 1 })).toBe(false);
  expect(isFreshStatus({ state: 'refused', reason: 'elsewhere' })).toBe(false);
  expect(isFreshStatus({ state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false })).toBe(true);
  expect(isFreshStatus({ state: 'replaced', transaction: 'nope', ai: 'removed', reclaimable: [], cleaning: false })).toBe(false);
  expect(isFreshStatus({ state: 'replaced', transaction, ai: 'removed', reclaimable: [7], cleaning: false })).toBe(false);
  expect(isFreshStatus({ state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false, extra: 1 })).toBe(false);
});

test('the confirmation says when first install downloads the workspace again, and how much', async () => {
  status = { ...status, workspaceFreshPlan: { image: { kind: 'download', bytes: 2_380_070_756 } } };
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  await user.click(within(card).getByRole('button', { name: "What's inside" }));
  await user.click(within(card).getByRole('button', { name: 'Start a fresh workspace…' }));
  const confirm = await screen.findByRole('region', { name: 'Start a fresh workspace?' });
  expect(within(confirm).getAllByRole('listitem').at(-1)!.textContent).toBe(`Bridge downloads the workspace again: about ${formatRequirementGB(2_380_070_756)}.`);
});

test('a download it cannot make is refused before anything changes, and a restart is said', async () => {
  fresh = async () => ({ state: 'refused', reason: 'noSpace', restarted: false, neededBytes: 19_560_000_000 });
  const user = await stuck();
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const card = (await screen.findByRole('heading', { name: "Bridge didn't start a fresh workspace" })).closest('section')!;
  expect(card.textContent).toContain(`Bridge needs to download the workspace again and this computer doesn't have enough free space: it needs about ${formatNeededGB(19_560_000_000)} free. Free up space, then try again.`);
  expect(card.textContent).toContain('The workspace on this computer is as it was. Nothing was moved or deleted.');
  await user.click(within(card).getByRole('button', { name: 'Done' }));
  // A refusal found after the stop restarts the workspace and says so, keeping folders left to delete.
  fresh = async () => ({ state: 'refused', reason: 'inUse', restarted: true, reclaimable: [retired] });
  await user.click(screen.getByRole('button', { name: 'Start a fresh workspace' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  const again = (await screen.findByRole('heading', { name: "Bridge didn't start a fresh workspace" })).closest('section')!;
  expect(again.textContent).toContain('The workspace on this computer is as it was. Nothing was moved or deleted, and Bridge started it again.');
  expect(within(again).getByText(retired, { selector: 'code' })).toBeTruthy();
});

test('a transaction that was set aside but not finished says so and finishes on the next try', async () => {
  const interrupted: FreshStatus = { state: 'interrupted', transaction };
  status = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Bridge must finish starting a fresh workspace before starting the local cluster.', workspaceFailure: { operation: 'verify', cause: 'unknown', codes: [] }, workspaceFresh: interrupted, workspaceFreshPlan: { image: { kind: 'cached' } } };
  const user = userEvent.setup(); watchCopies();
  render(<App />);
  await openLocalSetup(user);
  const card = (await screen.findByRole('heading', { name: "Bridge didn't finish starting a fresh workspace" })).closest('section')!;
  expect(card.textContent).toContain("Bridge set the workspace on this computer aside, but couldn't finish replacing it. Your agent files are kept.");
  expect(card.textContent).toContain("The workspace can't start until this is finished. Bridge finishes it when you try again, or the next time Bridge opens.");
  expect(card.textContent).not.toContain('Nothing was moved');
  expect(within(card).queryByRole('button', { name: 'Done' })).toBeNull();
  // The workspace card's own retry can't start it, so only the way forward is offered.
  expect(screen.queryByRole('button', { name: /^(Restart workspace|Try again)$/ })).toBeNull();
  await user.click(within(card).getByRole('button', { name: 'Copy details for help' }));
  expect(clipboard).toBe(`Bridge fresh workspace\nFresh workspace: interrupted (${transaction})`);
  // Finishing needs no second confirmation: nothing more is lost.
  fresh = async () => { status = { selected: 'localVm', localVm: 'preparing', model: 'locked', modelSupported: true, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false } }; return status.workspaceFresh!; };
  await user.click(within(card).getByRole('button', { name: 'Finish starting a fresh workspace' }));
  expect(screen.queryByRole('region', { name: 'Start a fresh workspace?' })).toBeNull();
  expect(await screen.findByRole('region', { name: 'Fresh workspace' })).toBeTruthy();
  expect(calls('workspace_fresh_start')).toHaveLength(1);
});

test('while a fresh workspace replaces this one, its card says so: not Ready, and not Needs you for its own lock', async () => {
  let finish!: (value: FreshStatus) => void;
  fresh = () => { lockHeld = true; return new Promise(resolve => { finish = resolve; }); };
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  const card = await screen.findByRole('region', { name: 'Workspace' });
  await user.click(within(card).getByRole('button', { name: "What's inside" }));
  await user.click(within(card).getByRole('button', { name: 'Start a fresh workspace…' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  expect(await within(card).findByText('Replacing', { selector: '.pill' })).toBeTruthy();
  expect(within(card).getByText('Bridge is replacing this workspace with a fresh one. Your agent files are kept.')).toBeTruthy();
  // Let the update status report the lock: it is this action's own, not something waiting on the person.
  await waitFor(() => expect(calls('workspace_upgrade_status').length).toBeGreaterThan(1), { timeout: 3000 });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)); });
  expect(within(card).getByText('Replacing', { selector: '.pill' })).toBeTruthy();
  expect(within(card).queryByText('Needs you', { selector: '.pill' })).toBeNull();
  expect(within(card).queryByText(/ready on this computer/)).toBeNull();
  expect(within(card).queryByRole('button', { name: 'Start a fresh workspace…' })).toBeNull();
  expect(screen.getByText('Connect the AI again once the fresh workspace is ready.')).toBeTruthy();
  lockHeld = false;
  status = { selected: 'localVm', localVm: 'preparing', model: 'locked', modelSupported: true, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false } };
  await act(async () => finish(status.workspaceFresh!));
  expect(await screen.findByRole('region', { name: 'Fresh workspace' })).toBeTruthy();
});

test('a reply shows its own outcome, not the one native showed before the action, until the next status read', async () => {
  status = { ...status, workspaceFresh: { state: 'refused', reason: 'stopUnconfirmed', restarted: false } };
  let release!: () => void;
  fresh = async () => {
    status = { ...status, workspaceFresh: { state: 'refused', reason: 'offline', restarted: true } };
    statusGate = new Promise(resolve => { release = resolve; });
    return status.workspaceFresh as FreshStatus;
  };
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  expect(await screen.findByText("Bridge couldn't confirm the workspace stopped", { exact: false })).toBeTruthy();
  const card = screen.getByRole('region', { name: 'Workspace' });
  await user.click(within(card).getByRole('button', { name: "What's inside" }));
  await user.click(within(card).getByRole('button', { name: 'Start a fresh workspace…' }));
  await user.click(within(await screen.findByRole('region', { name: 'Start a fresh workspace?' })).getByRole('button', { name: 'Start a fresh workspace' }));
  // The reply is in; the status read after it is not.
  expect(await screen.findByText("couldn't reach the download", { exact: false })).toBeTruthy();
  expect(screen.queryByText("Bridge couldn't confirm the workspace stopped", { exact: false })).toBeNull();
  // Nor does the workspace offer its actions again from the status before the action.
  const again = () => within(card).getByRole('button', { name: 'Start a fresh workspace…' }) as HTMLButtonElement;
  expect(again().disabled).toBe(true);
  statusGate = undefined;
  await act(async () => { release(); });
  await waitFor(() => expect(again().disabled).toBe(false));
  expect(screen.getByText("couldn't reach the download", { exact: false })).toBeTruthy();
  expect(screen.queryByText("Bridge couldn't confirm the workspace stopped", { exact: false })).toBeNull();
});

test('an unfinished fresh workspace is what This computer waits on, in the list and the shell', async () => {
  status = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Bridge must finish starting a fresh workspace before starting the local cluster.', workspaceFailure: { operation: 'verify', cause: 'unknown', codes: [] }, workspaceFresh: { state: 'interrupted', transaction }, workspaceFreshPlan: { image: { kind: 'cached' } } };
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  await screen.findByRole('heading', { name: "Bridge didn't finish starting a fresh workspace" });
  expect(screen.getByText('Connect the AI again once the fresh workspace is finished.')).toBeTruthy();
  expect(screen.queryByText("Workspace couldn't start")).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Back to clusters' }));
  const row = await screen.findByRole('region', { name: 'This computer' });
  expect(within(row).getByText("Bridge didn't finish starting a fresh workspace")).toBeTruthy();
  expect(within(row).getByText('Needs you', { selector: '.pill' })).toBeTruthy();
  expect(screen.getAllByText('Fresh workspace not finished').length).toBeGreaterThan(0);
});

test('a fresh workspace finished at launch re-arms the first test once for its transaction', async () => {
  status = { selected: 'localVm', localVm: 'preparing', model: 'locked', modelSupported: true, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false } };
  const first = render(<App />);
  await openLocalSetup();
  // A new first setup: the setup card, not the returning workspace, and its first test pending again.
  expect(await screen.findByRole('region', { name: 'Workspace setup' })).toBeTruthy();
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('pending');
  expect(localStorage.getItem('bridge.firstTest.freshTransaction.v1')).toBe(transaction);
  first.unmount();
  // That first test was tried; reopening with the same transaction doesn't re-arm it again.
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  render(<App />);
  await openLocalSetup();
  expect(await screen.findByRole('region', { name: 'Workspace' })).toBeTruthy();
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('attempted');
});

test('a fresh workspace replaced while a saved job is set up does not arm the bundled sample, then or once the job is gone', async () => {
  const firstJob = { id: '12345678-1234-4abc-8def-123456789abc', prompt: 'Summarize the release notes', phase: 'setup' as const };
  status = { selected: 'localVm', localVm: 'preparing', model: 'locked', modelSupported: true, firstJob, workspaceFresh: { state: 'replaced', transaction, ai: 'removed', reclaimable: [], cleaning: false } };
  render(<App />);
  await waitFor(() => expect(calls('setup_status').length).toBeGreaterThan(0));
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)); });
  // The replacement is recorded, so it never re-arms later, but the saved job keeps the sample from running.
  expect(localStorage.getItem('bridge.firstTest.freshTransaction.v1')).toBe(transaction);
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('attempted');
  // The job is discarded: the same replacement still doesn't arm the sample.
  await observe({ ...status, firstJob: undefined });
  await waitFor(() => expect(calls('setup_status').length).toBeGreaterThan(1));
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe('attempted');
});

test('folders Bridge did not expect are named, with what to do', async () => {
  const found = ['C:\\Users\\you\\AppData\\Local\\ai.orka.bridge\\local-vm-v1', retired];
  status = { selected: 'localVm', localVm: 'failed', model: 'locked', localVmError: 'Bridge must finish starting a fresh workspace before starting the local cluster.', workspaceFailure: { operation: 'verify', cause: 'unknown', codes: [] }, workspaceFresh: { state: 'conflict', found } };
  const user = userEvent.setup(); watchCopies();
  render(<App />);
  await openLocalSetup(user);
  const card = (await screen.findByRole('heading', { name: "Bridge found workspace folders it didn't expect" })).closest('section')!;
  expect(card.textContent).toContain("To continue, quit Bridge and move these out of Bridge's folder, for example to your desktop, then reopen Bridge. Keep them until the new workspace works:");
  expect(within(card).getAllByRole('listitem').map(item => item.textContent)).toEqual(found);
  await user.click(within(card).getByRole('button', { name: 'Copy details for help' }));
  expect(clipboard).toBe('Bridge fresh workspace\nFresh workspace: unexpected folders (2)');
});

test('when native says a fresh workspace cannot start, the stuck card keeps its own retry and says why', async () => {
  status = { ...status, workspaceFreshPlan: { blocked: 'updateHistory', image: { kind: 'cached' } } };
  const user = userEvent.setup(); watchCopies();
  render(<App />);
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByRole('alert');
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('this workspace came from a workspace update'));
  expect(screen.queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Check again' })).toBeTruthy();
  await user.click(screen.getAllByRole('button', { name: 'Copy details for help' })[0]);
  expect(clipboard).toContain('Fresh workspace available: no (updateHistory)');
  // Nor is it offered from Manage.
  const card = screen.getByRole('region', { name: 'Workspace' });
  await user.click(within(card).getByRole('button', { name: "What's inside" }));
  expect(within(card).queryByRole('button', { name: 'Start a fresh workspace…' })).toBeNull();
});

test('a guest still settling is worth another check, not a refusal towards a fresh workspace', async () => {
  const busy = { kind: 'modelReconnect', message: 'SECRET', cleanup: ['modelStatusPreconditions', 'busy'] };
  refusals = [refused, busy, refused];
  const user = userEvent.setup();
  render(<App />);
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByRole('alert');
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  await user.click(await screen.findByRole('button', { name: 'Check again' }));
  // Refused, busy, refused: never two refusals in a row, so Check again stays.
  await screen.findByRole('button', { name: 'Check again' });
  expect(screen.queryByRole('button', { name: 'Start a fresh workspace' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  expect(await screen.findByRole('button', { name: 'Start a fresh workspace' })).toBeTruthy();
});
