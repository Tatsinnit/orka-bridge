// Development-only browser preview. It answers native commands with scripted
// replies so the real UI can be walked in a browser without a VM. main.tsx loads
// it only from `npm run dev` with a `?scenario=` query; release builds never
// include it.
import { mockIPC, mockWindows } from '@tauri-apps/api/mocks';
import agentSource from '../../src-tauri/example-agent/web-reader.agent.md?raw';
import testSource from '../../src-tauri/example-agent/web-reader.agent.test.md?raw';
import { SAMPLE_DOCUMENT_ID } from '../designer/agent-api';
import type { JobReview, RunSnapshot } from '../designer/run-api';
import { NAVIGATOR_ID } from '../home/navigator-api';
import type { Observation } from '../overview/api';
import { orkaPermissions } from '../clusters/api';
import { sidebarPreference } from '../chrome/sidebar';
import { themePreference } from '../chrome/theme';
import {
  clusterCatalog, type Credential, contextTargets, createdSeed, deniedAccess, kubeContexts, failingClusterPlace, failingClusterProvider, failingClusterTarget, type FailureScenario,
  installationMismatch, keyInvalid, keyRejected, keyUnsupported, modelGuest, reconnectRefused, reconnectUnknown, sendRows, unreachableCluster, upgradeStatus, workspaceFailures,
} from './fixtures';

export const scenarios = {
  fresh: 'First run on a new computer',
  ready: 'Workspace ready, AI not connected',
  connected: 'Workspace ready, AI connected',
  restart: 'Reopened while the workspace starts',
  ghMissing: 'GitHub CLI not installed',
  ghSignedOut: 'GitHub CLI installed, signed out',
  runFails: 'Example test fails',
  vmFailed: 'Virtualization turned off',
  clusterReady: 'A cluster connected in this run',
  memoryLow: 'Not enough memory at setup',
  checkAtStart: 'Computer checks run when the workspace starts',
  wsStopped: 'Workspace stopped',
  wsCouldntStart: "Workspace couldn't start",
  wsBeforeStart: "Workspace couldn't start before setup began",
  wsForced: 'Workspace forcibly stopped',
  wsExited: 'Workspace stopped unexpectedly',
  wsUpdate: 'Workspace update needed',
  wsRestore: 'Interrupted update, restore offered',
  wsRecovery: 'Interrupted update, setup incomplete',
  wsVersionUnsupported: 'Workspace uses different cluster files',
  aiStuck: 'Workspace refuses to remove the previous AI connection',
  aiUnknown: "The workspace may keep an AI connection Bridge can't name",
  freshStopUnconfirmed: "Start a fresh workspace: the stop can't be confirmed",
  freshReclaimable: "Start a fresh workspace: the old workspace can't be deleted",
  freshDownload: 'Start a fresh workspace: the download must be fetched again',
  freshInterrupted: "Start a fresh workspace: set aside but not finished",
  freshConflict: "Start a fresh workspace: folders Bridge didn't expect",
  freshBlocked: "Start a fresh workspace isn't available after a workspace update",
  keyRejected: 'API key not accepted',
  keyUnsupported: "API keys aren't available on this workspace",
  aiMismatch: 'Saved AI connection from an earlier setup',
  clusterDenied: 'Cluster access denied',
  clusterUnreachable: "Can't reach the cluster",
  sendBlocked: 'Send blocked by destination checks',
  sendRunning: 'Send running on the cluster',
  sendFailed: 'Send finished with a failing test',
  sendPassed: 'Send finished with every test passing',
  sendLocalFailed: 'Local test failed, cluster ready to send',
  testIncomplete: 'First test is incomplete',
  runStale: 'Local result from before your last edit',
  overviewEmpty: 'No saved agents yet',
  clusterContexts: 'Add a cluster with kubectl contexts',
  wsStarting: 'First setup, the workspace starting',
  wsReadyNoAi: 'First setup left with the workspace ready and no AI',
  wsReinstall: 'Reopened after an interrupted first install: Bridge installs it again from the start',
  firstDownloadFails: 'First run: the workspace download fails once',
  firstCached: 'First run with the workspace download already on this computer',
  firstTestFails: 'First run: the first test fails',
  firstTestStale: 'First run: the first test needs running again',
  firstTestUnknown: 'First run: the first test result is unknown',
  copilotDenied: 'First run: GitHub Copilot not available to the account',
  copilotModelFallback: 'First run: the usual model is not offered, another is preselected',
  copilotNoModel: 'First run: the account offers no usable model',
  copilotUnreachable: "First run: this computer can't reach GitHub Copilot",
  copilotChoiceGone: 'First run: a saved model choice is no longer offered',
  navThinking: 'Navigator: thinking about an answer',
  navReplyFailed: 'Navigator: could not answer',
  navNoModel: 'Navigator: no model connected',
  navExplain: 'Navigator: explains Orka',
  navTask: 'Navigator: proposes a task',
  navTaskFails: 'Navigator: proposes a task that fails',
  navAgent: 'Navigator: proposes an agent',
  navTooOld: 'Navigator: workspace too old for the Navigator',
  noWorkspace: 'First run on a build without the local cluster',
  noWorkspaceChosen: 'A build without the local cluster, this computer chosen earlier',
  jobSaved: 'First run: a job saved from Welcome, setup not started',
  jobReady: 'First run: a saved job, the workspace ready and the AI connected; it runs and is reviewed done',
  jobPartly: 'As jobReady, reviewed as done in part',
  jobNotDone: 'As jobReady, reviewed as not done',
  jobUnknown: "As jobReady, but the answer can't be reviewed",
  jobBusy: "As jobReady, while the example's test holds the workspace",
  jobQuestion: 'As jobReady, but the job names no specifics, so the answer is a question back',
  jobUnreadable: "A saved job Bridge can't read",
} as const;
export type Scenario = keyof typeof scenarios;
type Gh = 'missing' | 'signedOut' | 'signedIn';

const GiB = 1024 ** 3;
const imageBytes = 3_334_537_216;
// Seconds per phase, shaped like a first run on a typical Windows computer.
const timing = { verify: 3, download: 8, copy: 8, start: 90, reopen: 30 };
const downloadBytes = 1_967_572_914;
const runSeconds = 20;
const pageChecksum = 'cf699c56340dc775230fde4ef84237d27563ea6ef52164c7d078072b586c3918';
const chatSeconds = 3;

const params = new URLSearchParams(location.search);
const requested = params.get('scenario') ?? 'fresh';
export const scenario: Scenario = requested in scenarios ? requested as Scenario : 'fresh';
const speed = Math.max(0.1, Number(params.get('speed')) || 1);
let gh: Gh = (['missing', 'signedOut', 'signedIn'] as const).find(value => value === params.get('gh'))
  ?? (scenario === 'ghMissing' ? 'missing' : scenario === 'ghSignedOut' ? 'signedOut' : 'signedIn');

const now = () => Date.now() * speed;
// The first-run scenarios start as a new computer does and differ only where they say.
const copilotScenario = scenario.startsWith('copilot');
const firstRun = scenario === 'firstDownloadFails' || scenario === 'firstCached' || scenario === 'firstTestFails' || scenario === 'firstTestStale' || scenario === 'firstTestUnknown' || copilotScenario;
// noWorkspace…: a build without the local cluster (a Linux build) reports this computer as not integrated.
const noWorkspace = scenario === 'noWorkspace' || scenario === 'noWorkspaceChosen';
// job…: a first job saved from Welcome is native intent, kept across launches until it is discarded.
const fresh = scenario === 'jobSaved' || scenario === 'jobUnreadable' || scenario === 'noWorkspace' || scenario === 'fresh' || scenario === 'vmFailed' || scenario === 'ghMissing' || scenario === 'ghSignedOut' || scenario === 'memoryLow' || scenario === 'checkAtStart' || firstRun;
// firstDownloadFails: the first download stops partway with a network failure; Try again then succeeds.
let downloadFails = scenario === 'firstDownloadFails';
// A first setup downloads the cluster files unless they are already on this computer.
const downloads = fresh && scenario !== 'firstCached';
let selected: 'localVm' | null = fresh ? null : 'localVm';
// wsStarting opens a first setup 12 seconds into starting, after the files were checked and installed.
// wsReinstall: native retired a first install that never booted at launch, so install starts again from checking.
let startedAt: number | null = scenario === 'restart' || scenario === 'wsReinstall' ? now() : scenario === 'wsStarting' ? now() - (timing.verify + timing.copy + 12) * 1000 : null;
let reopened = scenario === 'restart';
let stopped: 'cancelled' | 'closed' | null = null;
const navScenario = scenario.startsWith('nav');
// jobReady and the job… scenarios that end differently open with the workspace ready and the AI connected.
const jobRunScenario = scenario === 'jobReady' || scenario === 'jobPartly' || scenario === 'jobNotDone' || scenario === 'jobUnknown' || scenario === 'jobBusy' || scenario === 'jobQuestion';
let modelConnected = jobRunScenario || scenario === 'connected' || scenario === 'runFails' || scenario === 'clusterReady' || navScenario && scenario !== 'navNoModel';
// Preview data only: an account's Copilot catalog as the AI card's picker shows it.
const previewModels = [{ id: 'gpt-5.6-terra', name: 'GPT-5.6 Terra' }, { id: 'gpt-6.1-terra', name: 'GPT-6.1 Terra' }, { id: 'gpt-5.6-sol' }, { id: 'gpt-5.6-luna' }, { id: 'claude-sonnet-5.5' }, { id: 'gemini-4-neon' }, { id: 'gpt-4.1' }];
const copilotModels = scenario === 'copilotNoModel' ? [] : scenario === 'copilotModelFallback' || scenario === 'copilotChoiceGone' ? previewModels.slice(1) : previewModels;
// The same preference order as native: it only picks the preselected row.
const preselected = ['gpt-5.6-terra', 'gpt-6.1-terra', 'gpt-5.6-sol', 'gpt-5.6-luna', 'gpt-4.1'].find(id => copilotModels.some(m => m.id === id)) ?? copilotModels[0]?.id;
const copilotCatalog = () => ({ account: 'octocat', models: copilotModels, ...(preselected ? { preselected } : {}) });
let connectedModel = modelConnected ? 'gpt-5.6-terra' : null;
let staleChoice = scenario === 'copilotChoiceGone';
function copilotRefusal() {
  if (gh === 'missing') throw { kind: 'modelCaptureUnavailable' };
  if (gh === 'signedOut') throw { kind: 'modelCaptureFailed' };
  if (scenario === 'copilotDenied') throw { kind: 'modelCopilotAccessDenied', account: 'octocat' };
  if (scenario === 'copilotUnreachable') throw { kind: 'modelCopilotUnreachable', account: 'octocat' };
}

