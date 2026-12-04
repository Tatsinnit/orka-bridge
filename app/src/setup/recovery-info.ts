export type HelpTopic = 'virtualization' | 'hypervisor' | 'workspace' | 'githubCliInstall' | 'githubSignIn' | 'openaiKey' | 'anthropicKey';
export type RecoveryInfo = { summary: string; action: string; topic?: HelpTopic; stage: string; retryBlocked?: boolean; heading?: string; preservation?: string; category?: string };
// Mirrors native WorkspaceOperation and WorkspaceCause exactly. A Rust test reads these two lines and the catalogue
// below, so a native cause without copy fails there; recovery-info.test.ts checks the copy itself.
export const operations = ['begin', 'requirements', 'download', 'verify', 'prepare', 'start', 'services', 'stop', 'serve'] as const;
export const causes = ['permission', 'noSpace', 'integrity', 'stillDamaged', 'workspaceUpdateRequired', 'workspaceVersionUnsupported', 'inUse', 'network', 'preparation', 'guestConnection', 'services', 'stopUnconfirmed', 'forcedStop', 'exited', 'engineMissing', 'unknown'] as const;
export type WorkspaceFailure = { operation: typeof operations[number]; cause: typeof causes[number]; codes: number[] };
export const isOsCode = (value: unknown): value is number => typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
export function isWorkspaceFailure(value: unknown): value is WorkspaceFailure {
  if (!value || typeof value !== 'object' || Array.isArray(value) || Object.keys(value).sort().join(',') !== 'cause,codes,operation') return false;
  const item = value as Record<string, unknown>;
  return operations.some(operation => operation === item.operation) && causes.some(cause => cause === item.cause)
    && Array.isArray(item.codes) && item.codes.length <= 4 && item.codes.every(isOsCode);
}
export const operationLabels: Record<WorkspaceFailure['operation'], string> = {
  // Nothing has started yet: a failure here never claims a later stage.
  begin: 'Getting ready to start',
  requirements: 'Checking requirements', download: 'Downloading the workspace', verify: 'Checking cluster files',
  prepare: 'Preparing the workspace', start: 'Starting the workspace', services: 'Starting cluster services', stop: 'Stopping the workspace',
  serve: 'Running the workspace',
};
// When replacing the workspace can address the cause: 'now' offers it at once, 'afterRetry' only once the same failure
// came back after Try again, 'never' when a fresh workspace can't help (it would lose the workspace for nothing).
export type FreshPolicy = 'now' | 'afterRetry' | 'never';
// One entry per native cause: a one-sentence cause in plain words, the one action that can fix it, and whether a fresh
// workspace can. The heading and what is kept follow the stage unless an entry says otherwise. Raw native text never
// appears here; it stays under Show details.
type CauseCopy = { summary: string; action: string; fresh: FreshPolicy; topic?: HelpTopic; retryBlocked?: boolean; heading?: string; preservation?: string };
export const causeCatalogue: Record<WorkspaceFailure['cause'], (operation: WorkspaceFailure['operation']) => CauseCopy> = {
  permission: operation => ({ summary: operation === 'prepare' || operation === 'verify' ? 'Bridge does not have permission to prepare the workspace.' : 'Bridge does not have permission to start the workspace.', action: 'Check Bridge file permissions, then press Try again.', topic: 'workspace', fresh: 'never' }),
  noSpace: () => ({ summary: "There isn't enough free space for the workspace.", action: 'Free some space on this computer, then press Try again.', topic: 'workspace', fresh: 'never' }),
  integrity: () => ({ summary: "The cluster download couldn't be verified.", action: 'Check that the cluster files match this Bridge build, then press Try again.', topic: 'workspace', fresh: 'afterRetry' }),
  // Bridge already set the damaged download aside and fetched it again once; a fresh workspace would download the same files.
  stillDamaged: () => ({ summary: 'The saved download was damaged, and the fresh download Bridge fetched to replace it was damaged too.', action: 'Check your internet connection, then press Try again to download the cluster files once more. If it happens again, copy the details for help.', fresh: 'never' }),
  workspaceUpdateRequired: () => ({ summary: 'This version of Bridge needs a new workspace.', action: 'Open the matching Bridge version.', retryBlocked: true, fresh: 'now' }),
  workspaceVersionUnsupported: () => ({ summary: 'This workspace uses different cluster files.', action: 'Open the matching Bridge version.', retryBlocked: true, fresh: 'now' }),
  inUse: () => ({ summary: 'The cluster files are still in use or need checking.', action: 'Close any other Bridge window, then press Try again.', topic: 'workspace', fresh: 'never' }),
  network: () => ({ summary: "The workspace couldn't be downloaded.", action: 'Check your internet connection, then press Try again.', fresh: 'never' }),
  preparation: () => ({ summary: "The workspace couldn't be prepared.", action: 'Press Try again. If it happens again, copy the details for help.', fresh: 'afterRetry' }),
  guestConnection: () => ({ summary: "The workspace didn't finish starting.", action: 'Press Try again to restart it. If it happens again, copy the details for help.', fresh: 'afterRetry' }),
  services: () => ({ summary: "The workspace's services couldn't start.", action: 'Press Try again to restart the workspace. If it happens again, copy the details for help.', fresh: 'afterRetry' }),
  stopUnconfirmed: () => ({ summary: "The workspace couldn't be stopped safely.", action: 'Quit Bridge and reopen it before trying again. The workspace may still be stopping.', topic: 'workspace', retryBlocked: true, fresh: 'never' }),
  forcedStop: () => ({ heading: 'The workspace was forcibly stopped', summary: 'The workspace was forcibly stopped without a clean shutdown.', action: 'Quit Bridge and reopen it before trying again.', preservation: 'Changes that had not reached disk may be lost.', topic: 'workspace', retryBlocked: true, fresh: 'never' }),
  exited: () => ({ heading: 'The workspace stopped', summary: 'The workspace on this computer stopped.', action: 'Press Try again to start it again. If it happens again, copy the details for help.', fresh: 'afterRetry' }),
  // The fix is a complete copy of Bridge; nothing on this computer needs replacing, so no fresh workspace is offered.
  engineMissing: () => ({ heading: 'Part of Bridge is missing', summary: 'Some files Bridge needs to run the local cluster are missing or incomplete in the folder Bridge was opened from.', action: 'Extract the whole download again, then open Bridge from the extracted folder.', preservation: 'Nothing on this computer was changed. Your agent files are kept.', fresh: 'never' }),
  // Bridge can't tell what went wrong, so it can't tell whether a fresh workspace would help: it is not offered.
  unknown: () => ({ summary: "Your workspace didn't start. Bridge couldn't tell why.", action: 'Press Try again. If it happens again, copy the details for help.', fresh: 'never' }),
};
// Only native finite metadata selects a cause. Private diagnostics are never input.
export function workspaceRecovery(failure?: WorkspaceFailure): RecoveryInfo {
  const operation = failure?.operation ?? 'start';
  const cause = failure?.cause ?? 'unknown';
  // The fresh-workspace policy is freshCanHelp's; the rest is what the card says.
  const entry = causeCatalogue[cause](operation);
  return {
    stage: operationLabels[operation], category: cause, summary: entry.summary, action: entry.action,
    heading: entry.heading ?? (operation === 'download' ? "The workspace couldn't be downloaded" : operation === 'prepare' || operation === 'verify' ? "The workspace couldn't be prepared" : "The workspace couldn't start"),
    preservation: entry.preservation ?? (operation === 'requirements' ? 'This check made no changes.'
      : operation === 'download' ? 'Your agent files are kept. Try again to continue setup.'
      : operation === 'prepare' || operation === 'verify' ? 'Your existing cluster and agent files are kept.'
      : operation === 'begin' ? 'Your agent files and any existing workspace are kept.'
      : 'Your workspace and agent files are kept.'),
    ...(entry.topic ? { topic: entry.topic } : {}), ...(entry.retryBlocked ? { retryBlocked: true } : {}),
  };
}
// Whether Start a fresh workspace is offered beside this failure. `retried`: the same failure came back after Try again.
// Before any stage, during requirements or a download, and while stopping, the workspace itself isn't what failed.
export function freshCanHelp(failure: WorkspaceFailure, retried: boolean): boolean {
  if (['begin', 'download', 'requirements', 'stop'].includes(failure.operation)) return false;
  const policy = causeCatalogue[failure.cause](failure.operation).fresh;
  return policy === 'now' || policy === 'afterRetry' && retried;
}

// `extra` are further finite lines, such as a fresh workspace's outcome.
// `facts` are this build's and this computer's finite facts (see help-facts.ts).
export function helpDetails(info: RecoveryInfo, codes: number[] = [], extra: string[] = [], facts: string[] = []): string {
  return ['Bridge workspace setup', `Operation: ${info.stage}`, `Category: ${info.category ?? 'requirements'}`,
    ...[...new Set(codes.filter(isOsCode))].slice(0, 4).map(code => `OS code: ${code}`), ...facts, ...extra, 'Private diagnostic text is not included.'].join('\n');
}

export function modelDetails(detail: string): string {
  const marker = detail.indexOf(' Guest Connect:');
  return marker >= 0 ? detail.slice(marker + 1) : detail;
}
