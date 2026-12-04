import { noUpgrade } from './test-upgrade';
import { openLocalSetup } from './test-navigation';
import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import App from '../App';
import SetupHarness from './SetupHarness';
import { isRunSnapshot } from '../designer/run-api';

const preference = 'bridge.welcomeSeen.v1';
const unselected = { selected: null, localVm: 'idle', model: 'locked' };
const jobId = '12345678-1234-4abc-8def-123456789abc';
const headline = 'What do you want done?';
const requirements = { memoryBytes: 6442450944, stateDiskBytes: 34359738368, downloadBytes: 2800000000, setupDiskBytes: null, freeDiskBytes: null, readySeconds: null };
function native(initial: object = unselected, sizing: unknown = requirements) {
  vi.stubGlobal('isTauri', true);
  let status = initial;
  const ipc = vi.fn((command: string, args?: unknown) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_status') return status;
    if (command === 'setup_requirements') return sizing;
    if (command === 'first_job_begin') {
      const prompt = String(typeof args === 'object' && args !== null && !Array.isArray(args) && 'prompt' in args ? args.prompt : '');
      const existing = 'firstJob' in status ? status.firstJob as { prompt: string } : undefined;
      if (existing && existing.prompt !== prompt) throw Error('different job');
      const job = existing ?? { id: jobId, prompt, phase: 'setup' };
      status = { ...status, firstJob: job };
      return job;
    }
    if (command === 'first_job_discard') {
      status = { ...status };
      delete (status as { firstJob?: unknown }).firstJob;
      return;
    }
    if (command === 'first_job_discard_unreadable') {
      status = { ...status };
      delete (status as { firstJobUnreadable?: unknown }).firstJobUnreadable;
      return;
    }
    if (command === 'setup_select_local') {
      status = { ...status, selected: 'localVm', localVm: 'starting', model: 'locked' };
      return status;
    }
    if (command === 'setup_connect_model') return { ready: true, connection: { kind: 'copilot', model: 'gpt-5.6-terra' } };
    throw new Error('Unsupported command');
  });
  mockIPC(ipc);
  return ipc;
}
beforeEach(() => { localStorage.clear(); });
afterEach(() => { cleanup(); clearMocks(); vi.restoreAllMocks(); vi.unstubAllGlobals(); localStorage.clear(); });