// Deterministic 64-hex digest; the preview only needs stable, distinct source ids.
function digest(text: string) {
  let h = 0x811c9dc5;
  let out = '';
  for (let round = 0; round < 8; round++) {
    for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i) ^ round, 16777619) >>> 0;
    out += h.toString(16).padStart(8, '0');
  }
  return out;
}
const uuid = (seed: string) => { const d = digest(seed); return `${d.slice(0, 8)}-${d.slice(8, 12)}-4${d.slice(13, 16)}-8${d.slice(17, 20)}-${d.slice(20, 32)}`; };
const installation = uuid('installation');
// The saved first job, as native keeps it: one at a time, or one it can't read, with the same refusals.
let firstJob: { id: string; prompt: string; phase: 'setup' } | null = scenario === 'jobSaved' || jobRunScenario ? { id: uuid('first-job'), prompt: scenario === 'jobQuestion' ? 'Compare two approaches' : 'Read RFC 2119 at https://www.rfc-editor.org/rfc/rfc2119.txt and explain in three short bullet points when a specification says MUST, SHOULD and MAY.', phase: 'setup' } : null;
let firstJobUnreadable: string | null = scenario === 'jobUnreadable' ? uuid('first-job-unreadable') : null;
const withFirstJob = (value: unknown) => typeof value === 'object' && value !== null
  ? { ...value, ...(firstJob ? { firstJob } : firstJobUnreadable ? { firstJobUnreadable } : {}) } : value;
function beginFirstJob(args?: Record<string, unknown>) {
  const prompt = typeof args?.prompt === 'string' ? args.prompt.replaceAll('\r\n', '\n').replaceAll('\r', '\n').trim() : '';
  if (firstJobUnreadable || !jobPrompt(prompt)) throw 'The job could not be saved. Check the text and try again.';
  if (firstJob) { if (firstJob.prompt !== prompt) throw 'The job could not be saved. Check the text and try again.'; return firstJob; }
  firstJob = { id: uuid(`first-job-${prompt}`), prompt, phase: 'setup' };
  return firstJob;
}

type Doc = { name: string; agent: string; tests: string };
const docs = new Map<string, Doc>([[SAMPLE_DOCUMENT_ID, { name: 'web-reader', agent: agentSource, tests: testSource }]]);
let selectedDocument = SAMPLE_DOCUMENT_ID;
const source = (doc: Doc) => ({ agent: digest(doc.agent), tests: digest(doc.tests) });

type Phase = { localVm: 'idle' | 'preparing' | 'installing' | 'starting' | 'ready' | 'failed' | 'cancelled' | 'closed'; progress: object | null };
function phase(): Phase {
  if (!selected) return { localVm: 'idle', progress: null };
  if (stopped) return { localVm: stopped, progress: null };
  if (scenario === 'vmFailed') return { localVm: 'failed', progress: null };
  if (startedAt === null) return { localVm: 'ready', progress: null };
  const s = (now() - startedAt) / 1000;
  const download = downloads ? timing.download : 0;
  if (downloadFails && !reopened && s >= timing.verify + download / 2) return { localVm: 'failed', progress: null };
  const ms = (value: number) => Math.max(0, Math.round(value * 1000 / speed));
  if (!reopened) {
    if (s < timing.verify) return { localVm: s < 1 ? 'preparing' : 'installing', progress: { phase: 'verifying', bytes: null, totalBytes: null, elapsedMs: ms(s), remainingMs: null } };
    const fetched = s - timing.verify;
    if (fetched < download) return { localVm: 'preparing', progress: { phase: 'downloading', bytes: Math.round(downloadBytes * fetched / download), totalBytes: downloadBytes, elapsedMs: ms(fetched), remainingMs: ms(download - fetched) } };
    const copied = fetched - download;
    if (copied < timing.copy) return { localVm: 'installing', progress: { phase: 'materializing', bytes: Math.round(imageBytes * copied / timing.copy), totalBytes: imageBytes, elapsedMs: ms(copied), remainingMs: ms(timing.copy - copied) } };
  }
  const booting = s - (reopened ? 0 : timing.verify + download + timing.copy);
  if (booting < (reopened ? timing.reopen : timing.start)) return { localVm: 'starting', progress: { phase: 'starting', bytes: null, totalBytes: null, elapsedMs: ms(booting), remainingMs: null } };
  startedAt = null; reopened = false;
  return { localVm: 'ready', progress: null };
}
const ready = () => !noWorkspace && phase().localVm === 'ready';

function status() {
  const p = phase();
  return {
    selected, localVm: p.localVm, localVmError: null, model: p.localVm === 'ready' ? 'available' : 'locked', modelSupported: true,
    workspaceProgress: p.progress, ...freshReport(),
    ...(p.localVm === 'failed' ? downloadFails
      ? { localVmError: 'Downloading the workspace failed: connection reset', workspaceFailure: { operation: 'download', cause: 'network', codes: [] } }
      : { preflightFailure: 'virtualizationDisabled' } : {}),
  };
}

// A run captures the files it started from, as native does, so an edit afterwards makes its result an earlier one.
type Run = { documentId: string; startedAt: number; attemptId: string | null; count: number; source: { agent: string; tests: string } | null; cancelledAt: number | null };
let run: Run | null = null;
let runCount = 0;
const runModel = 'gpt-5.6-terra';
// jobBusy: the example's test started just before, so the saved job waits for the workspace and then starts.
if (scenario === 'jobBusy') run = { documentId: SAMPLE_DOCUMENT_ID, startedAt: now(), attemptId: null, count: ++runCount, source: source(docs.get(SAMPLE_DOCUMENT_ID)!), cancelledAt: null };
// A saved job's run (job_run_start): drafted, run, then reviewed, a few seconds each, under its own id. Native reports
// the job's result only in `job`; its stage reports grade the drafter's check and the reviewer's format, so they never appear.
// jobPartly and jobNotDone end with those reviews; jobUnknown keeps the answer but can't review it, as native's review error.
type Job = { startedAt: number; cancelledAt: number | null; count: number; prompt: string };
const jobs = new Map<string, Job>();
const keptChecks = new Map<string, { result: Observation; report: NonNullable<RunSnapshot['report']> }>();
let jobCount = 0;
const jobStageEnds = [['draft', 3], ['run', 8], ['review', 11]] as const;
const jobPrompt = (prompt: unknown) => typeof prompt === 'string' && prompt.length > 0 && prompt === prompt.trim() && new TextEncoder().encode(prompt).length <= 8 * 1024 && [...prompt].every(c => c === '\n' || c === '\t' || !(c.charCodeAt(0) < 32 || c.charCodeAt(0) >= 127 && c.charCodeAt(0) < 160));
function jobWork(prompt: string): { instructions: string; answer: string; review: JobReview | null } {
  // jobQuestion: the reviewer passes a reply that asks for what the job left out. Bridge has no signal for that today.
  if (scenario === 'jobQuestion') return { instructions: 'Compare the two approaches the person names and recommend one.', answer: 'Which two approaches would you like me to compare? Tell me what they are and what you are choosing between, and I will compare them.', review: { verdict: 'done', summary: 'The job names no approaches, so the answer rightly asks which two to compare.', gaps: [] } };
  if (/title/i.test(prompt)) return { instructions: 'Fetch the page and reply with its title only.', answer: 'The title is Example Domain.', review: { verdict: 'done', summary: 'It gives the page’s title.', gaps: [] } };
  const bullets = ['- MUST: RFC 2119 says the requirement is absolute; an implementation that skips it does not conform.', '- SHOULD: there may be valid reasons to do otherwise, but only after weighing the full implications.', '- MAY: the item is truly optional; one implementation can include it and another leave it out.'];
  const instructions = 'Fetch https://www.rfc-editor.org/rfc/rfc2119.txt and explain, in three short bullet points, when a specification says MUST, SHOULD and MAY, using only what the page says.';
  if (scenario === 'jobPartly') return { instructions, answer: bullets.slice(0, 2).join('\n'), review: { verdict: 'partly', summary: 'It explains MUST and SHOULD, but not MAY.', gaps: ['When a specification says MAY.'] } };
  if (scenario === 'jobNotDone') return { instructions, answer: 'RFC 2119 is a document about keywords.', review: { verdict: 'notDone', summary: 'It names the document instead of explaining the three keywords.', gaps: ['When a specification says MUST, SHOULD and MAY.', 'Three bullet points.'] } };
  return { instructions, answer: bullets.join('\n'), review: scenario === 'jobUnknown' ? null : { verdict: 'done', summary: 'It summarizes the page in three bullet points.', gaps: [] } };
}
// The example's test running on this computer holds the workspace, as native names it in a job's snapshot.
function testHolding() {
  if (!run || run.cancelledAt !== null || (now() - run.startedAt) / 1000 >= runSeconds) return null;
  return { documentId: run.documentId, name: docs.get(run.documentId)?.name ?? 'agent' };
}
function runningJob() {
  for (const [id, job] of jobs) if (job.cancelledAt === null && (now() - job.startedAt) / 1000 < jobStageEnds[2][1]) return id;
  return null;
}
function jobAgent(role: string, count: number) {
  return { kind: 'Agent' as const, name: `bridge-${role}-${count}`, uid: uuid(`${role}-agent${count}`) };
}
function jobSnapshot(documentId: string, job: Job) {
  const elapsed = ((job.cancelledAt ?? now()) - job.startedAt) / 1000;
  const [stage] = jobStageEnds.find(([, end]) => elapsed < end) ?? jobStageEnds[2];
  const running = job.cancelledAt === null && elapsed < jobStageEnds[2][1];
  const drafted = stage !== 'draft';
  const answered = stage === 'review';
  const work = jobWork(job.prompt);
  const reviewed = answered && !running && job.cancelledAt === null ? work.review : null;
  const keepToken = reviewed?.verdict === 'done' ? uuid(`job-result-${documentId}-${job.count}`) : null;
  const keptDocumentId = keepToken && docs.has(documentId) ? documentId : null;
  const unreviewable = answered && !running && job.cancelledAt === null && !work.review;
  const role = stage === 'draft' ? 'job-drafter' : stage === 'run' ? 'job' : 'job-reviewer';
  const holder = running ? null : testHolding();
  // Native times are Unix milliseconds; the preview clock runs at speed, so convert back to wall time.
  const wall = (at: number) => Math.round(at / speed);
  const ended = job.cancelledAt ?? job.startedAt + jobStageEnds[2][1] * 1000;
  return {
    documentId, attemptId: null, source: null, modelConnected, model: runModel, vendor: 'openai', pending: null, error: unreviewable ? 'review' : null, report: null,
    busy: running ? { documentId, name: 'Your job' } : holder,
    state: running ? 'running' : 'complete', stage: running ? 'observe' : 'done', canRun: !running && !holder && !docs.has(documentId) && ready() && modelConnected,
    // As native, every snapshot says where cancellation stands.
    canCancel: running, canRetryCancellation: false, canCheckCancellation: false, cancellation: job.cancelledAt !== null ? 'cancelled' : 'none',
    acknowledged: [jobAgent(role, job.count), { kind: 'Task', name: `bridge-${role}-${job.count}-1`, uid: uuid(`${role}-task${job.count}`) }],
    job: {
      stage, instructions: drafted ? work.instructions : null, tools: drafted ? ['web_fetch'] : [],
      answer: answered ? work.answer : null, used: answered ? ['web_fetch'] : [],
      review: reviewed,
      startedAt: wall(job.startedAt), finishedAt: running ? null : wall(ended),
      keepToken, keptDocumentId,
    },
  } satisfies RunSnapshot;
}
function startJob(args?: Record<string, unknown>) {
  // The same refusals as native: the AI first, then a job's id never names an agent.
  if (!(ready() && modelConnected)) throw 'Connect the AI before running the job.';
  const id = typeof args?.id === 'string' ? args.id : '';
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id) || /^[0-]+$/.test(id) || docs.has(id) || id === SAMPLE_DOCUMENT_ID || id === NAVIGATOR_ID || !jobPrompt(args?.prompt)) throw 'The job is invalid.';
  // Only the saved first job runs, by its own id and exact text, as native checks.
  if (!firstJob || firstJob.id !== id || firstJob.prompt !== args?.prompt) throw 'The job is invalid.';
  const running = jobs.get(id);
  if (running && jobSnapshot(id, running).state === 'running') return jobSnapshot(id, running);
  // While a test holds the workspace the job isn't admitted: native answers with the job's status, not a new run.
  if (testHolding()) return runSnapshot(id);
  const job = { startedAt: now(), cancelledAt: null, count: ++jobCount, prompt: firstJob.prompt };
  jobs.set(id, job);
  return jobSnapshot(id, job);
}

