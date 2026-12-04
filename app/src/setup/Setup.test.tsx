import { noUpgrade } from './test-upgrade';
import { openLocalSetup } from './test-navigation';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App';
import Setup from './Setup';

const status = (selected: 'localVm' | null = null, localVm: 'notIntegrated' | 'idle' = 'notIntegrated') => ({ selected, localVm, model: 'locked' });
const unavailable = 'Workspace setup is not included in this build. Nothing will be downloaded or started.';
function native() {
  vi.stubGlobal('isTauri', true);
  let selected: 'localVm' | null = null;
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return status(selected);
    if (command === 'setup_requirements') return null;
    if (command === 'setup_select_local') { selected = 'localVm'; return status(selected); }
    throw new Error('Forbidden command: ' + command);
  });
  mockIPC(ipc);
  return ipc;
}
beforeEach(() => { localStorage.setItem('bridge.welcomeSeen.v1', '1'); Object.defineProperty(HTMLDivElement.prototype, 'showPopover', { configurable: true, value() { this.style.display = 'grid'; } }); });
afterEach(() => { cleanup(); clearMocks(); vi.unstubAllGlobals(); localStorage.clear(); Reflect.deleteProperty(HTMLDivElement.prototype, 'showPopover'); });

test('reopen observes a lost workspace immediately without replaying setup, Connect or Test', async () => {
  vi.stubGlobal('isTauri', true);
  let lost = false;
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: 'localVm', localVm: lost ? 'failed' : 'ready', model: lost ? 'locked' : 'available' };
    if (command === 'setup_requirements') return null;
    if (command === 'setup_connect_model') return { ready: true };
    throw { kind: 'unavailable' };
  });
  mockIPC(ipc); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(await within(await screen.findByRole('region', { name: 'AI' })).findByText('Connected')).toBeTruthy();
  lost = true;
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(screen.getByText("The workspace couldn't start")).toBeTruthy();
  expect(screen.queryByText('Your workspace is ready on this computer.')).toBeNull();
  expect(ipc.mock.calls.filter(([name]) => name === 'setup_connect_model')).toHaveLength(1);
  expect(ipc.mock.calls.some(([name]) => ['setup_select_local', 'agent_run'].includes(name))).toBe(false);
});

test('running native session unlocks only its explicit model command', async () => {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: 'localVm', localVm: 'ready', model: 'available' };
    if (command === 'setup_connect_model') return { ready: true };
    throw new Error('Forbidden command');
  });
  const user = userEvent.setup(); mockIPC(ipc); render(<App />); await openLocalSetup();
  const connect = await screen.findByRole('button', { name: 'Connect the AI' });
  expect(connect.hasAttribute('disabled')).toBe(false);
  expect(ipc.mock.calls.some(([command]) => command === 'setup_connect_model')).toBe(false);
  await user.click(connect);
  expect(await within(await screen.findByRole('region', { name: 'AI' })).findByText('Connected')).toBeTruthy();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toEqual([['setup_connect_model', {}]]);
});
test('failed Connect refreshes retained guest details without locking the running VM', async () => {
  vi.stubGlobal('isTauri', true);
  let failed = false;
  const detail = 'Guest Connect: gateway, timeout, 60000 ms. Stderr withheld.';
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: 'localVm', localVm: 'ready', model: 'available', localVmError: failed ? detail : null };
    if (command === 'engine_call') throw { kind: 'unavailable' };
    if (command === 'setup_connect_model') { failed = true; throw { kind: 'modelConnect', message: 'SECRET_MARKER' }; }
    throw new Error('Forbidden command');
  });
  const user = userEvent.setup(); mockIPC(ipc); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(screen.queryByText(detail)).toBeNull();
  // Once ready, the workspace step offers its details only when the workspace reported something.
  await user.click(await screen.findByRole('button', { name: 'Show details' }));
  expect(await screen.findByText(detail)).toBeTruthy();
  expect(screen.getByText('Your workspace is ready on this computer.')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Check again' }).matches(':disabled')).toBe(false);
  expect(document.body.textContent).not.toContain('SECRET_MARKER');
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(1);
});

