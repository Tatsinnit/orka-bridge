import { expect, test } from 'vitest';
import { firstJobPromptBytes, prepareFirstJobPrompt } from '../setup/first-job';
import { firstJobStarters, navigatorStarters, starterCatalog, type StarterDefinition } from './catalog';

const bytes = (value: string) => new TextEncoder().encode(value).length;

test('starter identities, revisions and public copy are stable and complete', () => {
  expect(starterCatalog).toHaveLength(8);
  expect(new Set(starterCatalog.map(starter => starter.id)).size).toBe(starterCatalog.length);
  expect(new Set(starterCatalog.map(starter => starter.title)).size).toBe(starterCatalog.length);
  for (const starter of starterCatalog) {
    expect(starter.id).toMatch(/^[a-z0-9]+(?:-[a-z0-9]+)*$/);
    expect(Number.isInteger(starter.revision) && starter.revision > 0).toBe(true);
    for (const copy of [starter.title, starter.summary, starter.outcome, starter.proof]) expect(copy.trim()).toBe(copy);
    expect(starter.summary.length).toBeGreaterThan(0);
    expect(starter.outcome.length).toBeGreaterThan(0);
    expect(starter.proof.length).toBeGreaterThan(0);
    expect('firstJob' in starter || 'navigator' in starter).toBe(true);
  }
});

test('first-job entry points contain complete native-valid prompts and capability-matched draft expectations', () => {
  expect(firstJobStarters.map(starter => starter.id)).toEqual([
    'rfc-requirement-words', 'kubernetes-stable-version', 'notes-to-tasks',
  ]);
  for (const starter of firstJobStarters) expect(Object.keys(starter).sort()).toEqual(['id', 'label', 'prompt']);
  for (const starter of starterCatalog as readonly StarterDefinition[]) {
    if (!starter.firstJob) continue;
    const prepared = prepareFirstJobPrompt(starter.firstJob.prompt);
    expect(prepared).toEqual({ ok: true, prompt: starter.firstJob.prompt });
    expect(bytes(starter.firstJob.prompt)).toBeLessThanOrEqual(firstJobPromptBytes);
    if (starter.capabilities.length === 2) {
      expect(starter.firstJob.expectedDraft).toEqual({ tools: ['web_fetch'], check: { kind: 'toolCalled', tool: 'web_fetch' } });
    } else {
      expect(starter.firstJob.expectedDraft.tools).toEqual([]);
      // Native draft validation rejects an empty check.
      expect(starter.firstJob.expectedDraft.check).toEqual({ kind: 'contains', value: expect.stringMatching(/\S/) });
    }
  }
});

test('Navigator entry points stay bounded and map to supported ordinary responses', () => {
  expect(navigatorStarters.map(starter => starter.id)).toEqual([
    'latest-go-release-task', 'github-release-summarizer', 'page-date-finder',
    'agent-test-explanation', 'orka-task-explanation',
  ]);
  for (const starter of navigatorStarters) expect(Object.keys(starter).sort()).toEqual(['id', 'label', 'message']);
  for (const starter of starterCatalog as readonly StarterDefinition[]) {
    if (!starter.navigator) continue;
    // An empty message would leave Send disabled.
    expect(starter.navigator.message).toMatch(/\S/);
    expect(starter.navigator.message.trim()).toBe(starter.navigator.message);
    expect(bytes(starter.navigator.message)).toBeLessThanOrEqual(64 * 1024);
    expect(['task', 'agent', 'explanation']).toContain(starter.navigator.expected);
  }
});

test('network-capable starters disclose a fixed public source or a person-supplied source', () => {
  const fixedSources: string[] = [];
  for (const starter of starterCatalog as readonly StarterDefinition[]) {
    if (starter.capabilities.length === 2) {
      expect(starter.source).toBeDefined();
      if (starter.source?.kind !== 'fixed') continue;
      expect(starter.source.urls.length).toBeGreaterThan(0);
      for (const value of starter.source.urls) {
        fixedSources.push(value);
        const url = new URL(value);
        expect(url.protocol).toBe('https:');
        expect(url.username + url.password).toBe('');
        expect(url.hostname).not.toMatch(/^(?:localhost|127(?:\.|$)|0\.0\.0\.0$|\[?::1\]?$)|(?:^|\.)example\.(?:com|org|net)$/i);
        const entryText = `${starter.firstJob?.prompt ?? ''}\n${starter.navigator?.message ?? ''}`;
        expect(entryText).toContain(value);
      }
    } else {
      expect(starter.source).toBeUndefined();
    }
  }
  expect(fixedSources).toEqual([
    'https://www.rfc-editor.org/rfc/rfc2119.txt',
    'https://dl.k8s.io/release/stable.txt',
    'https://go.dev/VERSION?m=text',
  ]);
});
