import { clearMocks, mockIPC } from '@tauri-apps/api/mocks';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import ClusterCard from './ClusterCard';
import { DashboardButton, DashboardNotice, dashboardWords, useDashboard } from './DashboardAction';
import { openDashboard, type SelectedPlace } from './api';

const target = { id: '00000000-0000-4000-8000-000000000002', context_id: '00000000-0000-4000-8000-000000000001', context_name: 'team-dev',
  service_name: 'orka', service_namespace: 'control', watched_namespace: 'agents', image: 'image:v1' };
const provider = { id: '00000000-0000-4000-8000-000000000003', name: 'team-model', ready: true };
const place = { key: 'binding-primary', context: 'team-dev', namespace: 'agents', service: 'control / orka', stale: false, observedAt: Date.now(), agents: [] };
afterEach(() => { cleanup(); clearMocks(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function Harness({ placeKey }: { placeKey?: string }) {
  const dashboard = useDashboard(placeKey);
  return <><DashboardButton dashboard={dashboard} disabled={!placeKey} /><DashboardNotice outcome={dashboard.outcome} /></>;
}
function native(reply: () => unknown) {
  vi.stubGlobal('isTauri', true);
  const ipc = vi.fn((command: string, args?: unknown) => command === 'dashboard_open' && args ? reply() : Promise.reject(Error('Unsupported: ' + command)));
  mockIPC(ipc);
  return ipc;
}

test.each([
  ['opened', 'status', 'The Orka dashboard opened in its own window, signed in. Downloads and links to other sites don’t open there.'],
  ['dashboardOff', 'alert', 'This Orka installation doesn’t serve the dashboard. Its administrator can turn it on with the Helm value controller.dashboard.enabled=true.'],
  ['needsServiceAccount', 'alert', 'Bridge signs in to the dashboard only with a ServiceAccount. Use this cluster with a ServiceAccount to open it here.'],
  ['notConnected', 'alert', 'Reconnect this cluster to open its dashboard.'],
  ['failed', 'alert', 'Couldn’t open the dashboard. Check access again, then try once more.'],
] as const)('Open dashboard answers %s in plain words', async (outcome, role, words) => {
  const ipc = native(() => ({ outcome }));
  const user = userEvent.setup();
  render(<Harness placeKey="binding-primary" />);
  await user.click(screen.getByRole('button', { name: 'Open dashboard' }));
  expect((await screen.findByRole(role)).textContent).toBe(words);
  expect(dashboardWords[outcome]).toBe(words);
  // Only the place key crosses the boundary; no token, URL or window address comes back.
  expect(ipc.mock.calls.map(([command, args]) => [command, args])).toEqual([['dashboard_open', { key: 'binding-primary' }]]);
});

test('Open dashboard says it is opening and cannot be pressed twice meanwhile', async () => {
  let answer!: (value: unknown) => void;
  const ipc = native(() => new Promise(done => { answer = done; }));
  const user = userEvent.setup();
  render(<Harness placeKey="binding-primary" />);
  await user.click(screen.getByRole('button', { name: 'Open dashboard' }));
  const busy = screen.getByRole('button', { name: 'Opening dashboard…' });
  expect(busy.matches(':disabled')).toBe(true);
  await user.click(busy);
  expect(ipc).toHaveBeenCalledTimes(1);
  answer({ outcome: 'opened' });
  await screen.findByRole('status');
  expect(screen.getByRole('button', { name: 'Open dashboard' }).matches(':disabled')).toBe(false);
});

test('Open dashboard is unavailable, with its reason, until the place is known', () => {
  native(() => ({ outcome: 'opened' }));
  render(<Harness />);
  const button = screen.getByRole('button', { name: 'Open dashboard' });
  expect(button.matches(':disabled')).toBe(true);
  expect(button.getAttribute('title')).toBe('Checking this cluster first');
});

test('an unexpected or refused native reply reads as a plain failure', async () => {
  for (const reply of [() => ({ outcome: 'opened', url: 'http://127.0.0.1:1/' }), () => ({ outcome: 'focused' }), () => Promise.reject({ check: 'configuration', result: 'unknown' }), () => null]) {
    native(reply);
    expect(await openDashboard('binding-primary')).toBe('failed');
    clearMocks();
  }
  vi.stubGlobal('isTauri', false);
  expect(await openDashboard('binding-primary')).toBe('failed');
});

function card(accessLost: boolean) {
  vi.stubGlobal('isTauri', true);
  mockIPC(command => {
    if (command === 'cluster_places') return { places: [place], selectedKey: place.key, persistenceState: 'complete', accessLost };
    if (command === 'overview_places') return { places: [place], historyState: 'complete', unobserved: [] };
    if (command === 'dashboard_open') return { outcome: 'opened' };
    return Promise.reject(Error('Unsupported: ' + command));
  });
  const current: SelectedPlace = { kind: 'cluster', target, providers: [provider], providerId: provider.id };
  render(<ClusterCard entry={{ revision: 1, current, remembered: place }} selection={current} accessLost={accessLost} onPlace={vi.fn()} onOpenAgent={vi.fn()} onDone={vi.fn()} />);
}

test('a connected cluster offers Open dashboard beside Open your agent', async () => {
  card(false);
  const user = userEvent.setup();
  const button = await screen.findByRole('button', { name: 'Open dashboard' });
  await waitFor(() => expect(button.matches(':disabled')).toBe(false));
  expect(screen.getByRole('button', { name: 'Open your agent' })).toBeTruthy();
  await user.click(button);
  expect((await screen.findByText(dashboardWords.opened)).getAttribute('role')).toBe('status');
});

test('a cluster whose access needs reconnecting offers Reconnect, not the dashboard', async () => {
  card(true);
  await screen.findByRole('button', { name: 'Reconnect' });
  expect(screen.queryByRole('button', { name: 'Open dashboard' })).toBeNull();
});