test('the chooser only reads setup and build information, without runtime or credential effects', async () => {
  const ipc = native(); const fetch = vi.fn(); vi.stubGlobal('fetch', fetch); render(<App />);
  expect(await screen.findByRole('heading', { name: 'Clusters' })).toBeTruthy();
  expect(screen.getByText(unavailable)).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull();
  const existing = screen.getByRole('button', { name: 'Add a cluster' });
  expect(existing.matches(':disabled')).toBe(false);
  expect(ipc.mock.calls.every(call => ['setup_status', 'workspace_upgrade_status', 'setup_requirements', 'cluster_places', 'overview_files'].includes(call[0]))).toBe(true);
  expect(fetch).not.toHaveBeenCalled(); expect(screen.queryByRole('textbox')).toBeNull();
});

test('a build without the local cluster offers only the cluster, and an earlier choice of this computer chooses nothing', async () => {
  const ipc = native(); const user = userEvent.setup(); render(<App />); await openLocalSetup();
  const local = await screen.findByRole<HTMLInputElement>('radio', { name: 'On this computer' });
  const cluster = screen.getByRole<HTMLInputElement>('radio', { name: 'On a cluster you already have' });
  expect(local.disabled).toBe(true); expect(local.checked).toBe(false); expect(cluster.checked).toBe(true);
  expect(local.getAttribute('aria-describedby')).toBe('workspace-local-off');
  expect(document.getElementById('workspace-local-off')?.textContent).toBe(unavailable);
  expect(screen.queryByText('Recommended')).toBeNull();
  expect(local.closest('.workspace-option')?.querySelector('.chip')?.textContent).toBe('Not available on this build');
  expect(screen.queryByRole('button', { name: "What's inside" })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Continue' }));
  expect(await screen.findByRole('button', { name: 'kubectl context' })).toBeTruthy();
  expect(ipc.mock.calls.some(call => call[0] === 'setup_select_local')).toBe(false);
});

test('an earlier choice of this computer on a build without the local cluster does not trap the app on setup', async () => {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return status('localVm');
    if (command === 'setup_requirements') return null;
    if (command === 'cluster_places') return { places: [], selectedKey: null, persistenceState: 'complete', accessLost: false };
    throw Error('Forbidden command: ' + command);
  });
  mockIPC(ipc); const user = userEvent.setup(); render(<App />);
  // Nothing is set up, so Bridge opens on Welcome as on a first launch, not on a setup that can't move; its way on is the cluster.
  await user.click(await screen.findByRole('button', { name: 'I already run Orka on a cluster' }));
  expect(await screen.findByRole('heading', { name: 'Clusters' })).toBeTruthy();
  const local = screen.getByRole('region', { name: 'This computer' });
  expect(within(local).getByText('Not available on this build')).toBeTruthy();
  expect(within(local).getByText('Unavailable').closest('.pill')?.classList.contains('status-not-started')).toBe(true);
  expect(screen.getByRole('button', { name: 'Add a cluster' }).classList.contains('button-primary')).toBe(true);
  expect(screen.queryByRole('region', { name: 'Workspace setup' })).toBeNull();
  expect(screen.queryByText('Getting your workspace ready')).toBeNull();
  expect(within(screen.getByRole('contentinfo')).getByText('Not available on this build')).toBeTruthy();
  expect(ipc.mock.calls.some(call => call[0] === 'setup_select_local')).toBe(false);
});

