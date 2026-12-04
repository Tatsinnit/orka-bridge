import { expect, test, vi } from 'vitest';
import { helpFactLines, isHelpFacts, readHelpFacts, type HelpFacts } from './help-facts';

const facts: HelpFacts = { appVersion: '0.4.2', buildCommit: '0123456789ab', os: 'windows', osVersion: '10.0.26100', bundle: 'incomplete' };

test('help facts are exact finite values', () => {
  expect(isHelpFacts(facts)).toBe(true);
  expect(isHelpFacts({ ...facts, buildCommit: null, osVersion: null, os: 'macos', bundle: 'notChecked' })).toBe(true);
  for (const value of [null, [], {}, { ...facts, extra: 1 }, { ...facts, appVersion: 'C:\\Users\\someone' }, { ...facts, buildCommit: 'main' },
    { ...facts, os: 'linux' }, { ...facts, osVersion: 'Windows 11 Pro' }, { ...facts, bundle: 'missing' }]) expect(isHelpFacts(value)).toBe(false);
});

test('help facts read as plain lines', () => {
  expect(helpFactLines(facts)).toEqual(['Bridge version: 0.4.2 (build 0123456789ab)', 'System: Windows 10.0.26100', 'Bundled files: incomplete']);
  expect(helpFactLines({ ...facts, buildCommit: null, os: 'macos', osVersion: null, bundle: 'notChecked' }))
    .toEqual(['Bridge version: 0.4.2', 'System: macOS', 'Bundled files: not checked']);
});

test('copying still works when native facts are unavailable', async () => {
  // Outside Tauri there is no native side to ask.
  expect(await readHelpFacts()).toEqual([]);
  vi.resetModules();
  vi.doMock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: async () => { throw new Error('unavailable'); } }));
  const { readHelpFacts: read } = await import('./help-facts');
  expect(await read()).toEqual([]);
  vi.doUnmock('@tauri-apps/api/core');
});