function runSnapshot(documentId: string): RunSnapshot {
  const job = jobs.get(documentId);
  const doc = docs.get(documentId);
  const kept = keptChecks.get(documentId);
  if (kept) {
    const jobHolding = runningJob();
    const busy = jobHolding ? { documentId: jobHolding, name: 'Your job' } : testHolding();
    return {
      documentId, busy, modelConnected, model: runModel, vendor: 'openai',
      source: kept.result.source, report: kept.report, pending: null, error: null, attemptId: null,
      state: 'complete', stage: 'done', canRun: !busy && ready() && modelConnected,
      canCancel: false, canRetryCancellation: false, canCheckCancellation: false,
      cancellation: 'none', acknowledged: [],
    };
  }
  if (job && !doc) return jobSnapshot(documentId, job);
  // A running job holds the workspace under its fixed name; a job not yet run waits on the example's test.
  const jobHolding = runningJob();
  const holder = jobHolding ? { documentId: jobHolding, name: 'Your job' } : doc ? null : testHolding();
  const canRun = ready() && modelConnected && !holder;
  const base = { documentId, busy: holder, modelConnected, source: doc ? source(doc) : null, pending: null, error: null };
  if (!run || run.documentId !== documentId) return { ...base, attemptId: null, state: 'idle', stage: null, canRun, report: null, acknowledged: [] };
  const elapsed = ((run.cancelledAt ?? now()) - run.startedAt) / 1000;
  const acknowledged: RunSnapshot['acknowledged'] = [{ kind: 'Agent', name: doc?.name ?? 'agent', uid: uuid(`agent${run.count}`) }, { kind: 'Task', name: `${doc?.name ?? 'agent'}-test-${run.count}`, uid: uuid(`task${run.count}`) }];
  const captured = { ...base, source: run.source, model: runModel, attemptId: run.attemptId, acknowledged };
  if (run.cancelledAt !== null) return { ...captured, state: 'complete', stage: 'done', canRun, cancellation: 'cancelled', report: { verdict: 'cancelled', cases: [{
    id: 'published-checksum', title: 'Copies the checksum from the page', phase: 'Cancelled', question: kubectlQuestion, answer: null, completedTools: [], assertions: [], verdict: 'cancelled',
  }] } };
  if (elapsed < runSeconds) return { ...captured, busy: { documentId, name: doc?.name ?? 'agent' }, state: 'running', stage: 'observe', canRun: false, canCancel: true, report: null };
  // firstTestUnknown: the run ends without a result Bridge can confirm, reported as the model being unreachable.
  if (scenario === 'firstTestUnknown' && run.count === 1) return { ...captured, state: 'unknown', stage: 'done', canRun, report: null, error: 'model' };
  const pass = scenario !== 'runFails' && scenario !== 'sendLocalFailed' && scenario !== 'firstTestFails';
  const checksum = 'cf699c56340dc775230fde4ef84237d27563ea6ef52164c7d078072b586c3918';
  return { ...captured, state: 'complete', stage: 'done', canRun, report: { verdict: pass ? 'passed' : 'failed', cases: [{
    id: 'published-checksum', title: 'Copies the checksum from the page', phase: 'Succeeded',
    question: kubectlQuestion,
    answer: pass ? `The page publishes this SHA-256 checksum:\n\n${checksum}` : "I couldn't fetch that page, so I can't tell you the checksum.",
    completedTools: pass ? ['web_fetch'] : [],
    assertions: [
      { id: 'checksum-from-page', kind: 'contains', expected: checksum, verdict: pass ? 'passed' : 'failed' },
      { id: 'fetched-page', kind: 'toolCalled', expected: 'web_fetch', verdict: pass ? 'passed' : 'failed' },
    ],
    verdict: pass ? 'passed' : 'failed',
  }] } };
}

// One scripted task per conversation, as Try a task uses it: New, then Send. Phases advance with time; web-reader
// fetches the page it was given. Stop deletes the task, as the native path does, and leaves its phase as last seen.
type Turn = { message: string; answer: string | null; phase: string; tools: { name: string; callId: string; phase: string }[]; contextRetained: boolean; terminationUnconfirmed: boolean; stopUnconfirmed: boolean; sentAt: number; startedAt: number; finishedAt: number | null; stopped: boolean; hold?: boolean };
// One conversation per source and place, as native keeps them: switching never shows or continues another place's.
type Chat = { versions: Turn[][]; fresh: boolean };
// A cluster whose access this run confirmed, so Try a task and the Navigator can run on it.
let clusterConfirmed = scenario === 'clusterReady';
const chats = new Map<string, Chat>();
// Every send that reaches a conversation is counted, refused or not, as native counts them.
const attempts = new Map<string, number>();
// '' is this computer; a cluster is its target and AI connection ids, as the app passes them.
const placeOf = (args?: Record<string, unknown>) => typeof args?.targetId === 'string' && typeof args?.providerId === 'string' ? `${args.targetId}/${args.providerId}` : '';
const chatKey = (id: string, place: string) => `${id}|${place}`;
const chatPhases = [[0.1, 'Pending'], [0.3, 'Scheduled'], [0.5, 'Running'], [0.85, 'Finalizing']] as const;
// The workspace admits one conversation turn at a time, Navigator or Try a task, as native authoring does. A cluster's
// conversations don't hold the workspace.
const working = (turn: Turn) => turn.answer === null && !turn.stopped && turn.phase !== 'Failed' && (turn.hold || (now() - turn.sentAt) / 1000 / chatSeconds < 1);
const anyWorking = () => [...chats].some(([key, chat]) => key.endsWith('|') && chat.versions.flat().some(working));
function chatSnapshot(documentId: string, place = '') {
  const chat = chats.get(chatKey(documentId, place)) ?? { versions: [], fresh: true };
  const turns = chat.versions.flat();
  const navigator = documentId === NAVIGATOR_ID;
  for (const turn of turns) {
    if (turn.answer !== null || turn.stopped || turn.phase === 'Failed') continue;
    const progress = turn.hold ? 0.6 : (now() - turn.sentAt) / 1000 / chatSeconds;
    // web-reader fetches the page a task names, by URL or by host ("dl.k8s.io").
    const fetches = docs.get(documentId)?.name === 'web-reader' && /https?:\/\/|\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b/i.test(turn.message);
    if (navigator) {
      if (progress < 1) { turn.phase = [...chatPhases].reverse().find(([at]) => progress >= at)?.[1] ?? ''; continue; }
      const failed = scenario === 'navReplyFailed';
      turn.phase = failed ? 'Failed' : 'Succeeded'; turn.finishedAt = turn.startedAt + Math.round(chatSeconds * 1000 / speed);
      turn.answer = failed ? null : navigatorReply(turn.message); turn.contextRetained = !failed;
      continue;
    }
    if (progress >= 1) {
      const failed = scenario === 'runFails' || scenario === 'navTaskFails';
      turn.phase = failed ? 'Failed' : 'Succeeded'; turn.finishedAt = turn.startedAt + Math.round(chatSeconds * 1000 / speed);
      turn.answer = failed ? scenario === 'navTaskFails' ? 'The page could not be fetched, so I stopped without answering.' : "I couldn't fetch that page, so I can't answer from it." : reply(documentId, turn.message);
      turn.contextRetained = true;
      if (fetches) turn.tools = [{ name: 'web_fetch', callId: 'preview-call', phase: 'ToolCallStarted' }, { name: 'web_fetch', callId: 'preview-call', phase: failed ? 'ToolCallFailed' : 'ToolCallCompleted' }];
    } else {
      turn.phase = [...chatPhases].reverse().find(([at]) => progress >= at)?.[1] ?? '';
      if (fetches && progress >= 0.5) turn.tools = [{ name: 'web_fetch', callId: 'preview-call', phase: 'ToolCallStarted' }];
    }
  }
  const busy = turns.some(working);
  const canSend = place ? clusterConfirmed && !busy : ready() && modelConnected && !anyWorking();
  return {
    documentId, state: busy ? 'working' : 'ready', busy, canSend, error: null, denied: null, keptOnCluster: false, readOnly: false, attempts: attempts.get(chatKey(documentId, place)) ?? 0,
    versions: chat.versions.map(version => ({ turns: version.map(turn => ({ message: turn.message, answer: turn.answer, phase: turn.phase, tools: turn.tools, contextRetained: turn.contextRetained, terminationUnconfirmed: turn.terminationUnconfirmed, stopUnconfirmed: turn.stopUnconfirmed, startedAt: turn.startedAt, finishedAt: turn.finishedAt })) })),
  };
}
function reply(documentId: string, message: string) {
  const doc = docs.get(documentId);
  if (doc?.name === 'web-reader' && /checksum|sha-?256/i.test(message)) return pageChecksum;
  if (doc?.name === 'web-reader') {
    const url = /https?:\/\/\S+/.exec(message)?.[0]?.replace(/[.,)]+$/, '');
    return url ? `I read ${url}.\n\n- It is a placeholder page kept for documentation examples.\n- It has one heading and one paragraph.\n- It links to an explanation of why the domain is reserved.`
      : 'Give me a link and I will read the page and tell you what it says.';
  }
  return `This preview answers with scripted text. In the desktop app, ${doc?.name ?? 'your agent'} answers with the AI in your workspace.`;
}