test.each([null, 'attempted'])('a lost selection reply preserves durable intent (%s) and resumes only observation across remount', async previous => {
  vi.stubGlobal('isTauri', true);
  if (previous) localStorage.setItem('bridge.firstTest.v1', previous);
  let selected = false; let reads = 0; let loseReply!: () => void;
  let intentAtSelection: string | null = null;
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: selected ? 'localVm' : null, localVm: !selected ? 'idle' : ++reads === 1 ? 'starting' : 'ready', model: selected && reads > 1 ? 'available' : 'locked' };
    if (command === 'cluster_places') return { places: [], selectedKey: null, persistenceState: 'complete', accessLost: false };
    if (command === 'setup_requirements') return null;
    if (command === 'setup_select_local') {
      intentAtSelection = localStorage.getItem('bridge.firstTest.v1'); selected = true;
      return new Promise((_, reject) => { loseReply = () => reject(Error('Lost reply')); });
    }
    throw Error('Forbidden command: ' + command);
  });
  mockIPC(ipc); const user = userEvent.setup(); const view = render(<Setup onOpenExample={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Start with an example' }));
  await openLocalSetup(user);
  await user.click(await screen.findByRole('button', { name: 'Continue' }));
  expect(intentAtSelection).toBe(previous ?? 'pending');
  await act(async () => { loseReply(); });
  await screen.findByText('Your workspace is ready on this computer.', {}, { timeout: 2000 });
  view.unmount(); render(<Setup onOpenExample={vi.fn()} />);
  await openLocalSetup(user);
  if (previous === 'attempted') await screen.findByRole('region', { name: 'Workspace' });
  else await screen.findByText('Your workspace is ready on this computer.');
  expect(localStorage.getItem('bridge.firstTest.v1')).toBe(previous ?? 'pending');
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_select_local')).toHaveLength(1);
  expect(ipc.mock.calls.every(([command]) => ['setup_status', 'workspace_upgrade_status', 'setup_requirements', 'setup_example', 'setup_select_local', 'setup_github_cli', 'cluster_places', 'overview_files', 'agents_list', 'agent_creation_root', 'agent_run_status'].includes(command))).toBe(true);
});

test('browser preview never pretends that native persistence or integration works', async () => {
  vi.stubGlobal('isTauri', false); const ipc = vi.fn(); mockIPC(ipc); render(<App />); await openLocalSetup();
  expect(await screen.findByText('Workspace setup is not available in this preview.')).toBeTruthy();
  expect(screen.getByRole<HTMLInputElement>('radio', { name: 'On this computer' }).checked).toBe(true);
  expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(true);
  await userEvent.setup().click(screen.getByRole('radio', { name: 'On a cluster you already have' }));
  expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(true);
  expect(ipc).not.toHaveBeenCalled();
});

test('unsupported native replies cannot claim availability or leak extra data', async () => {
  native(); mockIPC(command => command === 'setup_status'
    ? { ...status(), model: 'ready', credential: 'SECRET_MARKER' } : Promise.reject({ kind: 'unavailable' }));
  render(<App />); await openLocalSetup(); expect(await screen.findByRole('alert')).toBeTruthy();
  expect(document.body.textContent).not.toContain('SECRET_MARKER');
  expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(true);
});

test('save failures do not mark the choice saved and never render rejected paths', async () => {
  native(); mockIPC(command => command === 'workspace_upgrade_status' ? noUpgrade : command === 'setup_status' ? status(null, 'idle') : command === 'setup_requirements' ? null
    : Promise.reject({ kind: 'storage', message: '/private/SECRET_MARKER' }));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Continue' }));
  expect(await screen.findByRole('alert')).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Workspace setup' })).toBeNull();
  expect(document.body.textContent).not.toContain('SECRET_MARKER');
});

test('a failed initial read can be checked again without changing the saved choice', async () => {
  native(); let reads = 0;
  mockIPC(command => command === 'workspace_upgrade_status' ? noUpgrade : command === 'setup_status'
    ? ++reads === 1 ? Promise.reject('SECRET_MARKER') : status('localVm', 'idle') : Promise.reject({ kind: 'unavailable' }));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  expect(await screen.findByRole('alert')).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Workspace setup' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  expect(await screen.findByRole('region', { name: 'Workspace setup' })).toBeTruthy();
  expect(screen.queryByRole('alert')).toBeNull();
});

