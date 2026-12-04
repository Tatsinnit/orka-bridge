import { expect, test } from 'vitest';
import { causeCatalogue, causes, freshCanHelp, helpDetails, isWorkspaceFailure, operationLabels, operations, workspaceRecovery, type WorkspaceFailure } from './recovery-info';

const failure = (cause: WorkspaceFailure['cause'], operation: WorkspaceFailure['operation'] = 'start', codes: number[] = []): WorkspaceFailure => ({ cause, operation, codes });

test('workspace metadata only accepts finite categories and at most four unsigned native codes', () => {
  expect(isWorkspaceFailure(failure('permission', 'start', [0, 0xffffffff]))).toBe(true);
  for (const value of [null, [], {}, failure('unknown', 'start', [-1]), failure('unknown', 'start', [1.5]),
    failure('unknown', 'start', [0x100000000]), failure('unknown', 'start', [1, 2, 3, 4, 5]),
    { ...failure('unknown'), operation: 'PRIVATE' }, { ...failure('unknown'), cause: 'PRIVATE' },
    { ...failure('unknown'), secret: 'PRIVATE' }]) expect(isWorkspaceFailure(value)).toBe(false);
});

test('cause and operation select plain copy without interpreting diagnostics', () => {
  const denied = workspaceRecovery(failure('permission'));
  expect(denied.summary).toContain('does not have permission');
  expect(denied.heading).toBe("The workspace couldn't start");
  const download = workspaceRecovery(failure('network', 'download'));
  expect(download.heading).toBe("The workspace couldn't be downloaded");
  expect(download.preservation).toContain('Your agent files are kept');
  expect(download.preservation).not.toContain('What you downloaded is kept');
  expect(workspaceRecovery(failure('preparation', 'prepare')).preservation).toContain('existing cluster and agent files are kept');
  expect(workspaceRecovery(failure('stopUnconfirmed', 'stop')).retryBlocked).toBe(true);
  expect(workspaceRecovery().summary).toContain("Your workspace didn't start");
});

test.each(['workspaceUpdateRequired', 'workspaceVersionUnsupported'] as const)('binding refusal %s stays distinct from a corrupt download', cause => {
  const metadata = { cause, operation: 'verify' as const, codes: [] };
  expect(isWorkspaceFailure(metadata)).toBe(true);
  const info = workspaceRecovery(metadata);
  expect(info.summary).not.toContain("couldn't be verified");
  expect(info.action).toBe('Open the matching Bridge version.');
  expect(info.retryBlocked).toBe(true);
  expect(info.preservation).toContain('existing cluster and agent files are kept');
  expect(helpDetails(info)).toContain(`Category: ${cause}`);
});

test('confirmed forced stop is not described as clean or still running', () => {
  const metadata = { cause: 'forcedStop', operation: 'stop', codes: [] };
  expect(isWorkspaceFailure(metadata)).toBe(true);
  const info = workspaceRecovery(metadata as WorkspaceFailure);
  expect(info.retryBlocked).toBe(true);
  expect(info.summary).toContain('forcibly stopped');
  expect(info.action).toContain('reopen');
  expect(info.preservation).toContain('may be lost');
  expect(info.action).not.toContain('may still be stopping');
});

test('copied help is fixed labels and accepted codes, not a free-form summary or diagnostic', () => {
  const info = workspaceRecovery(failure('permission', 'start', [5]));
  const copied = helpDetails(info, [5]);
  expect(copied).toContain('Operation: Starting the workspace');
  expect(copied).toContain('Category: permission');
  expect(copied).toContain('OS code: 5');
  expect(copied).not.toContain(info.summary);
});

test('a missing or incomplete VM engine says what is missing and how to fix it, without the OS error', () => {
  const metadata = failure('engineMissing', 'begin', [3]);
  expect(isWorkspaceFailure(metadata)).toBe(true);
  const info = workspaceRecovery(metadata);
  expect(info.heading).toBe('Part of Bridge is missing');
  expect(info.summary).toBe('Some files Bridge needs to run the local cluster are missing or incomplete in the folder Bridge was opened from.');
  expect(info.action).toBe('Extract the whole download again, then open Bridge from the extracted folder.');
  expect(info.preservation).toBe('Nothing on this computer was changed. Your agent files are kept.');
  expect(info.stage).toBe('Getting ready to start');
  expect(info.topic).toBeUndefined();
  expect(`${info.summary} ${info.action}`).not.toMatch(/os error|QEMU|engine|fresh|delete|remove/i);
  const copied = helpDetails(info, metadata.codes);
  expect(copied).toContain('Category: engineMissing');
  expect(copied).toContain('OS code: 3');
});

