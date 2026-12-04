import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import Model from './Model';
import { githubCli } from './modelState';

const { invoke, isTauri } = vi.hoisted(() => ({ invoke: vi.fn(), isTauri: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke, isTauri }));
beforeEach(() => { invoke.mockReset(); isTauri.mockReturnValue(true); });
afterEach(() => { cleanup(); });

const route = (name: RegExp) => screen.getByRole('radio', { name }) as HTMLInputElement;
const copilot = () => route(/^GitHub Copilot/);
const key = () => route(/^Your own API key/);
const missing = "GitHub Copilot isn't offered first because GitHub CLI isn't installed on this computer. To use it, install GitHub CLI and sign in to github.com.";
const signedOut = "GitHub Copilot isn't offered first because GitHub CLI isn't signed in to github.com on this computer. To use it, sign in with GitHub CLI in your terminal.";

test('without a usable GitHub CLI the setup card offers the key first and says why', () => {
  for (const [state, line] of [['missing', missing], ['signedOut', signedOut]] as const) {
    render(<Model enabled={false} queueable setupCard githubCli={state} />);
    expect(key().checked).toBe(true);
    expect(copilot().checked).toBe(false);
    expect(screen.getByText(line)).toBeTruthy();
    // Copilot stays one click away, and choosing it leaves the explanation behind.
    fireEvent.click(copilot());
    expect(copilot().checked).toBe(true);
    expect(screen.queryByText(line)).toBeNull();
    cleanup();
  }
  // Nothing was read or sent to choose the route.
  expect(invoke).not.toHaveBeenCalled();
});

test('a signed-in or unknown GitHub CLI keeps Copilot first, without the explanation', () => {
  for (const state of ['signedIn', 'unknown', undefined] as const) {
    render(<Model enabled={false} queueable setupCard githubCli={state} />);
    expect(copilot().checked).toBe(true);
    expect(screen.queryByText(missing)).toBeNull();
    expect(screen.queryByText(signedOut)).toBeNull();
    cleanup();
  }
});

test('a late answer never overrides the route the person already chose', () => {
  const view = render(<Model enabled={false} queueable setupCard githubCli="unknown" />);
  fireEvent.click(key());
  fireEvent.click(copilot());
  view.rerender(<Model enabled={false} queueable setupCard githubCli="missing" />);
  expect(copilot().checked).toBe(true);
});

test('the CLI state is read once from native and anything unexpected is unknown', async () => {
  for (const [reply, expected] of [['missing', 'missing'], ['signedOut', 'signedOut'], ['signedIn', 'signedIn'], ['other', 'unknown'], [{ state: 'missing' }, 'unknown']] as const) {
    invoke.mockReset().mockResolvedValue(reply);
    await expect(githubCli()).resolves.toBe(expected);
    expect(invoke).toHaveBeenCalledExactlyOnceWith('setup_github_cli');
  }
  invoke.mockReset().mockRejectedValue(new Error('unavailable'));
  await expect(githubCli()).resolves.toBe('unknown');
  // The browser preview can't tell, so Copilot stays first there.
  isTauri.mockReturnValue(false);
  invoke.mockReset();
  await expect(githubCli()).resolves.toBe('unknown');
  expect(invoke).not.toHaveBeenCalled();
});