// The Navigator's scripted answers: a reply per kind of question, each with at most one card, as the real one is
// instructed to write them (home/navigator/instructions.md).
const card = (value: object) => '\n\n```navigator-card\n' + JSON.stringify(value) + '\n```';
const kubectlQuestion = 'What SHA-256 checksum does https://dl.k8s.io/release/v1.35.0/bin/darwin/arm64/kubectl.sha256 publish for kubectl v1.35.0 on Apple silicon Macs?';
const explainQuestion = 'I’m new to Orka. What is a Task, and how is it different from an agent?';
const agentQuestion = 'I need an agent that summarises new issues in my repo.';
function navigatorReply(message: string) {
  if (/checksum|sha-?256|https?:\/\//i.test(message)) return 'That needs the live page, so I shouldn’t answer from memory. Your agent web-reader is set up for exactly this.'
    + card({ kind: 'task', agent: 'web-reader', task: message });
  if (/just answer here/i.test(message)) return 'I can’t read web pages myself, so I can’t answer that from here. Ask web-reader with a task when you want the page’s exact value.';
  if (/new to orka|what is a task|explain/i.test(message)) return 'An agent is something you set up; a task is something you ask it to do. You don’t chat with an agent. You hand it a task, it runs, and you read the result.'
    + card({ kind: 'explain', title: 'How it fits together', rows: [
      { term: 'Agent', text: 'What does the work: instructions, tools and tests. You set it up once.' },
      { term: 'Task', text: 'One piece of work handed to an agent. It runs somewhere isolated and leaves a record.' },
      { term: 'Session', text: 'A conversation an agent keeps across tasks.' },
      { term: 'Cluster', text: 'Where tasks run: this computer, or your team’s Kubernetes cluster.' },
    ], actions: [{ label: 'Create my first task', ask: 'Help me create my first task.' }, { label: 'Show me my agents', open: 'Overview' }] })
    + '\n\nSources: orka:getting-started.md#mental-model, bridge:docs/glossary.md';
  if (/agent that|set up an agent|new agent|summari/i.test(message)) return 'An agent is a file with instructions, tools and tests. Here is a first draft; you can change every line in Designer afterwards.'
    + card({ kind: 'agent', name: 'issue-summary', description: 'Summarises new issues in a repo', instructions: 'You summarise new issues in the repo named in the task.\nRead each issue before you write about it.\nGive one line per issue: what is asked, and what is missing.', tools: ['web_fetch'] });
  if (/pull request|repo|monitor/i.test(message)) return 'That’s a repository monitor: Orka checks the repo on a schedule and hands each new pull request to a reviewer agent as a task. Bridge can’t set one up yet; today it is created on the cluster with a RepositoryMonitor resource.'
    + '\n\nSources: orka:guides/repository-monitors.md';
  if (/charter|ask before/i.test(message)) return 'A charter would state hard rules for a namespace once, such as every write needing a person. Charters aren’t part of Orka yet, so Bridge can’t write one. Today a task can ask a person first with the `request_approval` tool.';
  if (/task/i.test(message)) return 'Tell me what you want done, with any link or value it needs. Your saved agent web-reader answers from a web page you name.';
  return 'This preview answers with scripted text. In the desktop app, the Navigator answers with the AI in your workspace.';
}
const seeded = (message: string, answer: string | null, extra: Partial<Turn> = {}): Turn => ({ message, answer, phase: answer === null ? '' : 'Succeeded', tools: [], contextRetained: answer !== null,
  terminationUnconfirmed: false, stopUnconfirmed: false, sentAt: now() - 60_000 * speed, startedAt: Date.now() - 60_000, finishedAt: answer === null ? null : Date.now() - 57_000, stopped: false, ...extra });
const navSeed: Partial<Record<Scenario, Turn[]>> = {
  navThinking: [seeded(kubectlQuestion, null, { hold: true, sentAt: now(), startedAt: Date.now() })],
  navReplyFailed: [seeded(kubectlQuestion, null, { phase: 'Failed', finishedAt: Date.now() - 30_000 })],
  navExplain: [seeded(explainQuestion, navigatorReply(explainQuestion))],
  navTask: [seeded(kubectlQuestion, navigatorReply(kubectlQuestion))],
  navTaskFails: [seeded(kubectlQuestion, navigatorReply(kubectlQuestion))],
  navAgent: [seeded(agentQuestion, navigatorReply(agentQuestion))],
};
const navTurns = navSeed[scenario];
if (navTurns) chats.set(chatKey(NAVIGATOR_ID, ''), { versions: [navTurns], fresh: false });
// navTooOld: the workspace on this computer predates the Navigator, so native sends it nothing.
const tooOld = scenario === 'navTooOld';
function navigatorSnapshot(args?: Record<string, unknown>) {
  const place = placeOf(args);
  const thought = chats.get(chatKey(NAVIGATOR_ID, place))?.versions.some(version => version.length);
  return { chat: chatSnapshot(NAVIGATOR_ID, place), thinksWith: place ? thought ? { kind: 'cluster', model: 'gpt-5.6-terra' } : null : modelConnected ? { kind: 'copilot', model: connectedModel ?? 'gpt-5.6-terra' } : null,
    workspaceTooOld: tooOld && !place };
}
function chatNew(id: string, args?: Record<string, unknown>) {
  const place = placeOf(args);
  if (chatSnapshot(id, place).busy) throw 'busy';
  chats.set(chatKey(id, place), { versions: chats.get(chatKey(id, place))?.versions ?? [], fresh: true });
}
function chatStop(id: string, args?: Record<string, unknown>) {
  for (const turn of chats.get(chatKey(id, placeOf(args)))?.versions.flat() ?? []) if (turn.answer === null && turn.phase !== 'Failed') { turn.stopped = true; turn.hold = false; turn.terminationUnconfirmed = true; }
}
// A send names a cluster by its target and AI connection ids, as the app passes them; none means this computer.
function chatSend(id: string, message: string, args?: Record<string, unknown>) {
  const place = placeOf(args);
  attempts.set(chatKey(id, place), (attempts.get(chatKey(id, place)) ?? 0) + 1);
  if (place && !clusterConfirmed) throw 'clusterUnavailable';
  if (!place && id === NAVIGATOR_ID && tooOld) throw 'workspaceOutdated';
  if (!place && !(ready() && modelConnected)) throw 'busy';
  if (!chatSnapshot(id, place).canSend) throw 'busy';
  const key = chatKey(id, place);
  const chat = chats.get(key) ?? { versions: [], fresh: true };
  if (chat.fresh || !chat.versions.length) chat.versions.push([]);
  chat.fresh = false;
  chat.versions.at(-1)!.push({ message, answer: null, phase: '', tools: [], contextRetained: false, terminationUnconfirmed: false, stopUnconfirmed: false, sentAt: now(), startedAt: Date.now(), finishedAt: null, stopped: false, hold: scenario === 'navThinking' });
  chats.set(key, chat);
}

function localObservation(documentId: string, source: Observation['source'], agent: { name: string; uid: string }, observedAt: number, report: NonNullable<RunSnapshot['report']>): Observation {
  return {
    installation, documentId, source, namespace: 'bridge-runs', agentName: agent.name, agentUid: agent.uid,
    observedAt, state: 'complete',
    report: { verdict: report.verdict, passed: report.cases.filter(c => c.verdict === 'passed').length, total: report.cases.length },
  };
}
// The last finished local run, recorded for Overview the way native local-results does.
function localResult(documentId: string) {
  const kept = keptChecks.get(documentId);
  if (kept) return kept.result;
  if (!run || run.documentId !== documentId) return null;
  const snapshot = runSnapshot(documentId);
  if (snapshot.state !== 'complete' || !snapshot.report || !run.source) return null;
  const finished = run.cancelledAt ?? run.startedAt + runSeconds * 1000;
  // Native times are Unix milliseconds; the preview clock runs at speed, so convert back to wall time.
  return localObservation(documentId, run.source, snapshot.acknowledged[0], Math.round(finished / speed), snapshot.report);
}
function savedFiles() {
  return {
    state: 'complete', runActive: !!run && run.cancelledAt === null && (now() - run.startedAt) / 1000 < runSeconds, historyState: 'complete', runAgents: [],
    files: scenario === 'overviewEmpty' ? [] : [...docs].map(([documentId, doc]) => {
      const description = /^description: (.+)$/m.exec(doc.agent)?.[1]?.replace(/^"|"$/g, '') || null;
      const model = /^model: (.+)$/m.exec(doc.agent)?.[1] ?? 'gpt-5.6-terra';
      return { documentId, name: doc.name, state: 'readable', source: source(doc), summary: { name: doc.name, description, model, tools: doc.name === 'web-reader' ? ['web_fetch'] : [] }, reason: null, localResult: localResult(documentId) };
    }),
  };
}

const wait = (seconds: number) => new Promise(resolve => setTimeout(resolve, seconds * 1000 / speed));
function pair(documentId: string) {
  const doc = docs.get(documentId);
  if (!doc) throw 'Your agent folder could not be opened.';
  return { documentId, name: doc.name, agent: doc.agent, tests: doc.tests, source: source(doc), path: `C:\\Users\\you\\Orka\\agents\\${doc.name}\\${doc.name}.agent.md`, storage: 'bridge' };
}
const documentId = (args?: Record<string, unknown>) => typeof args?.documentId === 'string' ? args.documentId : SAMPLE_DOCUMENT_ID;
const upgradeNone = { state: 'none', transaction: null, createdAt: null, sourceReleases: [], targetRelease: null, retainedAllocatedBytes: null, additionalBytes: null, credential: 'absent', busy: false, error: null, repeated: false, canReplace: false, canRestore: false, canCancel: false };

// clusterReady: one remembered cluster, team-dev, whose access this run already confirmed, so the
// switcher can select it without reconnecting.
function clusterReply(command: string, args?: Record<string, unknown>): unknown {
  const key = 'team-dev';
  // Native observation times are Unix milliseconds.
  const place = { key, context: 'team-dev', service: 'control/orka', namespace: 'agents', stale: false, observedAt: Date.now(), checkedAt: Date.now(), agents: [] };
  const target = { id: uuid('team-dev-target'), context_id: uuid('team-dev-context'), context_name: 'team-dev', service_name: 'orka', service_namespace: 'control', watched_namespace: 'agents', image: 'ghcr.io/orka-agents/orka:preview' };
  const provider = { id: uuid('team-dev-provider'), name: 'team-model', ready: true };
  switch (command) {
    case 'cluster_places': return { places: [place], selectedKey: key, persistenceState: 'complete', accessLost: false };
    case 'overview_places': return { places: [place], historyState: 'complete', unobserved: [] };
    case 'cluster_select': if (args?.key !== key) throw { check: 'configuration', result: 'unknown' }; return { target, providers: [provider] };
    case 'cluster_catalog': return { defaultModel: null, models: { state: 'ready', items: [{ id: 'gpt-5.6-terra' }] }, tools: { state: 'ready', items: [{ kind: 'builtin', name: 'web_fetch', description: 'Fetch a web page and return its text.' }] } };
    case 'send_preflight': {
      const id = documentId(args);
      const doc = docs.get(id);
      return { documentId: id, targetId: target.id, providerId: provider.id, source: doc ? source(doc) : null, model: 'gpt-5.6-terra', canSend: false,
        rows: [{ label: 'Destination', status: 'allowed', message: 'team-dev is connected' }, { label: 'Send', status: 'cannotCheck', message: 'The preview does not send agents' }] };
    }
  }
}

// Scenarios that open in states the ordinary walk can't reach. Replies come from ./fixtures; a command
// a scenario doesn't own falls through to the ordinary script in handle().
const unscripted = Symbol('unscripted');
const added = !['fresh', 'ready', 'connected', 'restart', 'ghMissing', 'ghSignedOut', 'runFails', 'vmFailed', 'clusterReady', 'clusterContexts', 'wsStarting', 'wsReadyNoAi', 'wsReinstall', 'firstDownloadFails', 'firstCached', 'firstTestFails', 'firstTestStale', 'firstTestUnknown', 'jobSaved', 'jobReady', 'jobPartly', 'jobNotDone', 'jobUnknown', 'jobBusy', 'jobQuestion', 'jobUnreadable'].includes(scenario);
const upgradeScenario = scenario === 'wsUpdate' || scenario === 'wsRestore' || scenario === 'wsRecovery';
const sendScenario = ['sendBlocked', 'sendRunning', 'sendFailed', 'sendPassed', 'sendLocalFailed'].includes(scenario);
const remoteScenario = sendScenario || scenario === 'clusterDenied' || scenario === 'clusterUnreachable';
let failed: FailureScenario | null = Object.hasOwn(workspaceFailures, scenario) ? scenario as FailureScenario : scenario === 'freshInterrupted' || scenario === 'freshConflict' ? 'freshUnfinished' : null;
let replaced = scenario === 'wsRestore' || scenario === 'wsRecovery';
let credential: Credential = scenario === 'wsUpdate' ? 'eligible' : 'absent';
let upgrade = upgradeScenario ? upgradeStatus(scenario === 'wsUpdate' ? 'eligible' : scenario === 'wsRestore' ? 'sourceRetained' : 'incomplete', uuid('upgrade'), credential) : null;
let mismatch = scenario === 'aiMismatch';
let clusterKnown = true;
let clusterChecked = false;
let sent = false;
let remoteSend: { id: string; documentId: string; startedAt: number; count: number; created: boolean; cancelled: boolean } | null = null;
let sendCount = 0;
if (scenario === 'wsStopped') stopped = 'cancelled';
if (sendScenario || scenario === 'testIncomplete' || scenario === 'runStale') modelConnected = true;
// runStale: a finished run on files that have changed since, so its result is an earlier one.
if (scenario === 'runStale') {
  const earlier = { agent: digest(`${agentSource}\nAn earlier edit.`), tests: digest(testSource) };
  run = { documentId: SAMPLE_DOCUMENT_ID, startedAt: now() - (runSeconds + 300) * 1000, attemptId: null, count: ++runCount, source: earlier, cancelledAt: null };
}
const draftDocument = uuid('doc-my-agent');
if (scenario === 'testIncomplete') {
  docs.set(draftDocument, { name: 'my-agent', ...createdSeed('my-agent') });
  selectedDocument = draftDocument;
}
const clusterTarget = failingClusterTarget(uuid);
const clusterProvider = failingClusterProvider(uuid);
const sendAgent = { name: `bridge-run-${digest('send-agent').slice(0, 32)}`, uid: uuid('send-agent') };
// A settled Send is recorded against its file, as native history does, so Overview shows the cluster under that agent.
function sendRecord(namespace: string) {
  const s = remoteSend; const doc = s && docs.get(s.documentId);
  if (!s || !doc || s.cancelled || scenario === 'sendRunning' || (now() - s.startedAt) / 1000 < runSeconds) return null;
  const report = sendReport(false); const passed = report.cases.filter(c => c.verdict === 'passed').length;
  return {
    id: s.id, source: source(doc), targetDisplay: clusterTarget.context_name, provider: clusterProvider.name, plannedAgentName: sendAgent.name, agentUid: sendAgent.uid,
    targetUids: { serviceNamespace: clusterTarget.service_namespace, serviceUid: uuid('cluster-service'), deploymentNamespace: clusterTarget.service_namespace, deploymentUid: uuid('cluster-deployment'), watchedNamespace: namespace },
    verdict: report.verdict, time: Math.floor(Date.now() / 1000), documentId: s.documentId, detailState: 'saved', report: { verdict: report.verdict, passed, total: report.cases.length },
  };
}
function clusterPlace() {
  const place = failingClusterPlace(uuid, clusterChecked);
  return sent ? { ...place, agents: [{ ...sendAgent, namespace: place.namespace, agentType: 'ai', model: 'gpt-5.6-terra', tools: ['web_fetch'], record: sendRecord(place.namespace) }] } : place;
}
function failedStatus(name: FailureScenario) {
  const { localVmError, workspaceFailure } = workspaceFailures[name];
  return { selected: 'localVm', localVm: 'failed', localVmError, model: 'locked', modelSupported: true, workspaceFailure, ...(replaced ? { workspaceReplaced: true } : {}), ...freshReport() };
}
// Start a fresh workspace, as native reports it in the setup snapshot. aiStuck: the workspace refuses to remove the
// previous AI connection until it is replaced. The old workspace waits in a Bridge-owned folder until it is deleted.
const retiredFolder = (transaction: string) => `C:\\Users\\you\\AppData\\Local\\ai.orka.bridge\\discarded-${transaction}`;
let freshWorkspace: Record<string, unknown> | null = scenario === 'freshInterrupted' ? { state: 'interrupted', transaction: uuid('fresh-interrupted') }
  : scenario === 'freshConflict' ? { state: 'conflict', found: ['C:\\Users\\you\\AppData\\Local\\ai.orka.bridge\\local-vm-v1', retiredFolder(uuid('fresh-conflict'))] } : null;
let cleanupRefused = scenario === 'aiStuck' || scenario === 'freshBlocked' || scenario === 'aiUnknown';
const refusal = () => scenario === 'aiUnknown' ? reconnectUnknown : reconnectRefused;
// Native's plan: whether the action can start, and whether first install reuses the cached download.
// A new computer has nothing downloaded yet; elsewhere first install reuses the download already here.
const freshPlan = () => ({ ...(scenario === 'freshBlocked' ? { blocked: 'updateHistory' } : {}), image: scenario === 'freshDownload' ? { kind: 'download', bytes: 1_967_572_914 } : fresh && !selected && scenario !== 'firstCached' ? { kind: 'download' } : { kind: 'cached' } });
function freshReport() { return { workspaceFreshPlan: freshPlan(), ...(freshWorkspace ? { workspaceFresh: freshWorkspace } : {}) }; }
let freshCount = 0;
async function freshStart() {
  if (freshWorkspace?.state === 'replacing' || startedAt !== null) return { state: 'refused', reason: 'busy', restarted: false };
  if (freshWorkspace?.state === 'conflict') return freshWorkspace;
  freshWorkspace = { state: 'replacing' };
  await wait(2);
  if (scenario === 'freshStopUnconfirmed') {
    failed = 'stopUnconfirmed';
    freshWorkspace = { state: 'refused', reason: 'stopUnconfirmed', restarted: false };
    return freshWorkspace;
  }
  // First install from the cached download: a new workspace, nothing saved for the AI.
  const transaction = uuid(`fresh-${++freshCount}`);
  failed = null; stopped = null; selected = 'localVm'; startedAt = now(); reopened = false;
  modelConnected = false; connectedModel = null; mismatch = false; cleanupRefused = false;
  const current = { state: 'replaced', transaction, ai: 'removed', reclaimable: [retiredFolder(transaction)], cleaning: true };
  freshWorkspace = current;
  void wait(3).then(() => { if (freshWorkspace === current) freshWorkspace = { ...current, cleaning: false, reclaimable: scenario === 'freshReclaimable' ? current.reclaimable : [] }; });
  return freshWorkspace;
}
const modelOf = (doc: Doc) => (/^model: (.+)$/m.exec(doc.agent)?.[1] ?? 'gpt-5.6-terra').replace(/^"|"$/g, '');
const toolsOf = (doc: Doc) => doc.name === 'web-reader' ? ['web_fetch'] : [];
function sendReport(cancelled: boolean) {
  const base = { id: 'published-checksum', title: 'Copies the checksum from the page', question: kubectlQuestion };
  if (cancelled) return { verdict: 'cancelled', cases: [{ ...base, phase: 'Cancelled', answer: null, completedTools: [], assertions: [], verdict: 'cancelled' }] };
  if (scenario === 'sendPassed') {
    const checksum = 'cf699c56340dc775230fde4ef84237d27563ea6ef52164c7d078072b586c3918';
    return { verdict: 'passed', cases: [{
      ...base, phase: 'Succeeded', answer: `The page publishes this SHA-256 checksum:\n\n${checksum}`, completedTools: ['web_fetch'],
      assertions: [{ id: 'checksum-from-page', kind: 'contains', expected: checksum, verdict: 'passed' }, { id: 'fetched-page', kind: 'toolCalled', expected: 'web_fetch', verdict: 'passed' }],
      verdict: 'passed',
    }] };
  }
  return { verdict: 'failed', cases: [{
    ...base, phase: 'Succeeded', answer: "I couldn't fetch that page, so I can't tell you the checksum.", completedTools: [],
    assertions: [
      { id: 'checksum-from-page', kind: 'contains', expected: 'cf699c56340dc775230fde4ef84237d27563ea6ef52164c7d078072b586c3918', verdict: 'failed' },
      { id: 'fetched-page', kind: 'toolCalled', expected: 'web_fetch', verdict: 'failed' },
    ],
    verdict: 'failed',
  }] };
}
function sendStatus(id: string) {
  const s = remoteSend;
  const doc = s && docs.get(s.documentId);
  if (!s || !doc) return { documentId: id, view: null, busy: null };
  // sendRunning stays on the cluster until cancelled, so the running state can be studied.
  const running = !s.cancelled && (scenario === 'sendRunning' || (now() - s.startedAt) / 1000 < runSeconds);
  const view = {
    documentId: s.documentId, id: s.id, targetId: clusterTarget.id, providerId: clusterProvider.id, targetName: clusterTarget.context_name,
    source: source(doc), model: modelOf(doc), agentName: sendAgent.name, state: running ? 'running' : 'complete', stage: running ? 'observe' : 'done',
    error: null, storageError: false, cancellation: s.cancelled ? 'confirmed' : null, agentAction: s.created ? 'create' : 'unchanged',
    acknowledged: [{ kind: 'Agent', ...sendAgent }, { kind: 'Task', name: `bridge-task-${digest(`send-task${s.count}`).slice(0, 32)}`, uid: uuid(`send-task${s.count}`) }],
    pending: null, report: running ? null : sendReport(s.cancelled),
  };
  return { documentId: id, view: s.documentId === id ? view : null, busy: running ? { documentId: s.documentId, name: doc.name } : null };
}

// clusterContexts: kubeconfig lists contexts whose clusters have one, two or no Orka installations, and one
// whose installation needs a ServiceAccount. A cluster used in this run is remembered, as native does.
const contexts = kubeContexts(uuid);
const targets = contextTargets(uuid, contexts);
const contextProvider = { id: uuid('contexts-provider'), name: 'team-model', ready: true };
// noWorkspaceChosen reopens with team-dev remembered from an earlier run, to connect again before use.
let usedTarget: (typeof targets)[number] | null = scenario === 'noWorkspaceChosen' ? targets[0] : null;
let rememberedAt = scenario === 'noWorkspaceChosen' ? Date.now() - 3_600_000 : null;
function usedPlace() {
  if (!usedTarget) return null;
  const { target } = usedTarget;
  return { key: `${target.context_name}/${target.service_namespace}/${target.service_name}`, context: target.context_name, service: `${target.service_namespace}/${target.service_name}`, namespace: target.watched_namespace, stale: rememberedAt !== null, observedAt: rememberedAt ?? Date.now(), checkedAt: rememberedAt ?? Date.now(), agents: [] };
}
async function contextReply(command: string, args?: Record<string, unknown>): Promise<unknown> {
  const place = usedPlace();
  switch (command) {
    case 'cluster_contexts': case 'cluster_reload': await wait(0.3); return contexts;
    case 'cluster_discover': await wait(0.8); return targets.filter(item => item.target.context_id === args?.contextId).map(item => item.target);
    case 'cluster_use': {
      await wait(0.8);
      const item = targets.find(candidate => candidate.target.id === args?.targetId);
      if (!item) throw { check: 'configuration', result: 'unknown' };
      if (item.serviceAccount && !args?.saName) return { status: 'needServiceAccount', providers: [], failure: null };
      usedTarget = item; clusterConfirmed = true; rememberedAt = null;
      return { status: 'connected', providers: [contextProvider], failure: null };
    }
    case 'cluster_reconnect':
      await wait(0.8);
      if (!place || !usedTarget || args?.key !== place.key) throw { check: 'configuration', result: 'unknown' };
      return usedTarget.target;
    case 'cluster_service_accounts': await wait(0.3); return { names: ['bridge-user', 'default', 'orka-reader'], truncated: false };
    case 'cluster_service_account_preview': await wait(0.3); return { status: 'allowed', checks: orkaPermissions.map(([resource, verb]) => ({ resource, verb, status: 'allowed' })) };
    case 'cluster_places': return { places: place ? [place] : [], selectedKey: place?.key ?? null, persistenceState: 'complete', accessLost: false };
    case 'overview_places': return { places: place ? [place] : [], historyState: 'complete', unobserved: [] };
    case 'cluster_select':
      if (!place || !usedTarget || args?.key !== place.key) throw { check: 'configuration', result: 'unknown' };
      return { target: usedTarget.target, providers: [contextProvider] };
  }
  return unscripted;
}

async function scenarioReply(command: string, args?: Record<string, unknown>): Promise<unknown> {
  if (noWorkspace) {
    switch (command) {
      case 'setup_requirements': case 'setup_preflight': return null;
      // Native keeps a choice of this computer, but nothing can start here.
      case 'setup_status': return { selected, localVm: 'notIntegrated', localVmError: null, model: 'locked', modelSupported: false };
      case 'setup_select_local': selected = 'localVm'; return { selected, localVm: 'notIntegrated', localVmError: null, model: 'locked', modelSupported: false };
      case 'setup_change_local': selected = null; return { selected, localVm: 'notIntegrated', localVmError: null, model: 'locked', modelSupported: false };
      case 'workspace_catalog': throw 'catalogUnavailable';
    }
  }
  if (scenario === 'clusterContexts' || noWorkspace) {
    const reply = await contextReply(command, args);
    if (reply !== unscripted) return reply;
  }
  switch (command) {
    case 'setup_preflight':
      // checkAtStart: as release builds, which check virtualization and memory only when the workspace starts.
      if (scenario === 'checkAtStart') return null;
      if (scenario !== 'memoryLow') break;
      return { platform: 'windows', virtualization: 'ready', memory: 'insufficient', installedMemoryBytes: 4 * GiB, requiredMemoryBytes: 6 * GiB };
    case 'setup_status':
      if (failed) return failedStatus(failed);
      if (replaced) return { ...status(), workspaceReplaced: true };
      break;
    case 'setup_select_local':
      // Restart after a stop or a failed start reopens the installed workspace.
      if (scenario !== 'wsStopped' && scenario !== 'wsCouldntStart' && scenario !== 'wsBeforeStart' && scenario !== 'wsExited') break;
      await wait(0.3);
      failed = null; stopped = null; startedAt = now(); reopened = true;
      return status();
    case 'overview_agents':
      if (!failed) break;
      return { state: 'unavailable', installation: null, agents: [], observedAt: null, observation: null, runActive: false, reason: 'stopped' };
    case 'workspace_catalog':
      if (!failed) break;
      throw 'catalogUnavailable';
    case 'workspace_upgrade_status':
      if (!upgrade) break;
      return upgrade;
    case 'workspace_upgrade_replace': case 'workspace_upgrade_retry':
      if (!upgrade) break;
      await wait(2);
      upgrade = upgradeStatus('consumed', uuid('upgrade'), credential);
      failed = null; replaced = true; startedAt = null;
      return { outcome: 'completed', status: upgrade };
    case 'workspace_upgrade_restore':
      if (!upgrade) break;
      await wait(1);
      upgrade = upgradeStatus('restored', uuid('upgrade'), credential);
      failed = 'wsRestore'; replaced = true;
      return upgrade;
    case 'workspace_upgrade_transfer': case 'workspace_upgrade_remove':
      if (!upgrade) break;
      credential = command === 'workspace_upgrade_transfer' ? 'transferred' : 'removed';
      upgrade = { ...upgrade, credential };
      return upgrade;
    case 'workspace_upgrade_cancel':
      if (!upgrade) break;
      return 'notCancellable';
    case 'setup_connect_key': {
      if (scenario === 'keyUnsupported') {
        await wait(0.3);
        if (!ready()) throw modelGuest;
        throw keyUnsupported(args?.vendor === 'anthropic' ? 'anthropic' : 'openai');
      }
      if (scenario !== 'keyRejected') break;
      await wait(2);
      if (!ready()) throw modelGuest;
      const vendor = args?.vendor === 'anthropic' ? 'anthropic' : 'openai';
      const key = String(args?.key ?? '');
      const prefix = vendor === 'anthropic' ? 'sk-ant-' : 'sk-';
      if (!key.startsWith(prefix) || key.length <= prefix.length || (vendor === 'openai' && key.startsWith('sk-ant-'))) throw keyInvalid;
      throw keyRejected(vendor);
    }
    case 'setup_connect_model':
      if (cleanupRefused) {
        await wait(2);
        if (!ready()) throw modelGuest;
        throw refusal();
      }
      if (!mismatch) break;
      await wait(2);
      if (!ready()) throw modelGuest;
      throw installationMismatch(installation, uuid('earlier-installation'), uuid('credential-slot'));
    case 'setup_remove_model':
      if (!cleanupRefused) break;
      await wait(1);
      throw refusal();
    case 'setup_reset_model':
      if (scenario !== 'aiMismatch') break;
      await wait(1);
      mismatch = false; modelConnected = false;
      return { ready: false };
    case 'cluster_places':
      if (!remoteScenario) break;
      return { places: clusterKnown ? [clusterPlace()] : [], selectedKey: clusterKnown && clusterChecked ? clusterPlace().key : null, persistenceState: 'complete', accessLost: false };
    case 'overview_places':
      if (!remoteScenario) break;
      return { places: clusterKnown ? [clusterPlace()] : [], historyState: 'complete', unobserved: [] };
    case 'cluster_reconnect':
      if (!remoteScenario) break;
      await wait(1);
      clusterChecked = false;
      if (scenario === 'clusterUnreachable') throw unreachableCluster;
      return clusterTarget;
    case 'cluster_use':
      if (!remoteScenario) break;
      await wait(1);
      if (scenario === 'clusterDenied') return deniedAccess;
      if (scenario === 'clusterUnreachable') return { status: 'unavailable', providers: [], failure: unreachableCluster };
      clusterChecked = true; clusterConfirmed = true;
      return { status: 'connected', providers: [clusterProvider], failure: null };
    case 'cluster_select':
      if (!remoteScenario) break;
      if (!clusterChecked) throw { check: 'configuration', result: 'unknown' };
      return { target: clusterTarget, providers: [clusterProvider] };
    case 'cluster_catalog':
      if (!sendScenario) break;
      return clusterCatalog(scenario === 'sendBlocked' ? [] : ['web_fetch']);
    case 'cluster_forget':
      if (!remoteScenario) break;
      clusterKnown = false; clusterChecked = false;
      return null;
    case 'send_preflight': {
      if (!sendScenario) break;
      await wait(0.5);
      const id = documentId(args);
      const doc = docs.get(id);
      if (!doc) throw 'missing';
      const listed = scenario !== 'sendBlocked';
      return {
        documentId: id, source: source(doc), targetId: String(args?.targetId), providerId: String(args?.providerId), model: modelOf(doc),
        rows: sendRows(toolsOf(doc), listed), canSend: listed, action: !listed ? 'blocked' : sent ? 'unchanged' : 'create', canSeparate: false,
      };
    }
    case 'send_start': {
      if (!sendScenario) break;
      const id = documentId(args);
      if (!docs.has(id) || scenario === 'sendBlocked' || sendStatus(id).busy) throw 'busy';
      remoteSend = { id: uuid(`send${++sendCount}`), documentId: id, startedAt: now(), count: sendCount, created: !sent, cancelled: false };
      sent = true;
      return sendStatus(id);
    }
    case 'send_status':
      if (!added) break;
      return sendStatus(documentId(args));
    case 'send_cancel':
      if (!sendScenario || !remoteSend) break;
      remoteSend.cancelled = true;
      return sendStatus(documentId(args));
    case 'send_agent_focus':
      if (!sendScenario || !sent) break;
      return { key: clusterPlace().key, name: sendAgent.name, namespace: clusterTarget.watched_namespace, uid: sendAgent.uid };
    case 'send_agent_check':
      if (!sendScenario || !sent) break;
      return 'present';
    case 'overview_files': {
      if (scenario !== 'testIncomplete') break;
      // Native marks an untouched created pair as a draft and skips its declarations.
      const saved = savedFiles();
      return { ...saved, files: saved.files.map(file => file.documentId === draftDocument
        ? { ...file, draft: true, summary: null, reason: 'Add instructions and a test to get started.' } : { ...file, draft: false }) };
    }
  }
  return unscripted;
}

async function handle(command: string, args?: Record<string, unknown>): Promise<unknown> {
  switch (command) {
    case 'first_job_begin': await wait(0.3); return beginFirstJob(args);
    case 'first_job_discard':
      if (!firstJob || args?.id !== firstJob.id) throw 'The saved job could not be discarded.';
      firstJob = null; return null;
    case 'first_job_discard_unreadable':
      if (!firstJobUnreadable || args?.token !== firstJobUnreadable) throw 'The unreadable job could not be discarded.';
      firstJobUnreadable = null; return null;
  }
  const reply = await commandReply(command, args);
  // Every setup snapshot carries the saved job, as native attaches it to each.
  return ['setup_status', 'setup_select_local', 'setup_cancel_local', 'setup_change_local'].includes(command) ? withFirstJob(reply) : reply;
}
async function commandReply(command: string, args?: Record<string, unknown>): Promise<unknown> {
  if (scenario === 'clusterReady') {
    const reply = clusterReply(command, args);
    if (reply !== undefined) return reply;
  }
  const scripted = await scenarioReply(command, args);
  if (scripted !== unscripted) return scripted;
  switch (command) {
    // Figures measured with the pinned Mac image, so Welcome and the choice show their longest wording.
    case 'setup_requirements': return { memoryBytes: 6 * GiB, stateDiskBytes: 32 * GiB, downloadBytes: 2_380_070_756, setupDiskBytes: 6_997_696_512, freeDiskBytes: 24_257_590_349, readySeconds: 134 };
    case 'setup_preflight': return { platform: 'windows', virtualization: scenario === 'vmFailed' ? 'disabled' : 'ready', memory: 'ready', installedMemoryBytes: 32 * GiB, requiredMemoryBytes: 6 * GiB };
    case 'setup_status': return status();
    case 'setup_select_local':
      await wait(0.3);
      // Try again after the failed download continues it, as native resumes the kept files.
      if (downloadFails && phase().localVm === 'failed') { downloadFails = false; startedAt = now() - (timing.verify + timing.download / 2) * 1000; return status(); }
      if (!selected || stopped) { selected = 'localVm'; stopped = null; startedAt = now(); }
      return status();
    case 'setup_cancel_local': stopped = 'cancelled'; startedAt = null; return status();
    case 'setup_change_local': await wait(1); selected = null; stopped = null; startedAt = null; modelConnected = false; return status();
    case 'setup_example': return { agent: agentSource, tests: testSource };
    case 'setup_open_help': return null;
    case 'setup_help_facts': return { appVersion: '0.1.0', buildCommit: null, os: 'windows', osVersion: '10.0.26100', bundle: scenario === 'wsBeforeStart' ? 'incomplete' : 'complete' };
    // The toolbar's GitHub CLI choice, as native reads it from the CLI's configuration.
    case 'setup_github_cli': return gh;
    case 'setup_check_model':
      await wait(1);
      copilotRefusal();
      return copilotCatalog();
    case 'setup_connect_model': {
      await wait(2);
      if (!ready()) throw { kind: 'modelGuest' };
      copilotRefusal();
      const model = typeof args?.model === 'string' ? args.model : undefined;
      if (!model && modelConnected && connectedModel) return { ready: true, connection: { kind: 'copilot', model: connectedModel, account: 'octocat' } };
      if (staleChoice && !model) throw { kind: 'modelCopilotModelNotOffered', wanted: 'gpt-5.6-terra', ...copilotCatalog() };
      if (!model) throw { kind: 'modelCopilotChooseModel', ...copilotCatalog() };
      if (!copilotModels.some(m => m.id === model)) throw { kind: 'modelCopilotModelNotOffered', wanted: model, ...copilotCatalog() };
      modelConnected = true; connectedModel = model; staleChoice = false;
      return { ready: true, connection: { kind: 'copilot', model, account: 'octocat' } };
    }
    case 'setup_remove_model': case 'setup_reset_model': await wait(1); modelConnected = false; connectedModel = null; return { ready: false };
    // As native: Start a fresh workspace holds the workspace's lock, so the update status reads busy meanwhile.
    case 'workspace_upgrade_status': return freshWorkspace?.state === 'replacing' ? { ...upgradeNone, busy: true } : upgradeNone;
    case 'workspace_fresh_start': return freshStart();
    case 'workspace_catalog':
      if (!ready() || !modelConnected) throw 'catalogUnavailable';
      return {
        defaultModel: connectedModel ?? 'gpt-5.6-terra',
        models: { state: 'ready', items: [...new Set([connectedModel ?? 'gpt-5.6-terra', 'gpt-5.6-terra', 'claude-sonnet-5-5'])].map(id => ({ id, pickerEnabled: true, chatSupported: true })) },
        tools: { state: 'ready', items: [{ kind: 'builtin', name: 'web_fetch', description: 'Fetch a web page and return its text.' }, { kind: 'builtin', name: 'web_search', description: 'Search the web.' }] },
      };
    case 'agents_list': return [...docs].map(([id, doc]) => ({ id, name: doc.name, path: pair(id).path, available: true }));
    case 'agent_selected': return selectedDocument;
    case 'agent_select': selectedDocument = documentId(args); return null;
    case 'agent_creation_root': return 'C:\\Users\\you\\Orka\\agents';
    case 'agent_pick_repo': return null;
    case 'agent_create': {
      const name = String(args?.name ?? '');
      if (!/^[a-z0-9][a-z0-9-]{0,62}$/.test(name) || [...docs.values()].some(doc => doc.name === name)) throw 'invalid';
      const id = uuid(`doc-${name}`);
      // The pair native creation writes, so Designer sees the first test as a draft, as in the app.
      docs.set(id, { name, ...createdSeed(name, typeof args?.model === 'string' ? args.model : undefined) });
      return id;
    }
    case 'agent_open': return pair(documentId(args));
    case 'agent_save': {
      const id = documentId(args);
      await wait(0.2);
      const doc = docs.get(id);
      if (!doc) throw 'missing';
      doc.agent = String(args?.content ?? doc.agent);
      return pair(id);
    }
    case 'agent_reveal': return null;
    case 'agent_run_status': return runSnapshot(documentId(args));
    case 'agent_run': {
      const id = documentId(args);
      if (!runSnapshot(id).canRun) return runSnapshot(id);
      const doc = docs.get(id);
      // firstTestStale: the first run is recorded against an earlier edit of the files, so its result needs running again.
      const ran = doc ? scenario === 'firstTestStale' && runCount === 0 ? { ...source(doc), agent: digest(`${doc.agent}\nAn earlier edit.`) } : source(doc) : null;
      keptChecks.delete(id);
      run = { documentId: id, startedAt: now(), attemptId: typeof args?.attemptId === 'string' ? args.attemptId : null, count: ++runCount, source: ran, cancelledAt: null };
      return runSnapshot(id);
    }
    case 'agent_run_cancel': {
      // Stop ends a running test; a finished one is left as it was.
      const id = documentId(args);
      const job = jobs.get(id);
      if (job && jobSnapshot(id, job).state === 'running') job.cancelledAt = now();
      if (run?.documentId === id && runSnapshot(id).state === 'running') run.cancelledAt = now();
      return runSnapshot(id);
    }
    case 'job_run_start': return startJob(args);
    case 'job_keep': {
      const id = String(args?.id ?? '');
      const job = jobs.get(id);
      if (!job || !firstJob || firstJob.id !== id || firstJob.prompt !== args?.prompt) throw 'The saved job is no longer available.';
      const { keepToken, review, finishedAt } = jobSnapshot(id, job).job;
      if (keepToken !== args?.resultToken || review?.verdict !== 'done' || finishedAt === null) throw 'The checked result is no longer available.';
      const name = String(args?.name ?? '');
      const existing = docs.get(id);
      if (!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(name) || /^(web-reader|con|prn|aux|nul|com[1-9]|lpt[1-9])$/.test(name) || !existing && [...docs.values()].some(doc => doc.name === name)) throw 'That name is not available.';
      if (existing && existing.name !== name) throw 'This job result can no longer be kept. Run the job again.';
      if (!existing) {
        const work = jobWork(job.prompt);
        const quote = (value: string) => JSON.stringify(value);
        const agent = `---\nname: ${quote(name)}\nmodel: ${quote(runModel)}\nkmx:\n  schemaVersion: 1\n  runtime: orka\n  tools:\n    - kind: builtin\n      name: "web_fetch"\n---\n\n${work.instructions}\n`;
        const tests = `---\nschemaVersion: 1\n---\n\n\`\`\`yaml agent-test\nid: job\ninput: ${quote(job.prompt)}\nassertions:\n  - id: check\n    type: toolCalled\n    tool: "web_fetch"\n\`\`\`\n`;
        const doc = { name, agent, tests };
        docs.set(id, doc);
        const report: NonNullable<RunSnapshot['report']> = { verdict: 'passed', cases: [{
          id: 'job', phase: 'Succeeded', question: job.prompt, answer: work.answer,
          completedTools: ['web_fetch'],
          assertions: [{ id: 'check', kind: 'toolCalled', expected: 'web_fetch', verdict: 'passed' }],
          verdict: 'passed',
        }] };
        keptChecks.set(id, { report, result: localObservation(id, source(doc), jobAgent('job', job.count), finishedAt, report) });
      }
      return id;
    }
    case 'agent_run_check_cancellation': return runSnapshot(documentId(args));
    case 'agent_chat_status': case 'agent_chat_reconnect': return chatSnapshot(documentId(args), placeOf(args));
    case 'agent_chat_new': chatNew(documentId(args), args); return chatSnapshot(documentId(args), placeOf(args));
    case 'agent_chat_stop': chatStop(documentId(args), args); return chatSnapshot(documentId(args), placeOf(args));
    case 'agent_chat_send': chatSend(documentId(args), String(args?.message ?? ''), args); return chatSnapshot(documentId(args), placeOf(args));
    case 'navigator_status': case 'navigator_reconnect': return navigatorSnapshot(args);
    case 'navigator_new': chatNew(NAVIGATOR_ID, args); return navigatorSnapshot(args);
    case 'navigator_stop': chatStop(NAVIGATOR_ID, args); return navigatorSnapshot(args);
    case 'navigator_send': chatSend(NAVIGATOR_ID, String(args?.message ?? ''), args); return navigatorSnapshot(args);
    case 'overview_files': return savedFiles();
    case 'overview_agents': return ready()
      ? { state: 'complete', installation, agents: [], observedAt: Math.floor(Date.now() / 1000), observation: null, runActive: false, reason: null }
      : { state: 'unavailable', installation: null, agents: [], observedAt: null, observation: null, runActive: false, reason: 'stopped' };
    case 'overview_places': return { places: [], historyState: 'complete', unobserved: [] };
    case 'cluster_places': return { places: [], selectedKey: null, persistenceState: 'complete', accessLost: false };
    case 'cluster_contexts': case 'cluster_reload': return [];
    case 'send_history': return [];
    case 'send_status': return { documentId: documentId(args), view: null, busy: null };
    case 'quit_bridge': document.body.textContent = 'Bridge quit.'; return null;
    // The preview opens no window; it answers as a cluster that serves the dashboard does.
    case 'dashboard_open': await wait(0.5); return { outcome: 'opened' };
    default:
      if (command.startsWith('plugin:window|')) return command === 'plugin:window|is_maximized' ? false : null;
      throw `preview: ${command} is not scripted`;
  }
}

function toolbar() {
  const bar = document.createElement('form');
  bar.className = 'preview-toolbar';
  bar.setAttribute('aria-label', 'Preview controls');
  const select = (name: string, value: string, options: Record<string, string>) =>
    `<label>${name}<select name="${name}">${Object.entries(options).map(([key, label]) => `<option value="${key}"${key === value ? ' selected' : ''}>${label}</option>`).join('')}</select></label>`;
  bar.innerHTML = `<b>Preview</b>${select('scenario', scenario, scenarios)}${select('speed', String(speed), { 1: '1×', 5: '5×', 20: '20×', 100: '100×' })}${select('gh', gh, { signedIn: 'signed in', signedOut: 'signed out', missing: 'not installed' })}<button type="submit">Restart</button>`;
  bar.querySelector<HTMLSelectElement>('select[name=gh]')!.addEventListener('change', event => { gh = (event.target as HTMLSelectElement).value as Gh; });
  bar.addEventListener('submit', event => {
    event.preventDefault();
    const next = new URLSearchParams(location.search);
    for (const key of ['scenario', 'speed']) next.set(key, (bar.elements.namedItem(key) as HTMLSelectElement).value);
    location.search = next.toString();
  });
  const style = document.createElement('style');
  style.textContent = '.preview-toolbar{position:fixed;right:8px;bottom:8px;z-index:9999;display:flex;gap:8px;align-items:center;padding:6px 10px;border-radius:8px;background:#2b2140;color:#e9e3ff;font:12px system-ui;opacity:.35;transition:opacity .15s}.preview-toolbar:hover,.preview-toolbar:focus-within{opacity:1}.preview-toolbar select,.preview-toolbar button{margin-left:4px;font:inherit}';
  document.head.append(style);
  document.body.append(bar);
}

// `page=` opens a sidebar page the way a click would, so App keeps owning its page state.
const pages = ['Home', 'Overview', 'Designer', 'Clusters'];
function openPage(name: string) {
  let tries = 0;
  const timer = setInterval(() => {
    const tab = document.querySelector<HTMLButtonElement>(`.page-tab[aria-label="${name}"]`);
    if (tab && !tab.disabled) { clearInterval(timer); tab.click(); } else if (++tries > 100) clearInterval(timer);
  }, 50);
}

export function installPreview() {
  try {
    // Each load starts from the scenario, not from the previous walk's browser storage. Theme and sidebar choices are kept: they are presentation only.
    for (const key of Object.keys(localStorage)) if (key.startsWith('bridge.') && key !== themePreference && key !== sidebarPreference) localStorage.removeItem(key);
    if (!fresh) localStorage.setItem('bridge.welcomeSeen.v1', '1');
    // wsStarting and wsReadyNoAi are a first setup still under way, so their first test is still pending.
    if (!fresh) localStorage.setItem('bridge.firstTest.v1', scenario === 'wsStarting' || scenario === 'wsReadyNoAi' || scenario === 'wsReinstall' ? 'pending' : 'attempted');
    // A saved job's setup reopened before the person left the guided first run is still guided, as saving it set Welcome seen.
    if (scenario.startsWith('job')) { localStorage.setItem('bridge.welcomeSeen.v1', '1'); localStorage.setItem('bridge.firstRun.v1', 'active'); }
  } catch { /* Storage is optional in the preview. */ }
  (globalThis as { isTauri?: boolean }).isTauri = true;
  mockWindows('main');
  mockIPC((command, args) => handle(command, args as Record<string, unknown> | undefined));
  if (!params.has('clean')) toolbar();
  const page = params.get('page');
  if (page && pages.includes(page)) openPage(page);
}