test('Continue shows real startup states and a ready session can open the owned example', async () => {
  native(); let selected: 'localVm' | null = null; let reads = 0;
  const ipc = vi.fn((command: string) => {
    if (command === 'setup_select_local') { selected = 'localVm'; return { ...status(selected), localVm: 'preparing' }; }
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { ...status(selected), localVm: selected === null ? 'idle' : ++reads === 1 ? 'starting' : 'ready' };
    if (command === 'setup_requirements') return null;
    if (command === 'agent_open') return { documentId: '9b2b93c4-375c-4815-9717-39852a96e411', name: 'web-reader', agent: 'exact agent source', tests: 'exact test source' };
    if (command === 'agent_run_status') return { documentId: '9b2b93c4-375c-4815-9717-39852a96e411', busy: null, state: 'idle', canRun: true, report: null, acknowledged: [], pending: null, error: null };
    if (command === 'send_history') return [];
    throw { kind: 'unavailable' };
  }); mockIPC(ipc);
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await screen.findByRole('button', { name: 'Continue' });
  expect(screen.queryByRole('button', { name: 'Read its instructions' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Continue' }));
  expect(screen.queryByText('Your workspace is ready on this computer.')).toBeNull();
  expect(await screen.findByText('Your workspace is ready on this computer.')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Connect the AI' }).matches(':disabled')).toBe(true);
  expect(ipc.mock.calls.filter(([name]) => name === 'setup_select_local')).toHaveLength(1);
  await user.click(screen.getByRole('button', { name: 'Read its instructions' }));
  expect(await screen.findByText('exact agent source')).toBeTruthy();
  // The read-only test file sits in File view's tests card.
  await user.click(screen.getByRole('button', { name: 'File' }));
  await user.click(within(screen.getByRole('region', { name: 'This computer' })).getByText('Details'));
  expect(screen.getByText('exact test source')).toBeTruthy();
  expect(ipc.mock.calls.every(([name]) => ['setup_status', 'workspace_upgrade_status', 'setup_requirements', 'setup_select_local', 'setup_github_cli', 'setup_example', 'agent_open', 'agent_select', 'agents_list', 'agent_run_status', 'agent_chat_status', 'send_status', 'send_history', 'engine_call', 'cluster_places', 'overview_files'].includes(name))).toBe(true);
});

test.each([
  'Starting the local VM failed: Runtime operation failed: Io(<b data-vm-error>launch detail</b>)',
  'Stopping the local VM failed: Runtime operation failed: Io(<b data-vm-error>stop detail</b>)',
])('keeps retained failure reason plain and behind disclosure: %s', async localVmError => {
  native(); mockIPC(command => command === 'setup_status'
    ? { ...status('localVm'), localVm: 'failed', localVmError } : Promise.reject({ kind: 'unavailable' }));
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  expect((await screen.findByRole('alert')).textContent).toContain("Bridge couldn't tell why.");
  expect(screen.getByRole('button', { name: 'Try again' })).toBeTruthy();
  expect(screen.queryByText(localVmError)).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Show details' }));
  expect(screen.getByText(localVmError)).toBeTruthy();
  expect(document.querySelector('[data-vm-error]')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Read its instructions' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull();
});

test('a delayed Continue reply stays pending across repeat activation and navigation', async () => {
  native(); let complete!: (value: unknown) => void; let selected: 'localVm' | null = null;
  const ipc = vi.fn(command => command === 'workspace_upgrade_status' ? noUpgrade : command === 'setup_status' ? status(selected, 'idle') : command === 'setup_select_local'
    ? new Promise(resolve => { complete = resolve; }) : Promise.reject({ kind: 'unavailable' }));
  mockIPC(ipc);
  const user = userEvent.setup(); render(<App />); await openLocalSetup();
  await user.click(await screen.findByRole('button', { name: 'Continue' }));
  expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(true);
  await user.click(screen.getByRole('button', { name: 'Continue' }));
  const designer = screen.getByRole('button', { name: 'Designer' });
  await user.click(designer); selected = 'localVm'; complete(status(selected, 'idle'));
  await waitFor(() => expect(document.querySelector('[aria-label="Workspace setup"]')?.closest('[hidden]')).toBeTruthy());
  expect(screen.getByRole('main', { name: 'Designer' })).toBeTruthy();
  expect(document.activeElement).toBe(designer);
  expect(screen.queryByRole('region', { name: 'Workspace setup' })).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_select_local')).toEqual([['setup_select_local', {}]]);
  expect(ipc.mock.calls.some(([command]) => command === 'setup_connect_model')).toBe(false);
});

function nativeDirect() {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: null, localVm: 'idle', model: 'locked' };
    if (command === 'setup_requirements') return null;
    if (command === 'cluster_contexts') return [{ id: '00000000-0000-4000-8000-000000000001', name: 'team-dev', current: true }];
    throw Error('Unsupported');
  });
  mockIPC(ipc);
  return ipc;
}

test('standalone Setup navigates through Places without implicit destination or workspace effects', async () => {
  const ipc = nativeDirect(); const user = userEvent.setup();
  render(<Setup onOpenExample={vi.fn()} />);
  await screen.findByRole('button', { name: 'Set up' });
  expect(ipc.mock.calls.map(([c]) => c)).not.toContain('cluster_contexts');
  await user.click(screen.getByRole('button', { name: 'Add a cluster' }));
  expect(await screen.findByRole('button', { name: 'kubectl context' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Back to clusters' }));
  await openLocalSetup(user);
  expect(screen.queryByRole('button', { name: 'kubectl context' })).toBeNull();
  expect(ipc.mock.calls.map(([c]) => c)).not.toContain('setup_select_local');
});

test('controlled destination changes do not navigate; visited ClusterCard stays mounted hidden without refetching contexts', async () => {
  const ipc = nativeDirect(); const user = userEvent.setup(); const onPlace = vi.fn();
  const view = render(<Setup onOpenExample={vi.fn()} place={{ kind: 'thisComputer' }} onPlace={onPlace} />);
  await user.click(await screen.findByRole('button', { name: 'Add a cluster' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'kubectl context' }).matches(':disabled')).toBe(false));
  const card = document.querySelector('.cluster-card');
  view.rerender(<Setup onOpenExample={vi.fn()} place={{ kind: 'cluster' }} onPlace={onPlace} />);
  expect(screen.getByRole('button', { name: 'kubectl context' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Back to clusters' }));
  expect(screen.queryByRole('button', { name: 'kubectl context' })).toBeNull();
  expect(document.querySelector('.cluster-card')).toBe(card);
  view.rerender(<Setup onOpenExample={vi.fn()} place={{ kind: 'thisComputer' }} onPlace={onPlace} />);
  expect(screen.getByRole('heading', { name: 'Clusters' })).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Add a cluster' }));
  expect(screen.getByRole('button', { name: 'kubectl context' })).toBeTruthy();
  expect(ipc.mock.calls.filter(([c]) => c === 'cluster_contexts')).toHaveLength(1);
  expect(onPlace).not.toHaveBeenCalled();
});

test('a shared place change alone never admits setup, starts the workspace or opens cluster discovery', async () => {
  const ipc = nativeDirect(); const onPlace = vi.fn();
  const view = render(<Setup onOpenExample={vi.fn()} place={{ kind: 'thisComputer' }} onPlace={onPlace} />);
  await screen.findByRole('button', { name: 'Set up' });
  view.rerender(<Setup onOpenExample={vi.fn()} place={{ kind: 'cluster' }} onPlace={onPlace} />);
  expect(screen.getByRole('heading', { name: 'Clusters' })).toBeTruthy();
  view.rerender(<Setup onOpenExample={vi.fn()} place={{ kind: 'thisComputer' }} onPlace={onPlace} />);
  expect(screen.getByRole('button', { name: 'Set up' })).toBeTruthy();
  expect(ipc.mock.calls.every(([c]) => ['setup_status', 'workspace_upgrade_status', 'setup_requirements', 'cluster_places'].includes(c))).toBe(true);
  expect(onPlace).not.toHaveBeenCalled();
});

test('cluster configuration survives tab navigation without automatically using the cluster again', async () => {
  vi.stubGlobal('isTauri', true);
  const context = { id: '00000000-0000-4000-8000-000000000001', name: 'team-dev', current: true };
  const target = { id: '00000000-0000-4000-8000-000000000002', context_id: context.id, context_name: context.name,
    service_name: 'orka', service_namespace: 'control', watched_namespace: 'agents', image: 'ghcr.io/orka:0.9.4' };
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return { selected: 'localVm', localVm: 'ready', model: 'available' };
    if (command === 'setup_requirements') return null;
    if (command === 'cluster_contexts') return [context];
    if (command === 'cluster_discover') return [target];
    if (command === 'cluster_use') return { status: 'needServiceAccount', providers: [], failure: null };
    throw Error('Unsupported');
  });
  mockIPC(ipc); const user = userEvent.setup();
  const props = { onOpenExample: vi.fn(), onPlace: vi.fn(), place: { kind: 'thisComputer' } as const };
  const view = render(<Setup {...props} />);
  await user.click(await screen.findByRole('button', { name: 'Add a cluster' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'kubectl context' }).matches(':disabled')).toBe(false));
  await user.click(screen.getByRole('button', { name: 'kubectl context' }));
  await user.click(screen.getByRole('button', { name: context.name }));
  await user.click(await screen.findByRole('button', { name: 'Use this cluster' }));
  await user.type(await screen.findByRole('textbox', { name: 'ServiceAccount name' }), 'remembered-account');
  view.rerender(<Setup {...props} active={false} />);
  expect(screen.queryByRole('button', { name: 'kubectl context' })).toBeNull();
  view.rerender(<Setup {...props} active />);
  expect(screen.getByRole('button', { name: 'kubectl context' }).textContent).toContain(context.name);
  expect((screen.getByRole('textbox', { name: 'ServiceAccount name' }) as HTMLInputElement).value).toBe('remembered-account');
  expect(ipc.mock.calls.filter(([c]) => c === 'cluster_use')).toHaveLength(1);
  expect(ipc.mock.calls.filter(([c]) => c === 'cluster_contexts')).toHaveLength(1);
});

test('without a usable GitHub CLI the setup AI card offers the key first, reading the CLI state once', async () => {
  for (const localVm of ['installing', 'ready'] as const) {
    vi.stubGlobal('isTauri', true);
    const ipc = vi.fn((command: string) => {
      if (command === 'workspace_upgrade_status') return noUpgrade;
      if (command === 'setup_status') return { selected: 'localVm', localVm, model: localVm === 'ready' ? 'available' : 'locked', modelSupported: true };
      if (command === 'setup_requirements') return null;
      if (command === 'setup_github_cli') return 'missing';
      throw { kind: 'unavailable' };
    });
    mockIPC(ipc); render(<App />); await openLocalSetup();
    const key = await screen.findByRole('radio', { name: /^Your own API key/ }) as HTMLInputElement;
    await waitFor(() => expect(key.checked).toBe(true));
    expect(screen.getByText(/GitHub Copilot isn't offered first because GitHub CLI isn't installed on this computer/)).toBeTruthy();
    expect(ipc.mock.calls.filter(([command]) => command === 'setup_github_cli')).toEqual([['setup_github_cli', {}]]);
    expect(ipc.mock.calls.some(([command]) => ['setup_check_model', 'setup_connect_model', 'setup_connect_key'].includes(command))).toBe(false);
    cleanup(); clearMocks(); vi.unstubAllGlobals();
  }
});