// The native side checks every cause has an entry; this checks what each entry says.
test.each(causes.flatMap(cause => operations.map(operation => [cause, operation] as const)))('%s at %s has plain copy, what is kept and one action', (cause, operation) => {
  expect(Object.keys(causeCatalogue)).toContain(cause);
  const info = workspaceRecovery(failure(cause, operation, [3]));
  for (const text of [info.heading, info.summary, info.action, info.preservation, info.stage]) {
    expect(text).toBeTruthy();
    // Raw OS errors and Rust Debug text stay under Show details.
    expect(text).not.toMatch(/os error|Runtime operation failed|Image\(|Io\(|Protocol\(|\{|::/);
  }
  expect(info.summary.trim().endsWith('.')).toBe(true);
  expect(info.stage).toBe(operationLabels[operation]);
});

test('a download still damaged after its refetch says so, asks for one more try and offers no fresh workspace', () => {
  const info = workspaceRecovery(failure('stillDamaged', 'download'));
  expect(info.stage).toBe('Downloading the workspace');
  expect(info.heading).toBe("The workspace couldn't be downloaded");
  expect(info.summary).toBe('The saved download was damaged, and the fresh download Bridge fetched to replace it was damaged too.');
  expect(info.action).toBe('Check your internet connection, then press Try again to download the cluster files once more. If it happens again, copy the details for help.');
  expect(info.preservation).toBe('Your agent files are kept. Try again to continue setup.');
  expect(info.retryBlocked).toBeUndefined();
  expect(causeCatalogue.stillDamaged('download').fresh).toBe('never');
  expect(freshCanHelp(failure('stillDamaged', 'download'), true)).toBe(false);
});

test('a failure before any stage claims no stage it never reached and offers no fresh workspace', () => {
  const early = failure('unknown', 'begin', [3]);
  expect(isWorkspaceFailure(early)).toBe(true);
  const info = workspaceRecovery(early);
  expect(info.stage).toBe('Getting ready to start');
  expect(info.heading).toBe("The workspace couldn't start");
  expect(info.summary).toBe("Your workspace didn't start. Bridge couldn't tell why.");
  expect(info.action).toContain('Try again');
  expect(info.preservation).toContain('agent files');
  expect(freshCanHelp(early, true)).toBe(false);
  expect(helpDetails(info, [3])).toContain('Operation: Getting ready to start');
});

test('a fresh workspace is offered only where replacing the workspace can address the cause', () => {
  // Different cluster files: at once. A broken workspace: once Try again failed the same way.
  expect(freshCanHelp(failure('workspaceUpdateRequired', 'verify'), false)).toBe(true);
  expect(freshCanHelp(failure('workspaceVersionUnsupported', 'verify'), false)).toBe(true);
  for (const cause of ['integrity', 'preparation', 'guestConnection', 'services', 'exited'] as const) {
    const at = cause === 'exited' ? 'serve' : 'start';
    expect(freshCanHelp(failure(cause, at), false)).toBe(false);
    expect(freshCanHelp(failure(cause, at), true)).toBe(true);
  }
  // Nothing a fresh workspace replaces is at fault, or Bridge can't tell.
  for (const cause of ['permission', 'noSpace', 'stillDamaged', 'inUse', 'network', 'stopUnconfirmed', 'forcedStop', 'engineMissing', 'unknown'] as const) {
    expect(freshCanHelp(failure(cause, 'start'), true)).toBe(false);
    expect(freshCanHelp(failure(cause, 'verify'), true)).toBe(false);
  }
  for (const operation of ['begin', 'download', 'requirements', 'stop'] as const) expect(freshCanHelp(failure('preparation', operation), true)).toBe(false);
});

test('copied help adds the build and system facts before any further lines', () => {
  const info = workspaceRecovery(failure('unknown', 'begin', [3]));
  const copied = helpDetails(info, [3], ['Fresh workspace: none'], ['Bridge version: 0.1.0', 'Bundled files: incomplete']).split('\n');
  expect(copied).toEqual(['Bridge workspace setup', 'Operation: Getting ready to start', 'Category: unknown', 'OS code: 3',
    'Bridge version: 0.1.0', 'Bundled files: incomplete', 'Fresh workspace: none', 'Private diagnostic text is not included.']);
});
