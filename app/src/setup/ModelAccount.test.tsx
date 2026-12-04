import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import Model from './Model';
import { connectKey, connectModel } from './modelState';
const { invoke, isTauri } = vi.hoisted(() => ({ invoke: vi.fn(), isTauri: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke, isTauri }));
beforeEach(() => { invoke.mockReset(); isTauri.mockReturnValue(true); });
afterEach(cleanup);
const copilot = { kind: 'copilot', model: 'gpt-5.6-terra' };
// The card is headed Connect the AI until it is connected, then AI.
const card = () => screen.getByRole('region', { name: /^(Connect the AI|AI)$/ });
function keyChoice() { fireEvent.click(screen.getByRole('radio', { name: /Your own API key/ })); }

test('a connected Copilot sign-in shows the fixed model and the account verified when it was saved', async () => {
  invoke.mockResolvedValue({ ready: true, connection: { ...copilot, account: 'octo-cat1' } });
  render(<Model enabled />);
  fireEvent.click(screen.getByRole('button', { name: 'Connect the AI' }));
  await screen.findByText(/^Connected$/);
  expect(card().textContent).toContain('GitHub Copilot');
  expect(screen.getByText('gpt-5.6-terra').tagName).toBe('CODE');
  expect(card().textContent).toContain('Saved GitHub sign-in: octo-cat1');
  expect(card().textContent).not.toContain('account unavailable');
});

test('a saved sign-in without verified account metadata says so instead of naming another account', async () => {
  invoke.mockResolvedValue({ ready: true, connection: copilot });
  render(<Model enabled />);
  fireEvent.click(screen.getByRole('button', { name: 'Connect the AI' }));
  await screen.findByText(/^Connected$/);
  expect(card().textContent).toContain('Saved GitHub sign-in: account unavailable');
  expect(screen.getByText('gpt-5.6-terra')).toBeTruthy();
});

test('account metadata is accepted only as a valid GitHub login on a Copilot connection', async () => {
  invoke.mockResolvedValue({ ready: true, connection: { ...copilot, account: 'a'.repeat(39) } });
  expect(await connectModel()).toMatchObject({ ok: true, connection: { account: 'a'.repeat(39) } });
  for (const account of ['', '-leading', 'two words', 'a'.repeat(40), 'name\n', 'ünicode', 7, null]) {
    invoke.mockResolvedValue({ ready: true, connection: { ...copilot, account } });
    expect(await connectModel()).toMatchObject({ ok: false });
  }
  invoke.mockResolvedValue({ ready: true, connection: { kind: 'key', vendor: 'openai', model: 'gpt-4.1', account: 'octocat' } });
  expect(await connectModel('openai')).toMatchObject({ ok: false });
  expect(await connectKey('openai', 'sk-synthetic-only')).toMatchObject({ ok: false });
});

test('before connecting, Copilot names no model until the account lists its own; keys name their default', () => {
  render(<Model enabled />);
  expect(card().textContent).toContain('Bridge checks your GitHub sign-in, then lists the models your Copilot plan offers.');
  expect(card().textContent).not.toMatch(/gpt-|a good default/);
  expect(screen.queryByRole('combobox')).toBeNull();
  expect(screen.queryByRole('listbox')).toBeNull();
  expect(card().textContent).not.toMatch(/Azure/);
  // A pre-connection screen never claims to know whose sign-in will be saved.
  expect(card().textContent).not.toMatch(/Saved GitHub sign-in|signed in as/i);
  keyChoice();
  expect(card().textContent).toContain('Model claude-sonnet-5-5, a good default.');
  fireEvent.click(screen.getByRole('button', { name: 'OpenAI' }));
  expect(card().textContent).toContain('Model gpt-4.1, a good default.');
  expect(card().textContent).not.toMatch(/Azure/);
});

test('key custody copy is neutral about the native store and names the workspace', () => {
  render(<Model enabled />); keyChoice();
  const help = card().querySelector('#model-key-help')!.textContent!;
  expect(help).toBe('Stored on this computer, never in your agent files.');
  expect(card().textContent).not.toMatch(/Keychain|Credential Manager|local cluster/);
});

test('a key cannot be queued; the waiting field says beside it that the key is pasted once the workspace is ready', () => {
  render(<Model enabled={false} queueable />); keyChoice();
  const field = screen.getByLabelText('API key') as HTMLInputElement;
  expect(field.disabled).toBe(true);
  const wait = card().querySelector('#model-key-wait')!;
  expect(wait.textContent).toBe("Paste the key once the workspace is ready. Bridge doesn't hold a key before then.");
  expect(field.getAttribute('aria-describedby')?.split(' ')).toContain('model-key-wait');
  expect(field.nextElementSibling).toBe(wait);
  expect(card().textContent).not.toContain("Bridge can't queue a key.");
  expect(screen.getByRole('button', { name: 'Connect the AI' }).hasAttribute('disabled')).toBe(true);
  expect(card().textContent).not.toMatch(/local cluster|Queued/);
  expect(invoke).not.toHaveBeenCalled();
});

test('a queued Copilot connection is a status row with a secondary Cancel, separate from the choice', () => {
  render(<Model enabled={false} queueable />);
  expect(card().textContent).toContain('Choose now to connect automatically when the workspace is ready.');
  fireEvent.click(screen.getByRole('button', { name: 'Connect the AI' }));
  const status = screen.getByRole('status');
  expect(status.textContent).toContain('Queued');
  expect(status.textContent).toContain('Connects when the workspace is ready.');
  expect(status.closest('fieldset')).toBeNull();
  const cancel = screen.getByRole('button', { name: 'Cancel queued connection' });
  expect(cancel.textContent).toBe('Cancel');
  expect(cancel.classList.contains('button-secondary')).toBe(true);
  expect(card().textContent).not.toMatch(/local cluster/);
  fireEvent.click(cancel);
  expect(screen.queryByText('Queued')).toBeNull();
  expect(invoke.mock.calls.map(([command]) => command)).toEqual(['setup_check_model']);
});

test('locked and failure copy names the workspace rather than the local cluster', async () => {
  const view = render(<Model enabled={false} />);
  expect(card().textContent).toContain('Start the workspace before connecting the AI.');
  view.rerender(<Model enabled />);
  expect(card().textContent).toContain('Your sign-in is shared only with your workspace.');
  for (const kind of ['modelGuest', 'modelDelivery', 'modelBusy', 'modelSession', 'modelReconnect', 'modelProviderUnreachable', 'modelConnect']) {
    invoke.mockRejectedValue({ kind });
    const result = await connectModel();
    expect(result.ok).toBe(false);
    if (!result.ok) expect(result.message).not.toMatch(/local cluster/);
  }
  invoke.mockRejectedValue({ kind: 'modelGuest' });
  fireEvent.click(screen.getByRole('button', { name: 'Connect the AI' }));
  expect((await screen.findByRole('alert')).textContent).toContain('Your workspace and agent files are kept.');
  expect(card().textContent).not.toMatch(/local cluster/);
});

test('the key field names the chosen company and its key prefix', async () => {
  render(<Model enabled />); keyChoice();
  const field = () => screen.getByLabelText('API key') as HTMLInputElement;
  expect(field().placeholder).toBe('Paste your Anthropic key (sk-ant-…)');
  fireEvent.click(screen.getByRole('button', { name: 'OpenAI' }));
  expect(field().placeholder).toBe('Paste your OpenAI key (sk-…)');
  expect(field().getAttribute('aria-describedby')).toBe('model-key-help');
});