test('Start with an example remembers the welcome without starting a workspace, including on remount', async () => {
  const ipc = native(); const user = userEvent.setup(); const first = render(<App />);
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  await waitFor(() => expect(document.querySelector('#tab-status-Overview')?.textContent).toBe(''));
  // The job leads; the way in without typing sits beside the setup time.
  expect(screen.getByRole('button', { name: 'Save job and set up' }).classList.contains('button-primary')).toBe(true);
  expect(screen.getByText('Mostly a 2.8 GB download').parentElement).toBe(screen.getByRole('button', { name: 'Start with an example' }).parentElement);
  const journey = screen.getByRole('list', { name: 'What happens next' });
  expect([...journey.querySelectorAll('b')].map(step => step.textContent)).toEqual(['Set up', 'Connect AI', 'Run your job']);
  expect(screen.queryByText('Write it')).toBeNull();
  expect(screen.getByText('NOTHING LEAVES THIS COMPUTER DURING SETUP. NO ACCOUNT IS CREATED.')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Start with an example' }));
  const heading = await screen.findByRole('heading', { name: 'Clusters' });
  expect(document.activeElement).toBe(heading);
  expect(localStorage.getItem(preference)).toBe('1');
  first.unmount(); render(<App />);
  expect(await screen.findByRole('button', { name: 'Set up' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('a download already on this computer reads as already downloaded on Welcome and the choice', async () => {
  native({ ...unselected, workspaceFreshPlan: { image: { kind: 'cached' } } }); const user = userEvent.setup(); render(<App />);
  expect(await screen.findByText('Already downloaded')).toBeTruthy();
  expect(screen.queryByText(/Mostly a/)).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Start with an example' }));
  await user.click(await screen.findByRole('button', { name: 'Set up' }));
  expect(await screen.findByText((_, node) => node?.tagName === 'P' && node.textContent === 'Already downloaded. Needs virtualization and 6.4 GB of memory.')).toBeTruthy();
});

test('welcome chrome advances only after Start with an example, including with denied preference storage', async () => {
  native(); vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('Denied', 'SecurityError'); });
  const user = userEvent.setup(); render(<App />);
  expect(await within(screen.getByRole('navigation')).findByText('Start here')).toBeTruthy();
  expect(within(screen.getByRole('contentinfo')).getByText('Nothing is set up yet')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Start with an example' }));
  expect(within(screen.getByRole('navigation')).getByText('Choose where agents run')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  expect(document.querySelectorAll('#page-title')).toHaveLength(1);
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  expect(await screen.findByRole('button', { name: 'Set up' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
});

test('a saved native choice skips welcome even without a renderer preference', async () => {
  const ipc = native({ selected: 'localVm', localVm: 'starting', model: 'locked' }); render(<App />);
  expect(await screen.findByText('Starting the workspace…')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('someone who already runs Orka reaches their cluster from Welcome, without starting a local workspace', async () => {
  const ipc = native(); const user = userEvent.setup(); render(<App />);
  await user.click(await screen.findByRole('button', { name: 'I already run Orka on a cluster' }));
  expect(await screen.findByRole('button', { name: 'kubectl context' })).toBeTruthy();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('keyboard disclosure and opening local setup are inert; only Continue starts once', async () => {
  localStorage.setItem(preference, '1'); const ipc = native(); const user = userEvent.setup(); render(<App />);
  const local = await screen.findByRole('button', { name: 'Set up' });
  local.focus(); await user.keyboard(' ');
  const disclosure = screen.getByRole('button', { name: "What's inside" });
  const details = document.getElementById(disclosure.getAttribute('aria-controls')!);
  expect(details).not.toBeNull();
  expect(details?.hasAttribute('hidden')).toBe(true);
  disclosure.focus(); await user.keyboard('{Enter}');
  expect(disclosure.getAttribute('aria-expanded')).toBe('true');
  expect(screen.getByText(/workspace includes Orka/)).toBeTruthy();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
  const next = screen.getByRole('button', { name: 'Continue' });
  next.focus(); await user.keyboard('{Enter}{Enter}');
  expect(await screen.findByText('Starting the workspace…')).toBeTruthy();
  expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'This computer' }));
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_select_local')).toEqual([['setup_select_local', {}]]);
});

test('requirements render the native build values rather than fixed memory or disk sizes', async () => {
  localStorage.setItem(preference, '1'); native(unselected, { memoryBytes: 8589934592, stateDiskBytes: 68719476736, downloadBytes: 2380070756, setupDiskBytes: null, freeDiskBytes: null, readySeconds: null });
  render(<App />); await openLocalSetup();
  expect(screen.getByText((_, node) => node?.tagName === 'P' && node.textContent === 'Downloads about 2.4 GB. Needs virtualization and 8.6 GB of memory.')).toBeTruthy();
  expect(screen.getByText('Use Orka on a Kubernetes cluster you already have.')).toBeTruthy();
  expect(screen.getAllByText(/step 1 of 4/i)).toHaveLength(1);
  expect(within(screen.getByRole('contentinfo')).queryByText(/step 1/)).toBeNull();
  await userEvent.setup().click(screen.getByRole('button', { name: "What's inside" }));
  expect(screen.getByText((_, node) => node?.textContent === 'Data disk can grow to 68.7 GB.' && node.tagName === 'P')).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(false);
  expect(screen.queryByText(/GiB|free disk|after installation/)).toBeNull();
});

test('debug requirements without a download retain RAM checks and disk facts without inventing a transfer', async () => {
  localStorage.setItem(preference, '1'); native(unselected, { ...requirements, downloadBytes: null });
  render(<App />); await openLocalSetup();
  expect(await screen.findByText((_, node) => node?.tagName === 'P' && node.textContent === 'Needs virtualization and 6.4 GB of memory.')).toBeTruthy();
  expect(screen.queryByText(/Downloads about/)).toBeNull();
  expect(screen.getByRole('region', { name: 'Computer requirements' })).toBeTruthy();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Continue' }).matches(':disabled')).toBe(false));
});

test('release welcome exposes unavailability before job submission and keeps the cluster route', async () => {
  const ipc = native({ ...unselected, localVm: 'notIntegrated' }, null); render(<App />);
  expect(await screen.findByRole('button', { name: 'Save job and set up' })).toBeTruthy();
  // No job can start here, and Welcome says so plainly; the cluster is the way on.
  expect(screen.getByRole('button', { name: 'Save job and set up' }).matches(':disabled')).toBe(true);
  expect(screen.getByRole('textbox', { name: headline }).matches(':disabled')).toBe(true);
  expect(screen.getByText("A job can't be started on this computer on this build.")).toBeTruthy();
  expect(screen.getByText("This build can't run agents here. Next, you connect a cluster you already have.")).toBeTruthy();
  expect(screen.getByRole('button', { name: 'I already run Orka on a cluster' }).classList.contains('button-secondary')).toBe(true);
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  // Nothing is downloaded here, so no download line contradicts it.
  expect(screen.queryByText(/Mostly a/)).toBeNull();
  expect(screen.getByText('Run your job')).toBeTruthy();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('release-unavailable setup stays explicit and does not invent requirements', async () => {
  localStorage.setItem(preference, '1'); native({ ...unselected, localVm: 'notIntegrated' }, null); render(<App />);
  expect(await screen.findByText('Workspace setup is not included in this build. Nothing will be downloaded or started.')).toBeTruthy();
  expect(screen.queryByText(/GiB/)).toBeNull();
});

test.each(['getItem', 'setItem'] as const)('denied preference %s does not prevent setup', async method => {
  native(); vi.spyOn(Storage.prototype, method).mockImplementation(() => { throw new DOMException('Denied', 'SecurityError'); });
  const user = userEvent.setup(); render(<App />);
  await user.click(await screen.findByRole('button', { name: 'Start with an example' }));
  expect(await screen.findByRole('button', { name: 'Set up' })).toBeTruthy();
});

test.each([
  { ...requirements, imageBytes: 3651994962 },
  { ...requirements, memoryBytes: Number.MAX_SAFE_INTEGER + 1 },
  { ...requirements, stateDiskBytes: 0 },
  { ...requirements, downloadBytes: 0 },
  { ...requirements, downloadBytes: 'SECRET_MARKER' },
  { memoryBytes: 'SECRET_MARKER', stateDiskBytes: 123 },
  { ...requirements, secret: 'SECRET_MARKER' },
  { ...requirements, readySeconds: -1 },
  { ...requirements, setupDiskBytes: 'SECRET_MARKER' },
  { memoryBytes: 6442450944, stateDiskBytes: 34359738368, downloadBytes: 2800000000 },
])('unsupported sizing cannot produce requirements copy or leak data: %j', async value => {
  localStorage.setItem(preference, '1'); native(unselected, value); render(<App />); await openLocalSetup();
  expect(await screen.findByText(/Requirements are not available yet for this build\./)).toBeTruthy();
  // What's inside still opens, and names no size.
  await userEvent.setup().click(screen.getByRole('button', { name: "What's inside" }));
  expect(screen.getByText(/Bridge checks the download before starting it\./)).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/\d[.,]\d GB|GiB/);
  expect(document.body.textContent).not.toContain('SECRET_MARKER');
});

test('an unseen welcome cannot hide a failed status read or overwrite its preference', async () => {
  native(); let failed = true;
  const ipc = vi.fn(command => command === 'workspace_upgrade_status' ? noUpgrade : command === 'setup_status'
    ? failed ? Promise.reject('SECRET_MARKER') : { selected: 'localVm', localVm: 'starting', model: 'locked' }
    : command === 'setup_requirements' ? requirements : Promise.reject({ kind: 'unavailable' }));
  mockIPC(ipc); const user = userEvent.setup(); render(<App />);
  expect(await screen.findByRole('alert')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  expect(localStorage.getItem(preference)).toBeNull();
  failed = false;
  await user.click(screen.getByRole('button', { name: 'Check again' }));
  expect(await screen.findByText('Starting the workspace…')).toBeTruthy();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(localStorage.getItem(preference)).toBeNull();
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('a delayed initial status cannot flash welcome over an existing workspace', async () => {
  native(); let complete!: (value: unknown) => void;
  mockIPC(command => command === 'workspace_upgrade_status' ? noUpgrade : command === 'setup_status' ? new Promise(resolve => { complete = resolve; })
    : command === 'setup_requirements' ? requirements : Promise.reject({ kind: 'unavailable' }));
  render(<App />);
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  complete({ selected: 'localVm', localVm: 'starting', model: 'locked' });
  await waitFor(() => expect(screen.getByText('Starting the workspace…')).toBeTruthy());
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
});

// Launch: Welcome whenever nothing is set up; Home once something is.
const team = { key: 'binding-primary', context: 'team-dev', namespace: 'agents', service: 'control / orka', stale: false, observedAt: 1700000000000, agents: [] };
function launch(status: object, places: object[] = [], upgrade: () => unknown = () => noUpgrade) {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn((command: string) => {
    if (command === 'workspace_upgrade_status') return upgrade();
    if (command === 'setup_status') return status;
    if (command === 'setup_requirements') return requirements;
    if (command === 'cluster_places') return { places, selectedKey: null, persistenceState: 'complete', accessLost: false };
    if (command === 'overview_places') return { places, historyState: 'complete', unobserved: [] };
    return Promise.reject({ kind: 'unavailable' });
  });
  mockIPC(ipc);
  return ipc;
}
const current = () => document.querySelector('.page-tab[aria-current="page"]')?.getAttribute('aria-label');

test('a computer that dismissed Welcome before but set nothing up opens on Welcome again', async () => {
  localStorage.setItem(preference, '1'); launch(unselected); render(<App />);
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  expect(screen.getByRole('textbox', { name: headline })).toBeTruthy();
  expect(current()).toBe('Clusters');
  expect(await within(screen.getByRole('navigation')).findByText('Start here')).toBeTruthy();
  expect(within(screen.getByRole('contentinfo')).getByText('Nothing is set up yet')).toBeTruthy();
});

test.each(['Start with an example'])('%s dismisses Welcome for the rest of the run', async name => {
  localStorage.setItem(preference, '1'); launch(unselected); const user = userEvent.setup(); render(<App />);
  await user.click(await screen.findByRole('button', { name }));
  await user.click(screen.getByRole('button', { name: 'Overview' }));
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  if (name !== 'Start with an example') await user.click(await screen.findByRole('button', { name: 'Back to clusters' }));
  expect(await screen.findByRole('button', { name: 'Set up' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  expect(localStorage.getItem(preference)).toBe('1');
});

test('an unreadable cluster list falls back to the stored dismissal', async () => {
  localStorage.setItem(preference, '1'); native(); render(<App />);
  expect(await screen.findByRole('button', { name: 'Set up' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
  expect(current()).toBe('Clusters');
});

test('a finished workspace opens on Home without first showing the Clusters list', async () => {
  let finish!: (value: unknown) => void;
  const upgrade = new Promise(resolve => { finish = resolve; });
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  launch({ selected: 'localVm', localVm: 'ready', model: 'available' }, [], () => upgrade); render(<App />);
  await waitFor(() => expect(screen.getByRole('contentinfo').textContent).toContain('Checking the workspace…'));
  expect(screen.getByText('Checking the workspace…', { selector: 'main p' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'This computer' })).toBeNull();
  finish(noUpgrade);
  expect(await screen.findByRole('region', { name: 'What do you want done?' })).toBeTruthy();
  expect(current()).toBe('Home');
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
});

test('a remembered cluster without a local workspace opens on Home, even with fresh storage', async () => {
  launch(unselected, [team]); render(<App />);
  expect(await screen.findByRole('region', { name: 'What do you want done?' })).toBeTruthy();
  expect(current()).toBe('Home');
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
});

test.each([
  ['setup in progress', { selected: 'localVm', localVm: 'starting', model: 'locked' }, 'attempted', noUpgrade],
  ['the first test still pending', { selected: 'localVm', localVm: 'ready', model: 'available' }, 'pending', noUpgrade],
  ['a workspace update', { selected: 'localVm', localVm: 'ready', model: 'available', workspaceReplaced: true }, 'attempted', { ...noUpgrade, state: 'incomplete' }],
])('%s still opens on Clusters', async (_, status, firstTest, upgrade) => {
  localStorage.setItem(preference, '1'); localStorage.setItem('bridge.firstTest.v1', firstTest);
  launch(status, [team], () => upgrade); render(<App />);
  await waitFor(() => expect(screen.queryByText('Checking the workspace…', { selector: 'main p' })).toBeNull());
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(current()).toBe('Clusters');
  expect(screen.queryByRole('button', { name: 'Start with an example' })).toBeNull();
});

test('a page chosen before the launch reads finish is kept', async () => {
  let finish!: (value: unknown) => void;
  const upgrade = new Promise(resolve => { finish = resolve; });
  localStorage.setItem('bridge.firstTest.v1', 'attempted');
  launch({ selected: 'localVm', localVm: 'ready', model: 'available' }, [], () => upgrade); const user = userEvent.setup(); render(<App />);
  await user.click(screen.getByRole('button', { name: 'Overview' }));
  finish(noUpgrade);
  await waitFor(() => expect(screen.getByRole('contentinfo').textContent).not.toContain('Checking the workspace…'));
  expect(current()).toBe('Overview');
});

const measuredMac = { memoryBytes: 6442450944, stateDiskBytes: 34359738368, downloadBytes: 2380070756, setupDiskBytes: 6997696512, freeDiskBytes: 24257590349, readySeconds: 134 };
test('a measured image shows its setup time on Welcome and its free and kept disk on the choice', async () => {
  native(unselected, measuredMac); render(<App />);
  expect(await screen.findByText('Mostly a 2.4 GB download, then about 2 minutes to start')).toBeTruthy();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Start with an example' }));
  await openLocalSetup();
  expect(await screen.findByText((_, node) => node?.tagName === 'P' && node.textContent === 'Downloads about 2.4 GB. Needs virtualization, 6.4 GB of memory and 24.3 GB of free disk.')).toBeTruthy();
  await userEvent.setup().click(screen.getByRole('button', { name: "What's inside" }));
  const disk = screen.getByText((_, node) => node?.textContent === 'About 7.0 GB stays in use after setup. Data disk can grow to 34.4 GB.' && node.tagName === 'P');
  // Each size keeps its unit on its line.
  expect([...disk.querySelectorAll('.no-break')].map(part => part.textContent)).toEqual(['7.0 GB', '34.4 GB.']);
});

test('Welcome claims no time or size it was not given', async () => {
  native(unselected, null); render(<App />);
  expect(await screen.findByText('Mostly a download')).toBeTruthy();
  expect(document.body.textContent).not.toMatch(/minute|\d GB/);
});

// Main's job-first setup: a job saved on Welcome is native intent that starts setup on this computer and waits there.
test('job intake saves native intent before setup and restores it without the renderer preference', async () => {
  const ipc = native(); const user = userEvent.setup(); const first = render(<App />);
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  const journey = screen.getByRole('list', { name: 'What happens next' });
  expect(within(journey).getByText('Your connected AI starts it and reviews the result.')).toBeTruthy();
  expect(journey.textContent).not.toMatch(/\bruntime\b/i);
  // The guided first run keeps its own chrome: the steps in the title bar and no sidebar.
  expect(document.querySelector('.app-shell')?.classList.contains('guided')).toBe(true);
  expect(within(screen.getByRole('list', { name: 'Setup progress' })).getByText('Try it')).toBeTruthy();
  const field = screen.getByRole('textbox', { name: headline });
  const submit = screen.getByRole('button', { name: 'Save job and set up' });
  expect(submit.matches(':disabled')).toBe(true);
  await user.type(field, 'Summarize the release notes');
  await user.click(submit);
  const heading = await screen.findByRole('heading', { name: 'Getting your workspace ready' });
  expect(document.activeElement).toBe(heading);
  expect(screen.getByText('Summarize the release notes')).toBeTruthy();
  // With a job saved, the last guided step is that job.
  expect(within(screen.getByRole('list', { name: 'Setup progress' })).getByText('Run your job')).toBeTruthy();
  expect(localStorage.getItem(preference)).toBe('1');
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
  localStorage.clear(); first.unmount(); render(<App />);
  expect(await screen.findByRole('heading', { name: 'Getting your workspace ready' })).toBeTruthy();
  expect(screen.getByText('Summarize the release notes')).toBeTruthy();
  expect(screen.queryByRole('heading', { name: headline })).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'first_job_begin')).toHaveLength(1);
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

// A starter is a whole job: a bare "Compare two approaches" could only be answered with a question back.
test('starter jobs fill and focus the box with a complete job, without saving or starting anything', async () => {
  const ipc = native(); const user = userEvent.setup(); render(<App />);
  await screen.findByRole('heading', { name: headline });
  const field = screen.getByRole<HTMLTextAreaElement>('textbox', { name: headline });
  expect(screen.getAllByRole('button').filter(button => button.closest('[aria-label="Or try"]')).map(button => button.textContent)).toEqual(['Summarize a web page', 'Look up a live fact', 'Turn notes into a to-do list']);
  await user.click(screen.getByRole('button', { name: 'Summarize a web page' }));
  expect(field.value).toBe('Read RFC 2119 at https://www.rfc-editor.org/rfc/rfc2119.txt and explain in three short bullet points when a specification says MUST, SHOULD and MAY.');
  await user.click(screen.getByRole('button', { name: 'Turn notes into a to-do list' }));
  expect(field.value).toBe('Turn these notes into a to-do list with an owner and a due day for each item: Priya sends the launch email on Tuesday. Sam fixes the sign-up bug before Monday. Lee books the venue by Friday and shares the budget with Priya.');
  await user.click(screen.getByRole('button', { name: 'Look up a live fact' }));
  expect(field.value).toBe('What is the current stable version of Kubernetes? Read https://dl.k8s.io/release/stable.txt and answer in one sentence, with the version exactly as the page gives it.');
  // No starter points at a placeholder page.
  expect(field.value).not.toContain('example.com');
  expect(document.activeElement).toBe(field);
  expect(screen.getByRole('button', { name: 'Save job and set up' }).matches(':disabled')).toBe(false);
  expect(ipc.mock.calls.some(([command]) => ['first_job_begin', 'setup_select_local'].includes(command))).toBe(false);
});

test('job setup keeps preflight authoritative and never arms the bundled first test', async () => {
  const ipc = native(); const user = userEvent.setup(); render(<App />);
  await user.type(await screen.findByRole('textbox', { name: headline }), 'Summarize https://example.com');
  await user.click(screen.getByRole('button', { name: 'Save job and set up' }));
  expect(await screen.findByRole('group', { name: 'Local workspace' })).toBeTruthy();
  expect(screen.getByText('Job saved; setup comes first')).toBeTruthy();
  expect(screen.queryByRole('radio', { name: 'On a cluster you already have' })).toBeNull();
  expect(screen.getByRole('region', { name: 'Computer requirements' })).toBeTruthy();
  const next = screen.getByRole('button', { name: 'Continue setup' });
  await waitFor(() => expect(next.matches(':disabled')).toBe(false));
  expect(localStorage.getItem('bridge.firstTest.v1')).toBeNull();
  await user.click(next);
  const steps = await screen.findByRole('list', { name: 'Setup steps' });
  expect(within(steps).getAllByRole('listitem').map(row => row.querySelector('b')?.textContent)).toEqual(['Set up', 'Connect the AI', 'Run your job']);
  expect(within(screen.getByRole('navigation')).getByText('Setting up, step 1 of 3')).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Meet your first agent' })).toBeNull();
  expect(localStorage.getItem('bridge.firstTest.v1')).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_select_local')).toHaveLength(1);
  expect(ipc.mock.calls.some(([command]) => ['setup_example', 'agent_run', 'job_run_start'].includes(command))).toBe(false);
});

test('a failed native save keeps the typed job and starts no setup side effect', async () => {
  const ipc = native(); mockIPC((command, args) => command === 'first_job_begin' ? Promise.reject('PRIVATE_PATH') : ipc(command, args));
  const user = userEvent.setup(); render(<App />);
  const field = await screen.findByRole<HTMLTextAreaElement>('textbox', { name: headline });
  await user.type(field, 'Keep this exact draft');
  await user.click(screen.getByRole('button', { name: 'Save job and set up' }));
  expect((await screen.findByRole('alert')).textContent).toBe('The job could not be saved. Check the text and try again.');
  expect(field.value).toBe('Keep this exact draft');
  expect(document.activeElement).toBe(field);
  expect(document.body.textContent).not.toContain('PRIVATE_PATH');
  expect(ipc.mock.calls.some(([command]) => command === 'setup_select_local')).toBe(false);
});

test('oversized UTF-8 input is explained before native save', async () => {
  const ipc = native(); const user = userEvent.setup(); render(<App />);
  const field = await screen.findByRole<HTMLTextAreaElement>('textbox', { name: headline });
  fireEvent.change(field, { target: { value: '界'.repeat(3000) } });
  await user.click(screen.getByRole('button', { name: 'Save job and set up' }));
  expect((await screen.findByRole('alert')).textContent).toBe('This job is too long. Shorten it to 8,192 bytes or less.');
  expect(field.getAttribute('aria-invalid')).toBe('true');
  expect(document.activeElement).toBe(field);
  expect(ipc.mock.calls.some(([command]) => command === 'first_job_begin')).toBe(false);
});

test('discard removes only the saved job and returns to intake without changing the workspace', async () => {
  const firstJob = { id: jobId, prompt: 'A saved job', phase: 'setup' };
  const ipc = native({ ...unselected, firstJob }); const user = userEvent.setup(); render(<App />);
  expect(await screen.findByText('A saved job')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Discard job' }));
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Save job and set up' }).matches(':disabled')).toBe(true);
  expect(screen.queryByText('A saved job')).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'first_job_discard')).toEqual([['first_job_discard', { id: jobId }]]);
  expect(ipc.mock.calls.some(([command]) => ['setup_select_local', 'setup_change_local'].includes(command))).toBe(false);
});

test('unreadable saved job does not block setup status and can be discarded with its opaque native token', async () => {
  const ipc = native({ ...unselected, firstJobUnreadable: jobId }); const user = userEvent.setup(); render(<App />);
  expect(await screen.findByRole('heading', { name: 'Saved job needs attention' })).toBeTruthy();
  expect(screen.getByRole('alert').textContent).toContain('newer version');
  expect(screen.queryByRole('heading', { name: headline })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Discard unreadable job' }));
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  expect(ipc.mock.calls.filter(([command]) => command === 'first_job_discard_unreadable')).toEqual([['first_job_discard_unreadable', { token: jobId }]]);
});

test('reopening local setup moves a connected saved job from setup to its run screen', async () => {
  const firstJob = { id: jobId, prompt: 'Keep this job visible', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob });
  const user = userEvent.setup(); render(<SetupHarness onOpenExample={() => {}} firstCheck="passed" />);
  expect(await screen.findByText('Keep this job visible')).toBeTruthy();
  expect(screen.getByRole('heading', { level: 1, name: 'Connect the AI' })).toBeTruthy();
  expect(screen.queryByRole('heading', { level: 1, name: 'Getting your workspace ready' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  const local = await screen.findByRole('region', { name: 'This computer' });
  await user.click(within(local).getByRole('button', { name: 'Connect the AI' }));
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(await screen.findByRole('heading', { level: 1, name: firstJob.prompt })).toBeTruthy();
  expect(screen.queryByRole('heading', { level: 1, name: 'Getting your workspace ready' })).toBeNull();
  expect(await screen.findByRole('list', { name: 'Job progress' })).toBeTruthy();
  expect(screen.getByText('Run your job', { selector: 'li b' })).toBeTruthy();
  expect(screen.queryByRole('region', { name: 'Workspace setup' })).toBeNull();
  expect(ipc.mock.calls.some(([command]) => command === 'job_run_start')).toBe(false);
});

test.each([
  ['acknowledged', 'running'], ['lost reply', 'running'], ['lost reply', 'finished'],
] as const)('a finished saved job remains available across a %s rerun recovered while %s', async (startReply, recovered) => {
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  const finished = {
    documentId: jobId, busy: null, state: 'complete', canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false,
    cancellation: 'none', modelConnected: true, source: null, stage: 'done', model: 'gpt-5.6-terra', report: null, acknowledged: [], pending: null, error: null,
    job: { stage: 'review', instructions: 'Read the release notes.', tools: [], answer: 'The release adds saved jobs.', used: [], review: { verdict: 'done', summary: 'The job is done.', gaps: [] }, startedAt: 1, finishedAt: 2 },
  };
  const running = { ...finished, state: 'running', canRun: false, canCancel: true, stage: 'observe', busy: { documentId: jobId, name: 'Your job' }, job: { ...finished.job, finishedAt: null, review: null } };
  const unknown = { ...finished, error: 'answer', job: { ...finished.job, finishedAt: 3, review: null } };
  let runSnapshot: object = finished;
  mockIPC((command, args) => {
    if (command === 'agent_run_status') return runSnapshot;
    if (command === 'job_run_start') { runSnapshot = running; return startReply === 'lost reply' ? Promise.reject(Error('lost reply')) : running; }
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<SetupHarness onOpenExample={() => {}} />);

  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByRole('heading', { level: 1, name: 'Done.' });
  await user.click(screen.getByRole('button', { name: 'Back to workspace' }));

  // With its result reached, the job is no setup step: This computer reads as the ready workspace, the job kept beside it.
  expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('This computer');
  expect(screen.queryByRole('list', { name: 'Setup steps' })).toBeNull();
  expect(within(screen.getByRole('region', { name: 'Saved job' })).getByText('Summarize the release notes')).toBeTruthy();
  expect(localStorage.getItem('bridge.firstJobResult.v1')).toBe(jobId);
  expect(document.activeElement).toBe(screen.getByRole('button', { name: 'View job result' }));
  await user.click(screen.getByRole('button', { name: 'View job result' }));
  expect(await screen.findByRole('heading', { level: 1, name: 'Done.' })).toBeTruthy();
  expect(screen.getByText('The release adds saved jobs.')).toBeTruthy();
  await user.click(screen.getByRole('button', { name: 'Run again' }));
  if (startReply === 'lost reply') {
    expect((await screen.findByRole('alert')).textContent).toContain('could not confirm the job start');
    if (recovered === 'finished') runSnapshot = unknown;
    await user.click(screen.getByRole('button', { name: 'Check job status' }));
  }
  if (recovered === 'running') {
    expect(await screen.findByRole('button', { name: 'Stop the job' })).toBeTruthy();
    runSnapshot = unknown;
  }
  await screen.findByRole('heading', { level: 1, name: 'Result unknown.' }, { timeout: 1500 });
  await user.click(screen.getByRole('button', { name: 'Back to workspace' }));
  // A rerun without a reviewed result leaves the job to finish again.
  const retriedJobStep = within(screen.getByRole('list', { name: 'Setup steps' })).getByText('Run your job', { selector: 'b' }).closest('li');
  expect(retriedJobStep?.textContent).not.toContain('Result ready');
  expect(screen.queryByRole('region', { name: 'Saved job' })).toBeNull();
  expect(localStorage.getItem('bridge.firstJobResult.v1')).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(1);
});

test.each([
  ['closing', 'Stopping the workspace'],
  ['closed', 'Workspace stopped'],
  ['cancelled', 'Setup paused'],
  ['failed', "The workspace couldn't start"],
] as const)('a saved job uses the %s workspace heading instead of claiming setup is still active', async (localVm, heading) => {
  const firstJob = { id: jobId, prompt: 'Keep the state truthful', phase: 'setup' };
  native({ selected: 'localVm', localVm, model: 'locked', firstJob });
  render(<SetupHarness onOpenExample={() => {}} />);
  expect(await screen.findByRole('heading', { level: 1, name: heading })).toBeTruthy();
  expect(screen.queryByRole('heading', { level: 1, name: 'Getting your workspace ready' })).toBeNull();
});

test('a connected saved job starts once and replaces setup with its running screen', async () => {
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  const started = 1_700_000_000_000;
  const idle = { documentId: jobId, busy: null, state: 'idle', canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', modelConnected: true, source: null, stage: null, model: null, report: null, acknowledged: [], pending: null, error: null };
  const running = { documentId: jobId, busy: { documentId: jobId, name: 'Your job' }, state: 'running', canRun: false, canCancel: true, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', modelConnected: true, source: null, stage: 'model', model: 'gpt-5.6-terra', report: null, acknowledged: [], pending: null, error: null, job: { stage: 'draft', instructions: null, tools: [], answer: null, used: [], review: null, startedAt: started, finishedAt: null } };
  let jobStarts = 0;
  let failSetup = false;
  expect(isRunSnapshot(running)).toBe(true);
  mockIPC((command, args) => {
    if (command === 'setup_status' && failSetup) return Promise.reject(Error('temporary setup read failure'));
    if (command === 'job_run_start') { jobStarts++; return running; }
    if (command === 'agent_run_status') return jobStarts === 0 ? idle : running;
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<SetupHarness onOpenExample={() => {}} />);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(await screen.findByRole('heading', { level: 1, name: job.prompt })).toBeTruthy();
  expect((await screen.findAllByText('Drafting the job')).length).toBeGreaterThan(0);
  expect(screen.queryByRole('navigation', { name: 'Main' })).toBeNull();
  expect(jobStarts).toBe(1);
  failSetup = true;
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1100)); });
  expect(screen.getByRole('heading', { level: 1, name: job.prompt })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Stop the job' })).toBeTruthy();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(1);
});

test('finishing Connect off Clusters keeps navigation visible until the job screen is opened', async () => {
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  let finishConnect!: (value: unknown) => void;
  const idle = { documentId: jobId, busy: null, state: 'idle', canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', modelConnected: true, source: null, stage: null, model: null, report: null, acknowledged: [], pending: null, error: null };
  const running = { ...idle, state: 'running', canRun: false, canCancel: true, busy: { documentId: jobId, name: 'Your job' }, stage: 'model', job: { stage: 'draft', instructions: null, tools: [], answer: null, used: [], review: null, startedAt: 1, finishedAt: null } };
  let starts = 0;
  mockIPC((command, args) => {
    if (command === 'setup_connect_model') return new Promise(resolve => { finishConnect = resolve; });
    if (command === 'agent_run_status') return starts ? running : idle;
    if (command === 'job_run_start') { starts++; return running; }
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<App />);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await waitFor(() => expect(finishConnect).toBeTypeOf('function'));
  await user.click(screen.getByRole('button', { name: 'Designer' }));
  await act(async () => finishConnect({ ready: true, connection: { kind: 'copilot', model: 'gpt-5.6-terra' } }));
  expect(screen.getByRole('navigation', { name: 'Main' })).toBeTruthy();
  expect(document.querySelector('.job-run-screen')?.closest('[hidden]')).toBeTruthy();
  expect(starts).toBe(1);
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  expect(await screen.findByRole('heading', { level: 1, name: job.prompt })).toBeTruthy();
  expect(starts).toBe(1);
});

// The guided first run's title bar already counts Set up, Connect AI and Run your job, so the run screen doesn't repeat
// them; its result marks the last step done, and Continue to Bridge moves on from the first run to Home with all of Bridge shown.
test('in the guided first run the job run screen leaves its steps to the title bar, and Continue to Bridge ends guidance on Home', async () => {
  localStorage.setItem(preference, '1'); localStorage.setItem('bridge.firstRun.v1', 'active');
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  const idle = { documentId: jobId, busy: null, state: 'idle', canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', modelConnected: true, source: null, stage: null, model: null, report: null, acknowledged: [], pending: null, error: null };
  const running = { ...idle, state: 'running', canRun: false, canCancel: true, busy: { documentId: jobId, name: 'Your job' }, stage: 'model', model: 'gpt-5.6-terra', job: { stage: 'draft', instructions: null, tools: [], answer: null, used: [], review: null, startedAt: 1, finishedAt: null } };
  const finished = { ...idle, state: 'complete', stage: 'done', model: 'gpt-5.6-terra', job: { stage: 'review', instructions: 'Read the release notes.', tools: [], answer: 'The release adds saved jobs.', used: [], review: { verdict: 'done', summary: 'The job is done.', gaps: [] }, startedAt: 1, finishedAt: 2 } };
  let snapshot: object = idle;
  mockIPC((command, args) => {
    if (command === 'agent_run_status') return (args as { documentId?: string } | undefined)?.documentId === jobId ? snapshot : { ...idle, documentId: (args as { documentId: string }).documentId };
    if (command === 'job_run_start') { snapshot = running; return running; }
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<App />);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  expect(await screen.findByRole('heading', { level: 1, name: job.prompt })).toBeTruthy();
  const shell = document.querySelector('.app-shell')!;
  expect(shell.classList.contains('guided')).toBe(true);
  const titleSteps = screen.getByRole('list', { name: 'Setup progress' });
  expect(within(titleSteps).getAllByRole('listitem').map(step => step.textContent)).toEqual(['Set up, done', 'Connect AI, done', '3Run your job']);
  expect(screen.queryByRole('list', { name: 'Job progress' })).toBeNull();
  snapshot = finished;
  expect(await screen.findByRole('heading', { level: 1, name: 'Done.' }, { timeout: 2000 })).toBeTruthy();
  await waitFor(() => expect(within(titleSteps).getAllByRole('listitem').map(step => step.textContent)).toEqual(['Set up, done', 'Connect AI, done', 'Run your job, done']));
  const actions = document.querySelector('.job-run-actions')!;
  expect(within(actions as HTMLElement).getAllByRole('button').map(button => [button.textContent, button.className])).toEqual([
    ['Continue to Bridge', 'button button-primary'], ['Run again', 'button button-secondary'], ['Discard job', 'button button-quiet'],
  ]);
  expect(screen.getByText('Your job is saved on this computer. To see this result again, open Clusters, then This computer.')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Back to workspace' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Continue to Bridge' }));
  await waitFor(() => expect(shell.classList.contains('guided')).toBe(false));
  expect(localStorage.getItem('bridge.firstRun.v1')).toBe('done');
  expect(screen.getByRole('navigation', { name: 'Main' })).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Home' }).getAttribute('aria-current')).toBe('page');
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Home' })));
  // The first run is finished: nothing anywhere offers the job as setup to continue.
  expect(within(screen.getByRole('contentinfo')).getByText('Workspace ready')).toBeTruthy();
  expect(screen.queryByText('Run your job')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  // This computer reads as the ready workspace with its AI; the job is kept as a small way back to its result.
  await waitFor(() => expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('This computer'));
  expect(screen.queryByRole('list', { name: 'Setup steps' })).toBeNull();
  const kept = screen.getByRole('region', { name: 'Saved job' });
  expect(within(kept).getAllByRole('button').map(button => [button.textContent, button.className])).toEqual([
    ['View job result', 'button button-secondary'], ['Discard job', 'button button-quiet'],
  ]);
  expect(within(kept).getByText('Discard job removes only this saved job. The workspace, the AI connection and your agents are kept.')).toBeTruthy();
  expect(screen.queryByText('Run your job')).toBeNull();
  // The AI that just ran the job is still connected: the page never asks for it again.
  expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull();
  expect(screen.queryByText(/Connecting AI also starts this saved job/)).toBeNull();
  await user.click(within(kept).getByRole('button', { name: 'View job result' }));
  expect(await screen.findByRole('heading', { level: 1, name: 'Done.' })).toBeTruthy();
});

// The AI card forgets its own state while the job's screen is showing, but the connection is kept in the workspace.
// Leaving a finished job must show that connection, not ask for it again or say connecting starts the job.
test('leaving a finished saved job shows the AI still connected, with no step asking for it again', async () => {
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  let connected = false;
  const base = { busy: null, canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', source: null, model: null, report: null, acknowledged: [], pending: null, error: null };
  const finished = { ...base, documentId: jobId, state: 'complete', stage: 'done', model: 'gpt-5.6-terra', modelConnected: true, job: { stage: 'review', instructions: 'Read the release notes.', tools: [], answer: 'The release adds saved jobs.', used: [], review: { verdict: 'done', summary: 'The job is done.', gaps: [] }, startedAt: 1, finishedAt: 2 } };
  mockIPC((command, args) => {
    const documentId = (args as { documentId?: string } | undefined)?.documentId;
    if (command === 'setup_connect_model') connected = true;
    if (command === 'agent_run_status') return documentId === jobId ? finished : { ...base, documentId, state: 'idle', stage: null, modelConnected: connected, model: connected ? 'gpt-5.6-terra' : null };
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<SetupHarness onOpenExample={() => {}} />);
  await user.click(await screen.findByRole('button', { name: 'Connect the AI' }));
  await screen.findByRole('heading', { level: 1, name: 'Done.' });
  const actions = document.querySelector('.job-run-actions') as HTMLElement;
  expect(within(actions).getAllByRole('button').map(button => button.textContent)).toEqual(['Back to workspace', 'Run again', 'Discard job']);
  expect(within(actions).getByRole('button', { name: 'Back to workspace' }).className).toBe('button button-primary');
  await user.click(screen.getByRole('button', { name: 'Back to workspace' }));

  await waitFor(() => expect(screen.getByRole('heading', { level: 1 }).textContent).toBe('This computer'));
  expect(screen.getByRole('button', { name: 'View job result' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull();
  expect(screen.queryByText(/Connecting AI also starts this saved job/)).toBeNull();
  expect(screen.queryByRole('list', { name: 'Setup steps' })).toBeNull();
  expect(screen.getByRole('heading', { level: 2, name: 'AI' })).toBeTruthy();
  await waitFor(() => expect(screen.getByText('gpt-5.6-terra')).toBeTruthy());
  // Learning the connection from the workspace does not send the person back into the job's screen.
  expect(screen.queryByRole('heading', { level: 1, name: 'Done.' })).toBeNull();
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(1);
});

// A relaunch after the first job's result: Bridge opens on Home and This computer is the ready workspace, not the job's setup
// or its run screen. Native keeps a run's result only while Bridge is open, so View job result says it is gone.
test('a saved job whose result was reached before this launch opens as a ready workspace', async () => {
  localStorage.setItem(preference, '1'); localStorage.setItem('bridge.firstRun.v1', 'done');
  localStorage.setItem('bridge.firstJobResult.v1', jobId); localStorage.setItem('bridge.firstJobRunAttempt.v1', jobId);
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  const base = { busy: null, canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', source: null, report: null, acknowledged: [], pending: null, error: null };
  mockIPC((command, args) => {
    if (command === 'agent_run_status') return { ...base, documentId: (args as { documentId: string }).documentId, state: 'idle', stage: null, model: 'gpt-5.6-terra', modelConnected: true };
    return ipc(command, args);
  });
  const user = userEvent.setup(); render(<App />);
  await waitFor(() => expect(screen.getByRole('button', { name: 'Home' }).getAttribute('aria-current')).toBe('page'));
  await user.click(screen.getByRole('button', { name: 'Clusters' }));
  const local = await screen.findByRole('region', { name: 'This computer' });
  await waitFor(() => expect(within(local).getByText('Ready')).toBeTruthy());
  expect(within(local).getByRole('button', { name: 'Manage' })).toBeTruthy();
  expect(within(local).queryByText(/Run your job|saved job is ready/)).toBeNull();
  expect(screen.queryByRole('button', { name: 'Continue setup' })).toBeNull();
  await user.click(within(local).getByRole('button', { name: 'Manage' }));
  expect((await screen.findByRole('heading', { level: 1 })).textContent).toBe('This computer');
  await waitFor(() => expect(screen.getByText('gpt-5.6-terra')).toBeTruthy());
  expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull();
  await user.click(within(screen.getByRole('region', { name: 'Saved job' })).getByRole('button', { name: 'View job result' }));
  expect(await screen.findByText("This job's earlier result is no longer available. Start the job again for a new result.")).toBeTruthy();
  expect(screen.getByRole('button', { name: 'Start job now' })).toBeTruthy();
  expect(ipc.mock.calls.some(([command]) => command === 'job_run_start' || command === 'setup_connect_model')).toBe(false);
});

test('a ready workspace whose AI is already connected opens with the AI connected', async () => {
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available' });
  const base = { busy: null, canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', source: null, report: null, acknowledged: [], pending: null, error: null };
  mockIPC((command, args) => {
    if (command === 'agent_run_status') return { ...base, documentId: (args as { documentId: string }).documentId, state: 'idle', stage: null, model: 'gpt-5.6-terra', modelConnected: true };
    return ipc(command, args);
  });
  render(<SetupHarness onOpenExample={() => {}} />);
  expect(await screen.findByText('gpt-5.6-terra')).toBeTruthy();
  expect(screen.getAllByText('Connected').length).toBeGreaterThan(0);
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Connect the AI' })).toBeNull());
  expect(screen.getByRole('region', { name: 'This computer' }).textContent).not.toContain('Needs you');
  expect(ipc.mock.calls.filter(([command]) => command === 'setup_connect_model')).toHaveLength(0);
});

test('a saved job that has not run yet still waits for Connect, even when the workspace reports a connection', async () => {
  const job = { id: jobId, prompt: 'Summarize the release notes', phase: 'setup' };
  const ipc = native({ selected: 'localVm', localVm: 'ready', model: 'available', firstJob: job });
  const base = { busy: null, canRun: true, canCancel: false, canRetryCancellation: false, canCheckCancellation: false, cancellation: 'none', source: null, report: null, acknowledged: [], pending: null, error: null };
  mockIPC((command, args) => {
    if (command === 'agent_run_status') return { ...base, documentId: (args as { documentId: string }).documentId, state: 'idle', stage: null, model: 'gpt-5.6-terra', modelConnected: true };
    return ipc(command, args);
  });
  render(<SetupHarness onOpenExample={() => {}} />);
  // Connect is the person's consent to start the saved job, so it is not skipped.
  expect(await screen.findByRole('button', { name: 'Connect the AI' })).toBeTruthy();
  expect(ipc.mock.calls.some(([command]) => command === 'job_run_start')).toBe(false);
});

test('a late status reply cannot erase an acknowledged saved job', async () => {
  vi.stubGlobal('isTauri', true);
  let status: Record<string, unknown> = { ...unselected };
  let hold = false; let release!: () => void;
  const ipc = vi.fn((command: string, args?: unknown) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_requirements') return requirements;
    if (command === 'setup_status') {
      if (!hold) return status;
      hold = false; const stale = { ...status };
      return new Promise(resolve => { release = () => resolve(stale); });
    }
    if (command === 'first_job_begin') {
      const prompt = String(typeof args === 'object' && args !== null && !Array.isArray(args) && 'prompt' in args ? args.prompt : '');
      const job = { id: jobId, prompt, phase: 'setup' };
      status = { ...status, firstJob: job }; return job;
    }
    return Promise.reject({ kind: 'unavailable' });
  });
  mockIPC(ipc); const user = userEvent.setup(); render(<App />);
  const field = await screen.findByRole('textbox', { name: headline });
  hold = true; act(() => window.dispatchEvent(new Event('focus')));
  await waitFor(() => expect(release).toBeTypeOf('function'));
  await user.type(field, 'Keep the saved job');
  await user.click(screen.getByRole('button', { name: 'Save job and set up' }));
  expect(await screen.findByText('Keep the saved job')).toBeTruthy();
  await act(async () => release());
  expect(screen.getByText('Keep the saved job')).toBeTruthy();
  expect(screen.queryByRole('heading', { name: headline })).toBeNull();
  expect(localStorage.getItem('bridge.firstTest.v1')).toBeNull();
});

test('a late status reply cannot restore a discarded job', async () => {
  vi.stubGlobal('isTauri', true);
  const firstJob = { id: jobId, prompt: 'Discard this job', phase: 'setup' };
  let status: Record<string, unknown> = { ...unselected, firstJob };
  let hold = false; let release!: () => void;
  mockIPC((command: string) => {
    if (command === 'workspace_upgrade_status') return noUpgrade;
    if (command === 'setup_requirements') return requirements;
    if (command === 'setup_status') {
      if (!hold) return status;
      hold = false; const stale = { ...status };
      return new Promise(resolve => { release = () => resolve(stale); });
    }
    if (command === 'first_job_discard') { status = { ...unselected }; return; }
    return Promise.reject({ kind: 'unavailable' });
  });
  const user = userEvent.setup(); render(<App />);
  expect(await screen.findByText('Discard this job')).toBeTruthy();
  hold = true; act(() => window.dispatchEvent(new Event('focus')));
  await waitFor(() => expect(release).toBeTypeOf('function'));
  await user.click(screen.getByRole('button', { name: 'Discard job' }));
  expect(await screen.findByRole('heading', { name: headline })).toBeTruthy();
  await act(async () => release());
  expect(screen.getByRole('heading', { name: headline })).toBeTruthy();
  expect(screen.queryByText('Discard this job')).toBeNull();
});

test.each(['getItem', 'setItem'] as const)('denied preference %s does not prevent saving a job', async method => {
  native(); vi.spyOn(Storage.prototype, method).mockImplementation(() => { throw new DOMException('Denied', 'SecurityError'); });
  const user = userEvent.setup(); render(<App />);
  await user.type(await screen.findByRole('textbox', { name: headline }), 'Explain the API');
  await user.click(screen.getByRole('button', { name: 'Save job and set up' }));
  expect(await screen.findByRole('heading', { name: 'Getting your workspace ready' })).toBeTruthy();
  expect(screen.getByText('Explain the API')).toBeTruthy();
});
