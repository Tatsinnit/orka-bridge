import { invoke, isTauri } from '@tauri-apps/api/core';

// Finite facts native reports for Copy details for help: this build, this computer's system and whether the engine
// bundled with Bridge is all there. Never paths, user names, tokens or file contents.
export type HelpFacts = { appVersion: string; buildCommit: string | null; os: 'windows' | 'macos' | 'other'; osVersion: string | null; bundle: 'complete' | 'incomplete' | 'notChecked' };
const version = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]{1,32})?$/;
export function isHelpFacts(value: unknown): value is HelpFacts {
  if (!value || typeof value !== 'object' || Array.isArray(value) || Object.keys(value).sort().join(',') !== 'appVersion,buildCommit,bundle,os,osVersion') return false;
  const v = value as Record<string, unknown>;
  return typeof v.appVersion === 'string' && version.test(v.appVersion)
    && (v.buildCommit === null || typeof v.buildCommit === 'string' && /^[0-9a-f]{12}$/.test(v.buildCommit))
    && ['windows', 'macos', 'other'].includes(v.os as string)
    && (v.osVersion === null || typeof v.osVersion === 'string' && /^\d+(\.\d+){1,2}$/.test(v.osVersion))
    && ['complete', 'incomplete', 'notChecked'].includes(v.bundle as string);
}
export function helpFactLines(facts: HelpFacts): string[] {
  const system = { windows: 'Windows', macos: 'macOS', other: 'Other' }[facts.os];
  return [
    `Bridge version: ${facts.appVersion}${facts.buildCommit ? ` (build ${facts.buildCommit})` : ''}`,
    `System: ${system}${facts.osVersion ? ` ${facts.osVersion}` : ''}`,
    `Bundled files: ${{ complete: 'complete', incomplete: 'incomplete', notChecked: 'not checked' }[facts.bundle]}`,
  ];
}
// Lines for Copy details; none when native can't say, so copying still works.
export async function readHelpFacts(): Promise<string[]> {
  if (!isTauri()) return [];
  try {
    const value: unknown = await invoke('setup_help_facts');
    return isHelpFacts(value) ? helpFactLines(value) : [];
  } catch { return []; }
}
