import { invoke, isTauri } from '@tauri-apps/api/core';

export type FirstJob = { id: string; prompt: string; phase: 'setup' };
export const firstJobPromptBytes = 8 * 1024;
const control = /\p{Cc}/u;

export function prepareFirstJobPrompt(value: string): { ok: true; prompt: string } | { ok: false; message: string } {
  const prompt = value.replaceAll('\r\n', '\n').replaceAll('\r', '\n').trim();
  if (!prompt) return { ok: false, message: 'Write what you want done first.' };
  if ([...prompt].some(character => character !== '\n' && character !== '\t' && control.test(character))) {
    return { ok: false, message: 'Remove unsupported control characters from the job.' };
  }
  if (new TextEncoder().encode(prompt).length > firstJobPromptBytes) {
    return { ok: false, message: 'This job is too long. Shorten it to 8,192 bytes or less.' };
  }
  return { ok: true, prompt };
}

export const isFirstJobId = (value: unknown): value is string => typeof value === 'string'
  && /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(value)
  && value !== '00000000-0000-0000-0000-000000000000';

export function isFirstJob(value: unknown): value is FirstJob {
  if (!(typeof value === 'object' && value !== null && !Array.isArray(value)
    && Object.keys(value).sort().join(',') === 'id,phase,prompt'
    && 'id' in value && isFirstJobId(value.id)
    && 'prompt' in value && typeof value.prompt === 'string'
    && 'phase' in value && value.phase === 'setup')) return false;
  const prepared = prepareFirstJobPrompt(value.prompt);
  return prepared.ok && prepared.prompt === value.prompt;
}

export async function beginFirstJob(prompt: string): Promise<{ ok: true; job: FirstJob } | { ok: false; message: string }> {
  const prepared = prepareFirstJobPrompt(prompt);
  if (!prepared.ok) return prepared;
  if (!isTauri()) return { ok: false, message: 'Jobs can be saved only in the native app.' };
  try {
    const value = await invoke<unknown>('first_job_begin', { prompt: prepared.prompt });
    if (isFirstJob(value)) return { ok: true, job: value };
  } catch { /* Native details and paths never enter the prompt UI. */ }
  return { ok: false, message: 'The job could not be saved. Check the text and try again.' };
}

export async function discardFirstJob(id: string): Promise<{ ok: true } | { ok: false; message: string }> {
  if (!isTauri() || !isFirstJobId(id)) return { ok: false, message: 'The saved job could not be discarded.' };
  try { await invoke('first_job_discard', { id }); return { ok: true }; }
  catch { return { ok: false, message: 'The saved job could not be discarded.' }; }
}

export async function discardUnreadableFirstJob(token: string): Promise<{ ok: true } | { ok: false; message: string }> {
  if (!isTauri() || !isFirstJobId(token)) return { ok: false, message: 'The unreadable job could not be discarded.' };
  try { await invoke('first_job_discard_unreadable', { token }); return { ok: true }; }
  catch { return { ok: false, message: 'The unreadable job could not be discarded.' }; }
}

// A saved job whose run reached a result (reviewed or stopped) is no longer setup to continue: This computer reads as a
// ready workspace and the job stays only as a way back to that result. Native keeps the job; this remembers, by the
// job's id, that its run got that far, so a relaunch doesn't offer the finished job as the next step again.
const resultPreference = 'bridge.firstJobResult.v1';
export function firstJobResultId(): string | undefined {
  try { const value = localStorage.getItem(resultPreference); return isFirstJobId(value) ? value : undefined; } catch { return undefined; }
}
export function rememberFirstJobResult(id: string) {
  try { localStorage.setItem(resultPreference, id); } catch { /* Without it, a relaunch shows the job's setup again. */ }
}
export function forgetFirstJobResult(id?: string) {
  try { if (id === undefined || localStorage.getItem(resultPreference) === id) localStorage.removeItem(resultPreference); } catch { /* Ids are compared before use. */ }
}
